# Changelog

## [Unreleased]

## [0.3.0] - 2026-12-13

### Added

- Dataset tabs are split into Table, Details, and Analysis sections. Switching
  sections keeps the grid scroll position, cell selection, filters, and the
  analysis result. `⌘F` returns to Table and focuses the filter.
- An Analysis section for grouping and aggregates without SQL: up to 32
  grouping columns; `COUNT(*)`, `COUNT(DISTINCT)`, `SUM`, `AVG`, `MIN`, and
  `MAX`; sort by a group or aggregate; the active filters and quick search are
  applied before grouping. The section shows the generated SQL, warns when the
  table filters changed after a run, and opens the result in its own tab.
- A horizontal bar-chart preview of the first aggregate over the grouping
  columns. Long labels are shortened on the axis and stay complete in the
  tooltip.
- A Details section with column profiles built on DuckDB `SUMMARIZE`: exact
  missing counts, frequent values including `NULL`, quartiles, and 10-bin
  histograms for numeric columns. Filtered totals come from the grid.
- Named dataset views and saved SQL queries in `views.json`: filters, sorting,
  the visible column set, and the analysis definition survive restarts and can
  be reopened from the library.
- MCP tools `profile_column`, `run_analysis`, `list_saved_views`, and
  `get_saved_view` (thirteen tools in total). `get_active_dataset` now includes
  quick search and the current analysis definition, and analysis results use
  `source: "analysis"`.
- MCP instructions point clients at `explore-dataset` for column profiling and
  `duckdb-sql` for structured analysis or saved reports. The bundled skills
  cover the new tools and `IPC` methods.

### Changed

- Analysis and saved-view SQL reuse the grid filter escaping, type casts, and
  identifier quoting. Their results are ordinary temporary results, so
  `get_result`, `open_result_tab`, `export_csv`, and `release_result` work
  unchanged.
- Cancelling `CREATE TABLE ... AS SELECT` now reports cancellation instead of a
  DuckDB interrupt error.

## [0.2.1] - 2026-12-12

### Changed

- Faster CI and macOS release builds with the official DuckDB v2.0.1 library
  pinned by SHA-256. Each DMG includes the signed library for its architecture.
- Release checks mount the Apple Silicon and Intel DMGs, verify the signatures,
  and launch the packaged executable.

## [0.2.0] - 2026-12-12

### Added

- A shared Query Service and local `csvx-ipc` socket contract behind the grid.
  SQL console results are registered in its result store, and the service can
  materialize large SQL results, preview them with a bounded sample, and export
  them as CSV without loading every row into the UI.
- A local MCP stdio server for Codex, Claude Code, and DSH with nine tools:
  `list_datasets`, `get_active_dataset`, `describe_dataset`, `preview_rows`,
  `execute_sql`, `get_result`, `open_result_tab`, `export_csv`, and
  `release_result`.
- MCP settings for enabling the server, read-only/write access, and copying
  connection commands for Codex, Claude Code, and DSH.
- SEP-2640 skills served over MCP: `explore-dataset`, `duckdb-sql`,
  `compare-csv`, `analyze-activity`, and `export-results`.

### Changed

- Renamed the table library to Datasets in the English and Russian UI and in
  the documentation.
- Settings now open on a full-screen General/MCP surface with a sidebar, and
  boolean MCP options use switches instead of button pairs.

## [0.1.1] - 2026-12-10

### Added

- SQL syntax highlighting and schema-aware autocomplete for tables, columns,
  keywords, and DuckDB functions.

### Fixed

- SQL result tables preserve scalar column types such as `TIMESTAMP`, `DATE`,
  and `DECIMAL` for display and sorting.
- The engine shuts down deterministically, avoiding a race when it exits.

## [0.1.0] - 2026-12-10

### Added

- Native macOS CSV/TSV explorer with English and Russian UI, themes, and
  adjustable table density.
- Automatic schema detection, file preview, import progress, and cancellation.
- Local table library and restored sessions with per-tab filters and sort order.
- Virtualized grid with multi-condition filters, search, sorting, row counts,
  sums, cell and range selection, and copying.
- SQL console with query cancellation, a filterable result grid, and full CSV
  export. Filtered table views can also be exported to CSV.
- macOS DMG builds for Apple Silicon and Intel.
