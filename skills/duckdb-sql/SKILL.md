---
name: duckdb-sql
description: Write or debug DuckDB SQL for CSV Explorer. Use when the user asks for aggregations, joins, windows, date analysis, deduplication, or a query over an imported CSV, an in-memory result, or the current tab. Covers get_active_dataset, execute_sql, get_result, export_csv, and the examples in references/examples.sql.
---

# DuckDB SQL in CSV Explorer

## Workflow

1. If the user refers to the open tab or current view, call
   `get_active_dataset`; it returns the dataset id, schema, filters, sort, and a
   `view_sql` for the current slice. Otherwise find the dataset with
   `list_datasets`, then inspect it with `describe_dataset`. Confirm column
   names, types, and the row count.
2. Write one `SELECT` or `WITH` statement. Use explicit column names; quote
   identifiers with double quotes when they contain spaces, punctuation, or
   mixed case.
3. Call `execute_sql`. The full result is materialized inside the app; the
   response contains `result_id`, metadata, and at most 20 sample rows.
4. Use `get_result` with `offset`/`limit` when you need more examples. Use
   `export_csv` when the user needs the complete file.
5. Explain the result and the assumptions. Do not paste large tables into chat.

## Rules

- `execute_sql` accepts one statement. Do not send multiple statements.
- Quote string literals with single quotes. Escape an embedded quote by doubling
  it.
- Filter and aggregate before materializing large data. Avoid `SELECT *` on a
  large dataset unless the user explicitly needs every column.
- Use `TRY_CAST` for dirty values, `date_trunc` for time buckets, `QUALIFY` for
  window filters, and `approx_count_distinct` for a fast unique estimate.
- `NULL` is not equal to anything. Use `IS NULL`, `IS NOT NULL`, or
  `IS DISTINCT FROM` when comparing values that may be null.
- When the user asks about "this slice", use the `view_sql` from
  `get_active_dataset` as a subquery (or reproduce its filters). Compare it with
  the full dataset in the same query.
- Read `references/examples.sql` when you need a pattern. Replace `"ds_sales"`
  and the column names with the real ones.
- Writes (`CREATE`, `INSERT`, `DROP`, and similar) require the user to enable
  them in CSV Explorer settings. Prefer read-only analysis.
- If a result is truncated, say so; use a new query with `LIMIT` or an aggregate
  rather than claiming the sample is complete.
