---
name: analyze-activity
description: Analyze activity over time in CSV Explorer. Use when the user asks about trends, active users, retention, cohorts, sessions, gaps, or event frequency, including the current tab. Finds the time column, chooses a grain, runs DuckDB SQL, and leaves the result in the app.
---

# Analyze activity

## Workflow

1. If the user refers to the open tab, call `get_active_dataset`; otherwise
   call `list_datasets`. Then call `describe_dataset`. Find the timestamp column
   and check its minimum and maximum values.
2. Choose a grain (`day`, `week`, or `month`) and state it explicitly.
3. Check for duplicate events, missing periods, and null timestamps before
   interpreting a trend.
4. Run `execute_sql` with a `SELECT`/`WITH` query. Use `date_trunc` for buckets,
   `count(DISTINCT ...)` for active entities, and a first-event cohort for
   retention.
5. Use `get_result` for a few rows and `open_result_tab` when the user wants to
   inspect the chart-ready result in the GUI.
6. Report the result, the grain, the date range, and the caveats.

## Rules

- Do not claim causation from a correlation; describe the observed pattern.
- Do not mix time zones silently. Check whether timestamps are `TIMESTAMP` or
  `TIMESTAMPTZ` and say which one you used.
- Keep the result bounded. Aggregate before materializing a long event table.
- If a period has no rows, say whether it is missing data or zero activity.
