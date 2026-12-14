# Development

Use stable Rust and the Xcode Command Line Tools on macOS. CI targets macOS
12.0. The first build compiles DuckDB from source. Reuse an existing
`target/` directory when possible.

## Run and build

```sh
cargo run -p csvx-app
```

By default, the app stores `workspace.duckdb`, `settings.json`, and
`workspace.json` in `~/Library/Application Support/dev.csvx.CSV Explorer/`.
Use an isolated workspace when testing.

```sh
CSVX_DATA_DIR="$PWD/tmp/data" cargo run -p csvx-app
```

To open the settings screen on startup for a visual check, set
`CSVX_OPEN_SETTINGS=general` or `CSVX_OPEN_SETTINGS=mcp`.

To verify MCP setup, enable MCP in Settings and send the copied connection
prompt in a local Codex or Claude Code chat. For DSH, add the copied YAML to
the active profile's `cordis.patch.yml` and restart DSH. Open a dataset tab and
send the copied test prompt in the connected client to check `get_active_dataset`.
For an analytics smoke test, open the dataset's Analysis section, configure grouping, and use
the returned `analytics` definition as `run_analysis.query`. Use the result id
with `open_result_tab`. Save a view and a SQL query in the app, then check both
definitions with `list_saved_views` and `get_saved_view`.

In **Library**, verify the four tab counts, case-insensitive search, links
from a dataset to its views and dashboards, the source picker, and the row
menu. Switch languages and restart to check the selected section and search.
Use the menu of a saved SQL query to prefill a dashboard widget.

To check dashboards, run a grouped analysis in a saved dataset and click
**Add to dashboard**. Check the chart in the Dashboard section, add a row
count, then open the same dashboard from the library. Verify that shared
filters and layout changes carry over. Check pinned `analytics` and linked
`view_id` sources with `get_dashboard` and values with `get_dashboard_data`.
Add a SQL widget from **Add widget** → **From SQL…**, check the query, then bind
a metric and chart and compare them with the query. With **Allow MCP to create
and edit dashboards** enabled, exercise `create_dashboard`,
`update_dashboard`, and `delete_dashboard`, including a widget-level `sql`;
disable it and check `dashboard_write_not_allowed`. After import, create a
dashboard without opening Library. Preview a patch via `validate_dashboard`,
then use `add_widgets`, `update_widgets` and `remove_widget_ids` and verify the
unchanged IDs. Check that bad SQL bindings and invalid filters leave the saved
definition unchanged. Compare `applied_filters` and `ignored_filters` for a
dataset aggregate and a SQL widget with no matching output column. Verify
`open_dashboard`, `get_active_dashboard`, and `duplicate_dashboard` in the app.

To smoke-test the GUI import flow without the file picker, open a fixture on
startup and confirm the import automatically.

```sh
CSVX_DATA_DIR="$PWD/tmp/data" \
CSVX_OPEN_FILE="$PWD/tests/fixtures/basic.csv" \
CSVX_AUTO_IMPORT=1 \
cargo run -p csvx-app
```

Build and open a local debug app bundle with the commands below. Omit
`--no-dmg` to also create a disk image.

```sh
cargo build -p csvx-app
cargo run -p xtask -- bundle --debug --no-dmg
open "dist/CSV Explorer.app"
```

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Use `cargo test -p csvx-engine --test engine` for engine integration tests.
The MCP server is tested with `cargo test -p csvx-mcp`; its crate must stay
free of DuckDB:

```sh
! cargo tree -p csvx-mcp -e normal | grep -E 'csvx-engine|duckdb'
```

The [CI workflow](../.github/workflows/ci.yml) runs the workspace checks and a
debug bundle smoke test on macOS for pull requests and pushes to `main`.
CI passes `--no-default-features` and uses `DUCKDB_LIB_DIR` to link the official
DuckDB v2.0.1 library. CI and Release share the installer, which verifies the
archive checksum on download. The bundle smoke test runs the packaged app
without build-time library paths. Local builds without flags use the default
`bundled-duckdb` feature to build DuckDB from source.
The [spec index](specs/README.md) points to feature-specific tests and manual
checks. See the [release guide](releasing.md) for distribution builds.

## Fixtures and benchmarks

```sh
mkdir -p tmp
cargo run -p xtask -- gen --rows 2000000 --cols 20 --out tmp/generated2m.csv
cargo run --release -p csvx-engine --example import_bench -- tmp/generated2m.csv
```

The benchmark runs the engine in memory. It reports inspection and import
times, throughput, and progress. To measure on-disk database size, import the
same fixture into a fresh on-disk workspace.

Recorded 0.1.0 results on Apple M1 with a debug build.

| Fixture | Inspect | Import | Throughput | On-disk DB size |
|---|---:|---:|---:|---:|
| 306 MB / 2M rows | 1.5 s | 2.3 s | ~142 MB/s | 49 MB |
| 997 MB / 6.5M rows | 1.5 s | 6.5 s | ~160 MB/s | 155 MB |
| 2.0 GB / 13M rows | 1.6 s | 13.3 s | ~157 MB/s | 312 MB |

## Performance budgets

These are targets from the MVP plan for an M1 Pro with 16 GB of RAM and a
release build, with roughly 10 million rows and 20 columns per 1 GB of CSV.
The measurements above apply only to the recorded import fixtures.

| Scenario | Target |
|---|---:|
| Launch with a 1 GB workspace | ≤ 2 s |
| Inspect 1 GB | ≤ 5 s |
| Import 1 GB / 2 GB | ≤ 30 s / 60 s |
| Open the first table page | ≤ 300 ms |
| Filter (count and first page) or sort | ≤ 600 ms |
| Sum three columns | ≤ 1 s |
| Scroll | 60 fps, with loading gaps ≤ 150 ms |
| Fetch the first 20,000 SQL rows | ≤ 800 ms |
| Export 10 million rows / 1 GB | ≤ 30 s |
| RSS while browsing 10 million rows / peak RSS while importing | ≤ 1.2 GB / 3 GB |
| On-disk DB after importing a representative 1 GB CSV | 300–700 MB |
| DMG size | 60–90 MB |

Use the benchmark example for inspect and import timing. Record UI timings,
scroll performance, and memory separately with the fixture, machine, and
build profile. Measure database and DMG sizes from the resulting files.

## Workspace layout

| Path | Responsibility |
|---|---|
| [`crates/engine`](../crates/engine) | DuckDB actor on a dedicated thread, import, paging, SQL, analysis SQL, profiling SQL, materialization, export, and cancellation |
| [`crates/ipc`](../crates/ipc) | Local Unix-socket contract, NDJSON framing, data directory, and MCP connection commands |
| [`crates/service`](../crates/service) | Query Service, dataset catalog, result store, profiling, analysis, saved-view bridge, IPC server, description, preview, and export |
| [`crates/mcp`](../crates/mcp) | MCP stdio server on `rmcp`, IPC client, and SEP-2640 skills |
| [`crates/ui`](../crates/ui) | GPUI Kit workspace, virtualized grid, Table/Details/Analysis/Dashboard sections, saved views, SQL console, settings, and session state |
| [`crates/app`](../crates/app) | Application entry point |
| [`xtask`](../xtask) | Fixture generation and packaging |

The UI sends grid requests through `QueryService`, which wraps the single `EngineHandle`. See
[AGENTS.md](../AGENTS.md) for the repository invariants and
[Cargo.toml](../Cargo.toml) for the stable-Rust patches to GPUI.
