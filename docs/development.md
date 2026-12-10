# Development

Use stable Rust and the Xcode Command Line Tools on macOS. CI targets macOS
12.0. The first build compiles DuckDB from source. Reuse an existing
`target/` directory when possible.

## Run and build

```sh
cargo run -p csvx-app
cargo build -p csvx-app
```

By default, the app stores `workspace.duckdb`, `settings.json`, and
`workspace.json` in `~/Library/Application Support/dev.csvx.CSV Explorer/`.
Use an isolated workspace when testing.

```sh
CSVX_DATA_DIR="$PWD/tmp/data" cargo run -p csvx-app
```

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
The [CI workflow](../.github/workflows/ci.yml) runs the workspace checks and a
debug bundle smoke test on macOS for pull requests and pushes to `main`.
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

| Fixture | Inspect | Import | On-disk DB size |
|---|---:|---:|---:|
| 306 MB / 2M rows | 1.5 s | 2.3 s | 49 MB |
| 997 MB / 6.5M rows | 1.5 s | 6.5 s | 155 MB |
| 2.0 GB / 13M rows | 1.6 s | 13.3 s | 312 MB |

The [performance budgets](../PLAN.md#9-производительность-бюджеты) list the
target timings and other scenarios.

## Workspace layout

| Path | Responsibility |
|---|---|
| [`crates/engine`](../crates/engine) | DuckDB actor on a dedicated thread, import, paging, SQL, export, and cancellation |
| [`crates/ui`](../crates/ui) | GPUI Kit workspace, virtualized grid, SQL console, settings, and session state |
| [`crates/app`](../crates/app) | Application entry point |
| [`xtask`](../xtask) | Fixture generation and packaging |

The UI sends asynchronous requests through `EngineHandle`. See
[AGENTS.md](../AGENTS.md) for the repository invariants and
[Cargo.toml](../Cargo.toml) for the stable-Rust patches to GPUI.
