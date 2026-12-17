# Changelog

## [Unreleased]

## [0.5.4] - 2026-12-17

### Added

- CSV and TSV files can be opened from Finder's or Explorer's context-menu
  **Open With** entry. The macOS bundle declares both document types as an
  alternate viewer; on Windows the portable build registers per-user file
  associations when it starts. A running app receives newly selected files
  through a workspace-local activation channel, so opening a file with the
  app already open uses the existing window even when MCP is disabled.
  Multiple files are queued one after another and the app also accepts
  `csv-explorer FILE.csv [FILE.tsv ...]` on the command line.

## [0.5.3] - 2026-12-17

### Added

- The table filter panel now has a **Columns** selector to show or hide columns
  and drag them into a new order with a full row-shaped drag preview.
  **Clear all columns** hides every column and leaves only row numbers in the
  grid; **Show all columns** restores them. The chosen set and order are used
  by the grid, filters, copy, export and analysis, and are restored with the
  tab or a saved view.
- Dataset and SQL-result tabs now have their own **SQL** section between
  **Table** and **Details**, with an independent query and last result per
  table. **Run selection** executes only the highlighted SQL fragment. The
  per-table query-console jump button and the workspace SQL / Ask AI buttons
  inside the SQL view were removed.

### Fixed

- Hiding columns or pressing **Clear all columns** no longer leaves TableState
  with a stale cached header list. Hiding or clearing the last visible column
  used to panic with an out-of-bounds index in `render_th`; the table now
  rebuilds its cached header cells and column bounds after every column change.
- SQL results with `TIMESTAMPTZ` no longer fail for named IANA timezones such
  as `UTC`, `Europe/Moscow` and `Europe/Berlin`. Arrow now ships with
  `chrono-tz` timezone handling, including DST transitions and fixed UTC
  offsets. Native temporal column types are preserved in result snapshots,
  temporal `infinity` literals remain usable, and a cell that still cannot
  be formatted becomes `NULL` instead of discarding the complete query result.
- Quitting CSV Explorer while the local Ask AI worker was generating or
  releasing a model no longer aborts in `ggml_metal_rsets_free`. The app now
  cancels and joins the worker, so llama.cpp releases its Metal context before
  process-exit static destructors run.

## [0.5.2] - 2026-12-17

### Added

- **Settings → Ask AI** now shows the memory each model needs, marks the most
  capable model that fits into this computer's physical memory as recommended,
  and shows this computer's memory. Downloads that do not fit are disabled and
  a download started programmatically is rejected by the same check.
- Qwen3.5 27B · Q4_K_M and Qwen3.5 35B-A3B · Q4_K_M in the built-in Ask AI
  catalogue, with pinned Hugging Face revisions, sizes, SHA-256 checksums, and
  measured memory requirements. Qwen3.5 2B entries were removed.
- **Choose a Model File…** in **Settings → Ask AI** selects a user-supplied
  GGUF file without copying it. The GGUF signature and an estimated memory
  requirement are checked before selection; the file can be removed from Ask
  AI without deleting it.

### Changed

- Ask AI model descriptions were refreshed. Qwen3.5 4B is explicitly marked
  as being below the recommended minimum and prone to mistakes.
- `settings.json` uses format version 4 and adds `local_model_path`, which
  takes precedence over `local_model_id` while the custom file is selected.
  Existing settings are preserved.

## [0.5.1] - 2026-12-17

### Fixed

- The app starts again: static key bindings use explicit platform modifiers
  (`cmd-*` on macOS, `ctrl-*` on Windows) instead of the OS-dependent
  `secondary-*` alias, which `KeyBinding::new` does not resolve and rejected at
  startup.

## [0.5.0] - 2026-12-17

### Added

- Local Qwen3.5 models running in-process through `llama.cpp` and the Rust
  `llama-cpp-2` bindings. The **Ask AI** side panel opens over the current
  screen and provides streaming chat, cancellation, collapsible tool cards,
  SQL confirmation, and a **New chat** reset. The composer is a rounded
  auto-growing block with an embedded circular send/stop button, chat follows
  the newest content, and the settings shortcut disappears once a model is
  configured.
- Ask AI renders assistant replies with Markdown, lets chat text and tool
  details be selected and copied, and shows the complete tool result in the
  expanded card. The copy sent back to the model keeps the existing
  6000-character cap.
- The Ask AI **Generating** status shimmers while the model is producing a
  reply, and each completed turn reports its active response time and total
  prompt-plus-response token count.
- **Settings → Ask AI** downloads a curated catalogue of GGUF models from
  pinned Hugging Face revisions, verifies exact size and SHA-256, shows
  progress, supports cancellation, and lets the user switch models. No model is
  bundled with the app and no download starts at launch.
- Ask AI uses the same 23-tool catalogue as MCP and calls the same
  request dispatcher and `QueryService` through `LocalToolHost`. Read-only tools
  run automatically; SQL, analysis, exports, result tabs, and dashboard changes
  require confirmation. MCP write settings still apply, and SQL results created
  by the assistant are marked with `source: "assistant"`.
- Configurable local context (default 16 384 tokens) and response limit (default
  2048 tokens). Conversation history is trimmed by whole turns.

- Windows 10/11 x64 build: the app now uses named pipes for local MCP IPC and a
  Windows file lock for one app instance per workspace. `xtask bundle` creates
  `dist/CSV-Explorer-<version>-x64.zip` with the executable, `duckdb.dll`,
  MCP skills, and license files. CI tests Windows, and the release workflow
  publishes the ZIP with the macOS DMGs and `SHA256SUMS`. Windows builds are
  not code-signed.
- The Windows MCP connection commands for Codex and Claude Code register the
  executable directly with PowerShell-safe quoting and pass a custom workspace
  through `--env`; the DSH YAML patch works unchanged.
- Keyboard shortcuts use the platform primary modifier (Ctrl on Windows, Cmd
  on macOS), and shortcut tooltips follow the same platform labels.
- Settings, session, saved-view, dashboard, and chat state files now use a
  Windows-compatible atomic replacement instead of `std::fs::rename`, which
  cannot overwrite an existing file on Windows.
- The Ask AI panel has a **Download chat history** button that saves the
  conversation as JSON: visible messages, tool arguments and full results,
  telemetry, settings, the system prompt, and the model history used for
  context. The export now records the state at question time: the captured
  system prompt, the model and limits used for each turn, turn timestamps,
  errors and telemetry, and every model call with its duration, token usage,
  and raw output before reasoning and tool-call markup were parsed.
- Ask AI chat history is saved automatically in the workspace's `chat.json`
  after a turn finishes and restored on the next launch, including visible
  tool cards, telemetry, turn diagnostics, and the grouped model history used
  for the next question. **New chat** removes the saved conversation.
  Interrupted tool calls are shown as cancelled after a restart. Each chat
  has a stable chat ID, and **Download chat history** suggests
  `ask-ai-chat-<chat_id>.json`; **New chat** starts a new ID.
- The Ask AI `@` element picker has taller rows with spacing between the
  title and ID line, so entries no longer overlap.
- Downloaded local models can be deleted from **Settings → Ask AI**. Deleting
  the selected model clears the selection; the GGUF file and any partial
  download are removed from the models directory.
- Qwen3.5 9B · Q4_K_M is available in the built-in Ask AI model catalogue.
- The library menu of every dataset, saved view, SQL query, and dashboard has
  **Copy ID**. The ID is copied to the clipboard and the library confirms it
  with a notice.
- Dashboard widget cards have a **Copy widget ID** button that copies the
  widget ID and shows it in a notice. The move-left and move-right arrow
  buttons are removed; cards are still moved by dragging or with the keyboard.
- The Ask AI composer has `@` autocomplete for dataset IDs, widget IDs, saved
  views, SQL queries, and dashboards. The list filters by ID, title, and
  context and inserts `@<id>` with the mouse or with Enter/Tab after arrow-key
  navigation.

### Changed

- `settings.json` uses format version 3. New fields have defaults, so existing
  settings and workspaces are preserved.
- The MCP write switches are now labelled as applying to both MCP and the local
  assistant. The local-only invariant permits exactly one network operation: an
  explicit, user-requested model download from Settings.

- Qwen3.5 0.8B was removed from the downloadable model catalogue. A selected
  model id that is no longer in the catalogue is ignored when settings load;
  an existing file is not deleted automatically.

### Fixed

- Local models that pass tool arguments as stringified JSON now work with
  dashboard tools. Quoted arrays and objects, nested stringified values, and
  escaped JSON are unwrapped according to the tool schema, so
  `create_dashboard` receives `widgets` as a sequence.
- Dashboards created or updated through MCP and Ask AI with an `analytics`
  widget but no `measure` now select the first numeric aggregate, matching the
  UI. Missing aggregate aliases are filled with the same derived names as the
  analyzer.
- Scrolling the Ask AI chat no longer scrolls the page behind the panel, and
  pointer input over the panel no longer reaches the covered screen.
- A single dashboard card that was never arranged now occupies one grid column
  instead of the full dashboard width, so changing 1/2/3 grid columns changes
  its width as it does for other cards.
- The edit panel of a widget with a pinned analysis or a saved view now has
  **Edit SQL**. It opens the SQL panel with an equivalent query, and saving
  switches the widget to its own SQL source while keeping its title, position,
  and chart settings.
- The SQL widget panel now has an explicit **Save** button. Metric and chart
  options select the binding; checking SQL restores the widget's existing
  binding when its columns are still present, otherwise it picks the same kind,
  so an edited query can be stored in one step.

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
