# Development

Use stable Rust and the Xcode Command Line Tools on macOS. CI targets macOS
12.0. The first build compiles DuckDB from source. Reuse an existing
`target/` directory when possible.

For Windows builds use stable Rust with the Visual Studio Build Tools
(**Desktop development with C++**), CMake, and LLVM (for the `libclang` that
`bindgen` loads). Run the commands from a Developer PowerShell or a shell where
MSVC is on `PATH`. Windows 10 or later x64 is the supported target. Named pipes
replace the Unix socket on Windows; no extra service or firewall rule is
needed.

## Run and build

```sh
cargo run -p csvx-app
```

By default, the app stores `workspace.duckdb`, `settings.json`, and
`workspace.json` in `~/Library/Application Support/dev.csvx.CSV-Explorer/` on
macOS and `%APPDATA%\csvx\CSV Explorer\data\` on Windows. Use an isolated
workspace when testing.

On Windows PowerShell:

```powershell
$env:CSVX_DATA_DIR = "$PWD\tmp\data"
cargo run -p csvx-app
```

```sh
CSVX_DATA_DIR="$PWD/tmp/data" cargo run -p csvx-app
```

Only one GUI process can use a data directory at a time: a second launch with
the same `CSVX_DATA_DIR` exits before opening DuckDB. Use separate data
directories to run builds in parallel.

To open the settings screen on startup for a visual check, set
`CSVX_OPEN_SETTINGS=general`, `CSVX_OPEN_SETTINGS=mcp`, or
`CSVX_OPEN_SETTINGS=ai`. Set `CSVX_OPEN_ASSISTANT=1` to open the Ask AI side
panel directly on startup.

The Ask AI feature builds `llama.cpp` through `llama-cpp-sys-2` and therefore
needs CMake and the Xcode Command Line Tools. The model is not part of the
build; download it from **Settings → Ask AI**. The default data directory
stores models under `models/`. A downloaded `Qwen3.5-2B-Q4_K_M.gguf` is about
1.28 GB; allow time for the first download and model load.

To verify MCP setup, enable MCP in Settings and send the copied connection
prompt in a local Codex or Claude Code chat. For DSH, add the copied YAML to
the active profile's `cordis.patch.yml` and restart DSH. Open a dataset tab and
send the copied test prompt in the connected client to check `get_active_dataset`.
For an existing Codex registration that points directly to a build, run the
new copied command once and verify with `codex mcp get csv-explorer` that
the command points to `<data_dir>/mcp/csv-explorer-mcp`. To test an upgrade,
close the first build, launch a build from a different path with the same
`CSVX_DATA_DIR`, and reconnect Codex. The same registration should work
with the old build removed. Check MCP errors from the Codex environment when
diagnosing local socket permissions.

For an analytics smoke test, open the dataset's Analysis section, configure grouping, and use
the returned `analytics` definition as `run_analysis.query`. Use the result id
with `open_result_tab`. Save a view and a SQL query in the app, then check both
definitions with `list_saved_views` and `get_saved_view`.

In **Library**, verify the four tab counts, case-insensitive search, links
from a dataset to its views and dashboards, the source picker, and the row
menu. Switch languages and restart to check the selected section and search.
Use the menu of a saved SQL query to prefill a dashboard widget. Copy the ID
from the row menu of a dataset, view, SQL query, and dashboard and paste it
elsewhere to compare with the displayed source or dashboard ID.

To check dashboards, run a grouped analysis in a saved dataset and click
**Add to dashboard**. Check the chart in the Dashboard section, add a row
count, then open the same dashboard from the library. Verify that shared
filters and layout changes carry over. Check pinned `analytics` and linked
`view_id` sources with `get_dashboard` and values with `get_dashboard_data`.
Add a SQL widget from **Add widget** → **From SQL…**, check the query, then bind
a metric and chart and compare them with the query. Open **Chart settings** on
a card with at least 15 categories. Increase the category limit and scroll
through the horizontal bars. Switch to columns and check that the last
category fits in the card. The card header has **Copy widget ID** instead of
the move arrows; the notice and clipboard must contain the widget ID from
`dashboards.json`. Also check that cards still move by dragging and with
keyboard arrows. Choose lines for a query with two
numeric columns, add a second line, and check its legend and a gap where its
value is `NULL`. For a pie chart, hover a slice and check its value and share.
Switch to **100% stacked columns** and check that each tooltip gives the
original segment values and shares for its own category. Try an empty day
and a negative segment to check the empty column and the error message.
Reopen the dashboard and check the saved settings in both languages.
With **Allow MCP and Ask AI to create and edit dashboards** enabled, exercise `create_dashboard`,
`update_dashboard`, and `delete_dashboard`, including a widget-level `sql`;
disable it and check `dashboard_write_not_allowed`. After import, create a
dashboard without opening Library. Preview a patch via `validate_dashboard`,
then use `add_widgets`, `update_widgets` and `remove_widget_ids` and verify the
unchanged IDs. Check that bad SQL bindings and invalid filters leave the saved
definition unchanged. Compare `applied_filters` and `ignored_filters` for a
dataset aggregate and a SQL widget with no matching output column. Verify
`open_dashboard`, `get_active_dashboard`, and `duplicate_dashboard` in the app.

To check Ask AI, open **Settings → Ask AI** and confirm that no
download starts until you press **Download**. Download a model, check progress
and **Cancel**, then download again and select the model. Open the **Ask AI**
panel, ask a question about a dataset, and verify the streamed answer and the
`list_datasets` / `describe_dataset` tool cards. Check that assistant Markdown
renders bold text, lists and code blocks, that message text can be selected and
copied, and that a large tool result is shown in full. While the model is
generating, the status text must shimmer; after it finishes, a telemetry line
must show the elapsed time and total prompt-plus-response tokens. Type `@` in
the composer and check that the autocomplete lists datasets, widgets, views,
SQL queries, and dashboards. Filter by ID and title, choose an entry with the
arrow keys and Enter/Tab or the mouse, and check that the composer contains
`@<id>` with a single trailing space; Esc must close the list without
inserting anything. The panel
must overlay the current tab without replacing it, its tool cards must start
collapsed, and the chat must follow new content automatically. Expand the
`execute_sql` card and check that **Allow** runs the query through the same
result store and **Reject** sends the rejection back to the model. While a
response is running, check that the circular arrow button becomes a stop
button. After a model is selected, its settings shortcut must disappear; the
panel must never show an SQL console button. Turn MCP off and repeat to verify
Ask AI does not depend on the IPC socket. Toggle
**Allow MCP and Ask AI to modify data**, test `CREATE TEMP TABLE` with
confirmation, then turn it off and check the write is rejected. Switch models,
restart the app, and confirm the selected model, limits, and chat messages
survive; check that a follow-up question still has the earlier model context
and that the tool cards show their previous arguments and results. Use **New
chat**, restart again, and confirm the chat is empty and `chat.json` is gone.
Download chat history before and after **New chat** and check that the
suggested `ask-ai-chat-<chat_id>.json` names carry different chat IDs; the ID
must stay the same across restarts for the same chat.
Inspect both languages for the new settings and chat strings.

For a headless check of the real model and tool prompt budget, use the
assistant probe. It downloads only the model you name, prints the prompt token
count, and generates against the full MCP tool catalogue:

```sh
cargo run -p csvx-assistant --example probe -- --download qwen3.5-4b-q4_k_m tmp/models
cargo run -p csvx-assistant --example probe -- tmp/models/qwen3.5-4b-q4_k_m.gguf 16384
```

To smoke-test the GUI import flow without the file picker, open a fixture on
startup and confirm the import automatically.

```sh
CSVX_DATA_DIR="$PWD/tmp/data" \
CSVX_OPEN_FILE="$PWD/tests/fixtures/basic.csv" \
CSVX_AUTO_IMPORT=1 \
cargo run -p csvx-app
```

The app also accepts CSV/TSV paths directly:
`csv-explorer FILE.csv [FILE.tsv ...]`. If a GUI is already running for the
same data directory, the second process forwards the paths to that window
through the activation channel and exits. This is the same path Finder and
Explorer use.

To check the macOS Open With integration, build the app bundle and launch its
executable with an isolated data directory:

```sh
cargo run -p xtask -- bundle --debug --no-dmg
CSVX_DATA_DIR="$PWD/tmp/open-with" \
  CSVX_AUTO_IMPORT=1 \
  "$PWD/dist/CSV Explorer.app/Contents/MacOS/csv-explorer"
```

From another shell, send a fixture through the bundle to that running window.
This is the same file-open URL event as Finder's **Open With → CSV Explorer**:

```sh
open -a "$PWD/dist/CSV Explorer.app" "$PWD/tests/fixtures/basic.csv"
```

Repeat with `semicolon.csv` while the first window is open and check that a
second preview opens in the same window. Move the bundle and check Finder's
**Open With** menu for both `.csv` and `.tsv`; CSV Explorer uses `Alternate`
rank and must not become the default handler. On Windows, extract the ZIP, run
`csv-explorer.exe` once, and verify **Open with → CSV Explorer** for both
extensions. Launch the moved executable again after moving the folder to refresh
the per-user registration. Also check that forwarding works with MCP disabled
in Settings.

To check dataset updates, import a fixture, create a dashboard on the dataset,
then use **Update file…** from the dataset toolbar or library row menu with a
copy of the CSV that has extra rows. The preview should report a matching
format, keep the dashboard and its widgets attached, and show the new rows.
Try a file with a missing column or a changed column type to see the localized
problem list and the disabled **Replace data** button; a file with a new column
should update with an added-column notice.

Build and open a local debug app bundle with the commands below. Omit
`--no-dmg` to also create a disk image.

```sh
cargo build -p csvx-app
cargo run -p xtask -- bundle --debug --no-dmg
open "dist/CSV Explorer.app"
```

On Windows the same command creates a debug ZIP and folder:

```powershell
cargo build -p csvx-app
cargo run -p xtask -- bundle --debug
```

With a prebuilt shared DuckDB library, pass its path explicitly:

```powershell
cargo build -p csvx-app --no-default-features
cargo run -p xtask -- bundle --duckdb-library "$env:DUCKDB_LIB_DIR\duckdb.dll"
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
debug bundle smoke test on macOS and Windows for pull requests and pushes to
`main`. CI passes `--no-default-features` and uses `DUCKDB_LIB_DIR` to link the
official DuckDB v2.0.1 library. CI and Release share the installers
(`.github/scripts/install-release-duckdb.sh` for macOS and
`.github/scripts/install-release-duckdb.ps1` for Windows), which verify the
archive checksum on download. The bundle smoke test runs the packaged app
without build-time library paths; on Windows it extracts the ZIP and runs
`csv-explorer.exe --help` next to `duckdb.dll`. Local builds without flags use
the default `bundled-duckdb` feature to build DuckDB from source.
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
| [`crates/assistant`](../crates/assistant) | Local model catalogue and downloads, llama.cpp engine, prompt/tool protocol, agent loop, and the worker used by the app |
| [`crates/ui`](../crates/ui) | GPUI Kit workspace, virtualized grid, Table/SQL/Details/Analysis/Dashboard sections, saved views, SQL console, settings, and session state |
| [`crates/app`](../crates/app) | Application entry point |
| [`xtask`](../xtask) | Fixture generation and packaging |

The UI sends grid requests through `QueryService`, which wraps the single `EngineHandle`. See
[AGENTS.md](../AGENTS.md) for the repository invariants and
[Cargo.toml](../Cargo.toml) for the stable-Rust patches to GPUI.
