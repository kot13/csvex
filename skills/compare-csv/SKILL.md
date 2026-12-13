---
name: compare-csv
description: Compare two CSV datasets in CSV Explorer, including the current filtered tab slice. Use when the user asks what changed between two files, which keys are missing on either side, whether duplicates or nulls differ, or which rows have different values. Produces a diff result and can export it.
---

# Compare CSV datasets

## Workflow

1. If one side is "this tab" or "this slice", call `get_active_dataset` to get
   its id, filters, and `view_sql`. Then call `list_datasets` for the other
   side. If a file is not imported, ask the user to import it instead of reading
   arbitrary paths.
2. Call `describe_dataset` for both. Confirm the key columns, their DuckDB
   types, and row counts. Use `profile_column` on a whole-dataset comparison
   key when you need exact missing counts or common key values.
3. Normalize the join keys to the same type with `TRY_CAST` when needed.
4. Use `FULL OUTER JOIN` on the key. Compute `only_left`, `only_right`, `both`,
   `duplicate_keys`, and `null_keys` separately or in one aggregate query.
5. Compare values with `IS DISTINCT FROM` so NULL is handled explicitly. Report
   NULL differences separately from value differences.
6. Give the user a short summary and a `result_id`. Export the diff with
   `export_csv` when they need the full file.

## Rules

- Count duplicate keys in the actual comparison scope, including any active
  tab filters, before interpreting the join.
- Do not treat `NULL = NULL` as a match. Use `IS NOT DISTINCT FROM` only when
  the user explicitly wants nulls treated as equal.
- Do not read arbitrary filesystem paths through `read_csv_auto` without
  explicit user confirmation.
- State what was compared: key, columns, case sensitivity, and row counts.
- If the comparison is large, export the diff instead of returning every row.
- To compare a filtered slice with the full table, use the active `view_sql` as
  one side of the join and the unfiltered table as the other.
