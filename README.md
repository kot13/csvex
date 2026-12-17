<p align="center">
  <img src="assets/csv-explorer.png" width="112" alt="CSV Explorer icon">
</p>

# CSV Explorer

A native CSV/TSV explorer for macOS and Windows. Preview, filter, and query
large files in a local DuckDB workspace, with a grid that loads rows as you
scroll.

[Download](https://github.com/kot13/csvex/releases/latest) ·
[Changelog](CHANGELOG.md) ·
[CI](https://github.com/kot13/csvex/actions/workflows/ci.yml)

## Install on macOS 12 or later

1. Download the DMG for your Mac from the latest release. Choose `-arm64.dmg`
   for Apple Silicon or `-x86_64.dmg` for Intel.
2. Open the DMG and drag **CSV Explorer** into **Applications**.
3. Launch **CSV Explorer** from Applications.

If macOS blocks an ad-hoc-signed build on first launch, use
**System Settings → Privacy & Security → Open Anyway**.

CSV Explorer is offered in Finder's **Open With** menu for `.csv` and `.tsv`
files. It is registered as an alternate viewer rather than taking over the
default association.

Models for Ask AI are not included in the DMG. Download a model from
**Settings → Ask AI** after launch; no model download starts until you press
**Download**.

## Install on Windows 10 or later (x64)

1. Download the ZIP ending in `-x64.zip` from the latest release.
2. Extract the whole archive and run `csv-explorer.exe` from the extracted
   folder. Keep `duckdb.dll`, `skills/`, and the license files next to it.
3. If SmartScreen warns about the unsigned build, choose **More info → Run
   anyway**.

Starting CSV Explorer registers its CSV and TSV **Open with** entries for the
current Windows user. Launch it again after moving the extracted folder so the
registered command follows the new path; administrator rights are not needed.

Models for Ask AI are not included in the ZIP; download one from
**Settings → Ask AI** after launch.

## Features

- Preview and import CSV/TSV with automatic type detection and cancellable progress.
- Open CSV/TSV files from Finder or Explorer's **Open with** menu, including
  while CSV Explorer is already running; multiple selected files are queued.
- Reopen saved datasets and restore tabs, filters, and sort order between launches.
- Search, filter, sort, and copy cells from large datasets. Choose visible
  columns, reorder them by dragging, or clear them all. Export the current view
  to CSV.
- Run SQL in a per-table SQL section with its own saved query and last result,
  execute only a selected fragment, and export full query results. Autocomplete
  and formatted `TIMESTAMPTZ` values are included.
- Group and aggregate a dataset in the Analysis section without writing SQL,
  preview the first aggregate as a resizable chart, and open the result in its
  own tab.
- Profile columns in the Details section: missing values, frequent values,
  ranges, quartiles, and histograms for numeric columns. Add dataset and column
  descriptions that MCP clients can read.
- Rename saved datasets in the Library without changing their storage name.
- Update a saved dataset from a new CSV with a schema compatibility report,
  keeping its name, descriptions, saved views, and dashboards.
- Save reusable dataset views and named SQL queries in the library, with their
  filters, sorting, visible columns, and analysis definition.
- Search Library tabs for datasets, views, SQL queries, and dashboards.
  Pin an analysis or add a read-only SQL widget to a dashboard, then arrange
  cards by dragging and resizing them. Chart cards support horizontal bars,
  columns, 100% stacked columns, lines, and pies, with configurable category
  limits and extra numeric series.
- Run one app instance per workspace; a second launch exits instead of falling
  back to a temporary copy of the database.
- Connect Codex, Claude Code, or DSH to the running app through a local MCP
  server with 23 tools for datasets, dashboards, the active tab, previews, column
  profiles, structured analysis, saved views, SQL, result tabs, and CSV export
  without sending large results through the model.
- Run a local Qwen3.5 model for questions and SQL generation without an external
  AI client. Download models from **Settings → Ask AI**, choose your own GGUF
  file, switch between them,
  stream answers in the Ask AI side panel, approve SQL, exports, or dashboard
  changes before they run, keep the current chat across launches, and download
  the chat history as JSON for debugging.
  Ask AI uses the same 23-tool catalogue,
  request dispatcher, and `QueryService` as MCP, and works with MCP turned off.
- Bundled MCP skills for dataset exploration, DuckDB SQL, CSV comparison,
  activity analysis, and exports.

## Run from source

```sh
cargo run -p csvx-app
```

[Development and builds](docs/development.md) ·
[Release guide](docs/releasing.md) ·
[Specifications](docs/specs/README.md)
