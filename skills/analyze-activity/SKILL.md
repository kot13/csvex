---
name: analyze-activity
description: Analyze activity over time in CSV Explorer for trends, active users, cohorts, retention, sessions, or missing periods.
---

# Analyze activity

## Workflow

1. If the user refers to the open tab, call `get_active_dataset`; otherwise
   call `list_datasets`. Then call `describe_dataset`. Find the timestamp column
   and check its minimum and maximum values.
2. Choose a grain (`day`, `week`, or `month`) and state it explicitly.
3. Check for duplicate events and missing periods before interpreting a trend.
   Use `profile_column` for an exact count of missing timestamps across the
   dataset. Use an aggregate over `active.view_sql` if the analysis is scoped to
   the active filtered rows.
4. Use `run_analysis` when an existing column already represents the requested
   time bucket. Group by that column and use `count_distinct` for active
   entities. For the active slice, put `active.filters` in `query.source.filters`.
   Use `execute_sql` for derived buckets (`date_trunc`), gap filling, sessions,
   and retention cohorts. Start from `active.view_sql` for a filtered tab slice.
5. Use `get_result` for a few rows and `open_result_tab` when the user wants to
   inspect the chart-ready result in the GUI.
6. Report the result, the grain, the date range, and the caveats.

## Rules

- Do not claim causation from a correlation; describe the observed pattern.
- Do not mix time zones silently. Check whether timestamps are `TIMESTAMP` or
  `TIMESTAMPTZ` and say which one you used.
- Keep the result bounded. Aggregate before materializing a long event table.
- If a period has no rows, say whether it is missing data or zero activity.
