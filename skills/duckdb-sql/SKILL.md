---
name: duckdb-sql
description: Group or aggregate CSV Explorer data, find or rerun a saved view or named query, inspect a saved dashboard, or write and debug DuckDB SQL for joins, windows, calculated columns, and custom queries.
---

# Analyze data and run queries in CSV Explorer

## Find the source

- For an open tab or its filtered slice, call `get_active_dataset`. Use the
  returned dataset ID and schema. To rerun the analysis configured in that
  tab, pass its `analytics` as `run_analysis.query`.
- For a saved report, view, or named SQL query, call `list_saved_views` and
  follow `next_offset` as needed. Call `get_saved_view` with the matching
  `view_id`. If the user asks what is saved, describe the definition. When they
  ask to run it, pass a dataset view's populated `analytics` and `dataset_id`
  to `run_analysis`. For a dataset view with no saved analysis, use its
  `query.filters` and `query.search` as the source for any requested grouping.
  For `kind: "sql"`, pass the saved `sql` to `execute_sql` as requested.
- For a saved dashboard, call `list_dashboards` and follow `next_offset` as
  needed. Call `get_dashboard` to read its dataset, shared filters, layout and
  widgets. Use `get_dashboard_data` to reproduce the current metric values and
  chart points. If the user asks for a different filter or breakdown, use the
  widget's pinned `analytics` or resolve its `view_id` with `get_saved_view`.
  Run the adjusted query with `run_analysis`, including applicable shared
  filters. A widget with its own `sql` can be changed through
  `update_dashboard` using `update_widgets` with its `widget_id` and changed
  fields. Use `add_widgets` to append and `remove_widget_ids` for removals.
  Only send `widgets` to intentionally replace every card. For SQL widgets
  use `column` for a metric or `label` and `value` for a chart. Shared filters
  apply to matching output columns after SQL runs. Check each widget's
  `applied_filters` and `ignored_filters` before comparing values.
  Chart widgets store `chart.kind`, `chart.limit`, and `chart.extra_series`;
  read them with `get_dashboard` and replace them through `add_widgets` or
  `update_widgets` when the user asks to change the chart type, category limit,
  or additional series.
- Use `get_active_dashboard` for the current dashboard. Preview create or edit
  arguments with `validate_dashboard` before writing. Use `open_dashboard`
  to show a saved dashboard. To copy it use `duplicate_dashboard` with a
  unique title. Creation, duplication, edits and deletion require dashboard
  writes in Settings → MCP.
- For another imported dataset or temporary result, find its ID with
  `list_datasets`. Use `describe_dataset` with `include_stats: false` when you
  only need the schema.

## Choose the tool

- Use `run_analysis` for grouping by existing columns with `count`,
  `count_distinct`, `sum`, `avg`, `min`, or `max`. Pass `dataset_id` and a
  `query` with `group_by`, `aggregates`, and any `sort` or `limit`. Omit the
  column on `count` to count rows. Add `query.source` to filter before grouping.
  For a new analysis of the current slice, pass `active.filters` as
  `query.source.filters`. The grid already includes global search there.
- Use `execute_sql` for explicit SQL requests, joins, windows, calculated
  grouping keys such as `date_trunc`, or aggregates outside `run_analysis`.
  For a SQL query over the active slice, wrap `active.view_sql` as a subquery.
  For newly written analytical SQL, send one `SELECT` or `WITH` statement.

Use the returned `result_id` with `get_result` for more rows, `open_result_tab`
to show the result in the app, or `export_csv` to save it. If `limit_reached` is
true, report the row limit and the possibility of additional groups. If
`truncated` is true, report that only retained rows are available.

## Rules

- Use explicit column names and double-quote identifiers with spaces,
  punctuation, or mixed case. Quote SQL strings with single quotes and double
  embedded quotes.
- Filter and aggregate before materializing large data. Avoid `SELECT *` on a
  large dataset unless the user explicitly needs every column.
- Use `TRY_CAST` for dirty values, `date_trunc` for time buckets, `QUALIFY` for
  window filters, and `approx_count_distinct` for a fast unique estimate.
- `NULL` is not equal to anything. Use `IS NULL`, `IS NOT NULL`, or
  `IS DISTINCT FROM` when comparing values that may be null.
- Read `references/examples.sql` when you need a pattern. Replace `"ds_sales"`
  and the column names with the real ones.
- Writes (`CREATE`, `INSERT`, `DROP`, and similar) require the user to enable
  them in CSV Explorer settings. Prefer read-only analysis.
