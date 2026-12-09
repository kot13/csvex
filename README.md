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
- Multiple table tabs, each with its own paged view, filter and sort state.
- Paged table view with 500 rows per page, row counts, sums and sortable headers.
- One-column contains filter with column picker; filtered counts and `SUM` updates.
- SQL console (`SQL` tab): multi-line editor, run, result grid, export to CSV.
- Engine on a dedicated thread; UI never blocks on DuckDB.
- Integration tests for inspect/import/page/filter/sort/stats/SQL/export.

Next: virtualized page cache for 10M+ rows, session restore, query progress,
cell/row selection, table export, packaging and the 1–2 GB performance pass.

## Requirements

- macOS 12+
- Rust 1.88+ (edition 2024)
- Xcode command line tools

The first build compiles DuckDB from source and takes several minutes.

## Run

```sh
cargo run -p csvx-app
```

Data is stored in:

```text
~/Library/Application Support/dev.csvx.CSV Explorer/
  workspace.duckdb
  settings.json
```

For sandboxed/CI runs, point the data directory elsewhere:

```sh
CSVX_DATA_DIR=$PWD/tmp/data cargo run -p csvx-app
```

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
