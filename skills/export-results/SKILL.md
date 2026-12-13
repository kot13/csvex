---
name: export-results
description: Export a CSV Explorer dataset, filtered tab, analysis result, or saved report to a CSV file and return its path.
---

# Export results

## Workflow

1. If the user refers to the open tab, call `get_active_dataset`; otherwise
   confirm the `result_id` or `dataset_id` with `get_result` or
   `list_datasets`. For a saved report that needs to be run, follow the saved
   report workflow in [duckdb-sql](skill://duckdb-sql/SKILL.md) and export its
   `result_id`. Note `row_count`, `truncated`, and any `limit_reached` flag
   returned by `run_analysis`.
2. Call `export_csv` with the id and, if useful, a safe `file_name`. The app
   writes into its export folder and never overwrites an existing file.
3. Return the absolute path, row count, and byte size. Do not paste the CSV
   contents into the response.
4. If `truncated` is true, report that the file contains only retained rows.
   Rerun the original SQL if the user requests all rows.
   If `limit_reached` is true, report that the analysis reached its group limit
   and the file may omit further groups. If the user requests more groups,
   rerun the analysis with a higher limit within the supported range.
5. Offer `open_result_tab` if the user wants to inspect the result visually
   before or after exporting.

## Rules

- Never send a large CSV through the chat; export it to a file.
- Do not invent a path. The app chooses the export directory.
- Do not overwrite files. A new suffix is added automatically.
- `export_csv` exports the full dataset or result, not the active tab's
  filters. To export a filtered slice, run the `view_sql` from
  `get_active_dataset` through `execute_sql`, then export that result.
- Treat the exported file as user data: do not upload it or read unrelated
  files without explicit permission.
