---
name: export-results
description: Save a CSV Explorer result or dataset as a CSV file. Use when the user asks to export, download, share, or archive query output, especially the current tab or a result too large to inspect in chat. Calls get_active_dataset, export_csv, and reports the absolute path.
---

# Export results

## Workflow

1. If the user refers to the open tab, call `get_active_dataset`; otherwise
   confirm the `result_id` or `dataset_id` with `get_result` or
   `list_datasets`. Note `row_count` and `truncated`.
2. Call `export_csv` with the id and, if useful, a safe `file_name`. The app
   writes into its export folder and never overwrites an existing file.
3. Return the absolute path, row count, and byte size. Do not paste the CSV
   contents into the response.
4. If `truncated` is true, say that only the retained rows were exported and
   run the query again with `execute_sql` if the user needs the full result.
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
