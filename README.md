# CSV Explorer

A fast, native CSV/TSV explorer for macOS built with **Rust + GPUI Kit + DuckDB**.
The target is 1–2 GB files: DuckDB does the heavy lifting, the UI only renders the
rows you see.

This repository is the MVP implementation described in [PLAN.md](PLAN.md).

## Status

Working MVP slice:

- GPUI Kit window with EN/RU UI, System/Light/Dark themes and a settings panel.
- Native file picker, CSV/TSV schema detection via `sniff_csv` + `DESCRIBE`.
- Import preview (first 100 rows) and one-click import into a local DuckDB database.
- Real import progress from DuckDB (`percentage` / rows processed); the progress bar
  falls back to an indeterminate state when DuckDB cannot estimate a plan.
- Import and SQL queries can be cancelled from the UI through DuckDB's interrupt handle.
- Schema detection scans the whole file up to 50 MB; larger files use a sample and the
  preview says so before import.
- Multiple table tabs, each with its own filter and sort state; tabs are restored
  from `workspace.json` on the next launch, including filters and sort order.
- Virtualized `DataTable` with a 500-row page cache; pages load as you scroll, so the
  table can address 10M+ rows without holding them in memory.
- Sortable columns, row counts, filtered counts and `SUM` aggregates.
- One-column contains filter with column picker; filtered counts and `SUM` updates.
- Export the current filtered/sorted table view to CSV.
- SQL console (`SQL` tab): multi-line editor, run, result grid, export to CSV.
- Engine on a dedicated thread; UI never blocks on DuckDB.
- Integration tests for inspect/import/page/filter/sort/stats/SQL/export.

An ad-hoc signed `.app` can be built with `xtask bundle`; see Packaging below.
Next: cell/row selection, release signing/notarization and visual QA on a real display.

## Requirements

- macOS 12+
- Rust 1.88+ (edition 2024)
- Xcode command line tools

The first build compiles DuckDB from source and takes several minutes.

## Measured locally (M1, debug build)

| Fixture | Inspect | Import | DB size |
|---|---|---|---|
| 306 MB / 2M rows | 1.5 s | 2.3 s (~142 MB/s) | 49 MB |
| 997 MB / 6.5M rows | 1.5 s | 6.5 s (~160 MB/s) | 155 MB |
| 2.0 GB / 13M rows | 1.6 s | 13.3 s (~157 MB/s) | 312 MB |

Import progress events arrive throughout (e.g. 0% → 13% → 26% → … → 100%).
The 1 GB scenario stays well inside the 30 s budget and the 2 GB scenario inside
the 60 s budget. The app imports both, keeps the virtualized table alive and
restores the session on the next launch.

## Run

```sh
cargo run -p csvx-app
```

Data is stored in:

```text
~/Library/Application Support/dev.csvx.CSV Explorer/
  workspace.duckdb
  settings.json
  workspace.json      # open tabs, filters, sort, active tab
```

For sandboxed/CI runs, point the data directory elsewhere:

```sh
CSVX_DATA_DIR=$PWD/tmp/data cargo run -p csvx-app
```

For a headless smoke test of the whole import path, skip the file dialog:

```sh
CSVX_DATA_DIR=$PWD/tmp/data \
CSVX_OPEN_FILE=$PWD/tmp/generated.csv \
CSVX_AUTO_IMPORT=1 \
cargo run -p csvx-app
```

Generate a fixture with `cargo run -p xtask -- gen --rows 2000000 --cols 20 --out tmp/generated2m.csv`.

## Test

```sh
cargo test -p csvx-engine
```

## Why vendored GPUI crates?

GPUI 0.3.16 uses `str::trim_prefix` and `std::mem::DropGuard`, which are still unstable
on stable Rust 1.99. `vendor/gpui-pre-macros` replaces the string call with
`strip_prefix`; `vendor/gpui-pre` replaces `DropGuard` with a small stable guard.
`Cargo.toml` patches both crates to the vendored copies. Remove the patches once
upstream no longer needs the unstable APIs.


## Packaging

Build a local `.app` (ad-hoc signed) from the debug or release binary:

```sh
cargo build -p csvx-app
cargo run -p xtask -- bundle --debug
open "dist/CSV Explorer.app"
```

For a release app and DMG:

```sh
cargo build --release -p csvx-app
CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
  cargo run -p xtask -- bundle
```

`hdiutil` needs a normal, non-sandboxed shell; the script still produces a valid
`.app` if DMG creation is unavailable. For distribution, replace the placeholder
bundle id `dev.csvx.csv-explorer` in `xtask/src/main.rs`, sign with a Developer ID,
then notarize and staple:

```sh
xcrun notarytool submit dist/CSV-Explorer-0.1.0.dmg \
  --apple-id "you@example.com" --team-id TEAMID --password "$APP_PASSWORD" --wait
xcrun stapler staple dist/CSV-Explorer-0.1.0.dmg
```
