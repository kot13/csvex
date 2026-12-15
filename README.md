<p align="center">
  <img src="assets/csv-explorer.png" width="112" alt="CSV Explorer icon">
</p>

# CSV Explorer

A native CSV/TSV explorer for macOS. Preview, filter, and query large files in a
local DuckDB workspace, with a grid that loads rows as you scroll.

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

## Features

- Preview and import CSV/TSV with automatic type detection and cancellable progress.
- Reopen saved datasets and restore tabs, filters, and sort order between launches.
- Search, filter, sort, and copy cells from large datasets. Export the current view to CSV.
- Run SQL in an editor with schema-aware autocomplete and export full query results.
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
- Bundled MCP skills for dataset exploration, DuckDB SQL, CSV comparison,
  activity analysis, and exports.

## Run from source

```sh
cargo run -p csvx-app
```

[Development and builds](docs/development.md) ·
[Release guide](docs/releasing.md) ·
[Specifications](docs/specs/README.md)
