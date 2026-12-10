# Changelog

## [Unreleased]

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
