# Changelog

## [Unreleased]

## [0.4.2] - 2026-12-15

### Added

- Configurable dashboard charts: horizontal bars, vertical columns, 100%
  stacked columns, line charts with up to five series, and pie charts. Each
  chart card stores its kind, a 1–100 category limit (default 12) and up to
  four extra numeric series for line and stacked charts; **Chart settings**
  edits them in the app, and dashboard MCP tools and `dashboards.json` expose
  the same configuration.
- Saved datasets can be updated from a new CSV file without changing the
  dataset name, title, descriptions, saved views or dashboards. The preview
  compares the file schema with the dataset, reports missing columns, changed
  types and added columns, and blocks incompatible replacements. A successful
  replacement is atomic, refreshes open dataset tabs and open dashboards, and
  rolls back on read or conversion errors.
- MCP connection failures now distinguish a missing socket, permission denial,
  refused connection, connect or handshake timeouts, and protocol mismatch
  through `error.reason`, with a focused hint for each cause.
- Codex MCP registration uses a workspace launcher at
  `<data_dir>/mcp/csv-explorer-mcp`. It keeps the workspace `CSVX_DATA_DIR`,
  survives build path changes, and is refreshed when the app owns the MCP
  socket; settings show when the launcher is ready, and the copied prompt
  updates an existing registration.

### Changed

- Launching a second CSV Explorer GUI process for the same data directory now
  exits before opening DuckDB instead of falling back to a temporary in-memory
  workspace that could not see the saved datasets.
- Relative `CSVX_DATA_DIR` paths are resolved to absolute paths so the GUI and
  MCP process agree on the workspace.

### Fixed

- Pie charts on dashboards now grow with the available card area instead of
  stopping at a fixed 240 px height, while staying within the card width.
- Vertical bar charts now thin their band labels according to the available
  chart width and label length, so long category names no longer overlap on the
  x axis.

## [0.4.1] - 2026-12-14

### Added

- Dashboard cards can be dragged by their title and resized from the corner;
  placement and spans are saved in `dashboards.json` (`widgets[].layout`), and
  old dashboards keep their row-major grid until arranged.
- The Analysis chart sidebar has a draggable divider between 220 and 900 px;
  its width is restored from `workspace.json`.
- Dataset and column descriptions can be edited in the Details section and are
  stored as DuckDB comments in `workspace.duckdb`. MCP `list_datasets`,
  `describe_dataset` and `profile_column` return them to the agent.
- Saved datasets can be renamed from the library row menu without changing the
  table name, open tab source, or CSV file; MCP dataset titles follow the new
  name.

## [0.4.0] - 2026-12-14

### Added

- Searchable Library tabs for datasets, views, SQL queries and dashboards,
  dataset links, source filters and restored library state.
- MCP dashboard preview (`validate_dashboard`), active dashboard, open and
  duplicate tools, incremental widget edits and filter diagnostics on individual
  cards — 23 tools in total.
- Dashboards over one saved dataset: a versioned `dashboards.json`, a library
  section, dashboard tabs, metric cards and horizontal bar charts, shared
  filters, manual refresh, and an in-window presentation mode. Pin a result directly
  from Analysis or add a row count in the dataset's Dashboard section.
  The first widget saves the dashboard. Linked saved views remain supported.
- MCP tools `list_dashboards`, `get_dashboard`, and `get_dashboard_data` with
  the `dashboards/list|get|data` IPC methods and the `dashboard_not_found` error
  code. Dashboard execution reuses `QueryService` and does not add results to
  the shared Result Store.
- MCP tools `create_dashboard`, `update_dashboard`, and `delete_dashboard`,
  gated by a new `mcp_allow_write_dashboards` setting, with the
  `dashboards/create|update|delete` IPC methods and the
  `dashboard_write_not_allowed` error code.
- SQL widgets on dashboards. Each widget can run its own read-only
  `SELECT`/`WITH` query and bind a metric `column` or chart `label`/`value` from
  the result, up to 1000 rows per refresh. Add or edit them from the dashboard
  panel; MCP accepts `sql` inside a widget. SQL is validated before it is saved.
  Dashboards themselves remain dataset-scoped and cannot be created from SQL.

### Changed

- Saving a named view under the same title keeps its id, so dashboard widgets
  keep their source.
- Removed the "Cell value" toolbar button from standalone table tabs; the value
  panel opens on a cell double-click. Dataset sections keep the "Details"
  button.
- The grid supports drag selection across cells, full-row selection by row
  number, and copying the selected range with Cmd+C or Ctrl+C. Every cell in
  the range, including the last, uses the active-cell highlight without shifting
  cell content, and the previous single-cell selection is cleared.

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
