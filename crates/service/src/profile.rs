//! Parsing for column profiling queries.
//!
//! The SQL itself lives in `csvx_engine::sql`; this module turns the temporary
//! query results into the serializable types the UI renders.

use std::collections::HashMap;

use csvx_engine::QueryResult;

use crate::dataset::{ColumnProfile, HistogramBin, ProfileValue};

const MAX_PROFILE_TEXT: usize = 500;

fn index(columns: &[String]) -> HashMap<&str, usize> {
    columns
        .iter()
        .enumerate()
        .map(|(position, name)| (name.as_str(), position))
        .collect()
}

fn cell<'a>(
    row: &'a [Option<String>],
    index: &HashMap<&str, usize>,
    name: &str,
) -> Option<&'a str> {
    index
        .get(name)
        .and_then(|position| row.get(*position))
        .and_then(Option::as_deref)
}

fn text(row: &[Option<String>], index: &HashMap<&str, usize>, name: &str) -> Option<String> {
    cell(row, index, name).map(|value| {
        if value.chars().count() > MAX_PROFILE_TEXT {
            value.chars().take(MAX_PROFILE_TEXT).collect()
        } else {
            value.to_string()
        }
    })
}

fn number(row: &[Option<String>], index: &HashMap<&str, usize>, name: &str) -> Option<f64> {
    cell(row, index, name)?.parse().ok()
}

fn integer(row: &[Option<String>], index: &HashMap<&str, usize>, name: &str) -> Option<u64> {
    let value = number(row, index, name)?;
    (value >= 0.0 && value.is_finite()).then(|| value.round() as u64)
}

/// Parse the rows of `SUMMARIZE SELECT * FROM relation`.
pub(crate) fn parse_summarize(
    result: &QueryResult,
    rows: u64,
) -> Result<Vec<ColumnProfile>, String> {
    let index = index(&result.columns);
    if !index.contains_key("column_name") {
        return Err("SUMMARIZE did not return column_name".into());
    }
    let mut profiles = Vec::with_capacity(result.rows.len());
    for row in &result.rows {
        let Some(name) = cell(row, &index, "column_name") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        // SUMMARIZE reports COUNT(*) in `count` and the missing share rounded
        // to two decimals in `null_percentage`. The exact null count comes from
        // [`null_count_sql`] when a single column is expanded.
        let rows = integer(row, &index, "count").unwrap_or(rows);
        let null_percentage = number(row, &index, "null_percentage").unwrap_or_else(|| {
            if rows == 0 {
                0.0
            } else {
                let non_null = integer(row, &index, "count").unwrap_or(rows);
                (rows.saturating_sub(non_null)) as f64 * 100.0 / rows as f64
            }
        });
        let nulls = ((rows as f64) * null_percentage / 100.0)
            .round()
            .clamp(0.0, rows as f64) as u64;
        let non_null = rows.saturating_sub(nulls);
        profiles.push(ColumnProfile {
            name: name.to_string(),
            duck_type: cell(row, &index, "column_type")
                .unwrap_or("VARCHAR")
                .to_string(),
            description: String::new(),
            rows,
            non_null,
            nulls,
            null_percentage,
            approx_unique: integer(row, &index, "approx_unique"),
            min: text(row, &index, "min"),
            max: text(row, &index, "max"),
            avg: text(row, &index, "avg"),
            std: text(row, &index, "std"),
            q25: text(row, &index, "q25"),
            q50: text(row, &index, "q50"),
            q75: text(row, &index, "q75"),
        });
    }
    Ok(profiles)
}

/// Parse the single row of [`csvx_engine::sql::null_count_sql`].
pub(crate) fn parse_null_count(result: &QueryResult) -> Option<(u64, u64)> {
    let index = index(&result.columns);
    let row = result.rows.first()?;
    Some((
        integer(row, &index, "rows")?,
        integer(row, &index, "non_null")?,
    ))
}

/// Parse the rows of [`csvx_engine::sql::top_values_sql`].
pub(crate) fn parse_top_values(result: &QueryResult) -> Vec<ProfileValue> {
    let index = index(&result.columns);
    result
        .rows
        .iter()
        .map(|row| ProfileValue {
            value: cell(row, &index, "value").map(str::to_string),
            count: integer(row, &index, "count").unwrap_or_default(),
        })
        .collect()
}

/// Parse the rows of [`csvx_engine::sql::histogram_sql`] into `bins` buckets.
///
/// The query returns one row per non-empty bucket plus the shared `lo`/`hi`
/// bounds. Empty columns produce no bins; a constant column produces one bin
/// containing every non-null value.
pub(crate) fn parse_histogram(
    result: &QueryResult,
    bins: u32,
) -> Result<Vec<HistogramBin>, String> {
    let index = index(&result.columns);
    for required in ["lo", "hi", "bin", "count"] {
        if !index.contains_key(required) {
            return Err(format!("histogram query did not return {required}"));
        }
    }
    let Some(first) = result.rows.first() else {
        return Ok(Vec::new());
    };
    let Some(lower) = number(first, &index, "lo") else {
        return Ok(Vec::new());
    };
    let Some(upper) = number(first, &index, "hi") else {
        return Ok(Vec::new());
    };
    if !lower.is_finite() || !upper.is_finite() {
        return Ok(Vec::new());
    }
    let bins = bins.clamp(2, 100);
    if lower == upper {
        let count = result
            .rows
            .iter()
            .map(|row| integer(row, &index, "count").unwrap_or_default())
            .sum();
        return Ok(vec![HistogramBin {
            lower,
            upper,
            count,
        }]);
    }
    let width = (upper - lower) / f64::from(bins);
    let mut counts = vec![0u64; bins as usize];
    for row in &result.rows {
        let Some(bucket) = integer(row, &index, "bin") else {
            continue;
        };
        if let Some(slot) = counts.get_mut(bucket as usize) {
            *slot = slot.saturating_add(integer(row, &index, "count").unwrap_or_default());
        }
    }
    Ok((0..bins)
        .map(|bucket| HistogramBin {
            lower: lower + width * f64::from(bucket),
            upper: if bucket + 1 == bins {
                upper
            } else {
                lower + width * f64::from(bucket + 1)
            },
            count: counts[bucket as usize],
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(columns: &[&str], rows: Vec<Vec<Option<&str>>>) -> QueryResult {
        QueryResult {
            columns: columns.iter().map(|name| name.to_string()).collect(),
            column_types: vec![String::new(); columns.len()],
            rows: rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|cell| cell.map(str::to_string))
                        .collect()
                })
                .collect(),
            truncated: false,
            elapsed_ms: 0,
            message: None,
        }
    }

    #[test]
    fn summarize_counts_nulls_and_keeps_bounds() {
        let result = result(
            &[
                "column_name",
                "column_type",
                "min",
                "max",
                "approx_unique",
                "avg",
                "std",
                "q25",
                "q50",
                "q75",
                "count",
                "null_percentage",
            ],
            vec![vec![
                Some("amount"),
                Some("DECIMAL(10,2)"),
                Some("0.00"),
                Some("1250.00"),
                Some("3"),
                Some("743.50"),
                Some("546.9"),
                Some("490.25"),
                Some("980.50"),
                Some("1115.25"),
                Some("3"),
                Some("33.333"),
            ]],
        );
        let profiles = parse_summarize(&result, 3).expect("summarize");
        assert_eq!(profiles.len(), 1);
        let profile = &profiles[0];
        assert_eq!(profile.non_null, 2);
        assert_eq!(profile.nulls, 1);
        assert_eq!(profile.approx_unique, Some(3));
        assert_eq!(profile.min.as_deref(), Some("0.00"));
        assert_eq!(profile.q50.as_deref(), Some("980.50"));
        assert!((profile.null_percentage - 33.333).abs() < 1e-3);
    }

    #[test]
    fn missing_summarize_columns_are_reported() {
        let result = result(&["other"], vec![]);
        assert!(parse_summarize(&result, 0).is_err());
    }

    #[test]
    fn null_count_returns_exact_totals() {
        let counts = result(&["rows", "non_null"], vec![vec![Some("3"), Some("2")]]);
        assert_eq!(parse_null_count(&counts), Some((3, 2)));
        assert_eq!(parse_null_count(&result(&["rows"], vec![])), None);
    }

    #[test]
    fn top_values_keep_null_and_order() {
        let result = result(
            &["value", "count"],
            vec![vec![None, Some("5")], vec![Some("beta"), Some("2")]],
        );
        assert_eq!(
            parse_top_values(&result),
            vec![
                ProfileValue {
                    value: None,
                    count: 5
                },
                ProfileValue {
                    value: Some("beta".into()),
                    count: 2
                }
            ]
        );
    }

    #[test]
    fn histogram_fills_empty_buckets_and_constant_columns() {
        let rows = result(
            &["lo", "hi", "bin", "count"],
            vec![
                vec![Some("0"), Some("10"), Some("0"), Some("2")],
                vec![Some("0"), Some("10"), Some("9"), Some("3")],
            ],
        );
        let bins = parse_histogram(&rows, 10).expect("histogram");
        assert_eq!(bins.len(), 10);
        assert_eq!(bins[0].count, 2);
        assert_eq!(bins[0].lower, 0.0);
        assert_eq!(bins[0].upper, 1.0);
        assert_eq!(bins[9].count, 3);
        assert_eq!(bins[9].upper, 10.0);
        assert_eq!(bins[4].count, 0);

        let constant = result(
            &["lo", "hi", "bin", "count"],
            vec![vec![Some("7"), Some("7"), Some("0"), Some("4")]],
        );
        assert_eq!(
            parse_histogram(&constant, 10).expect("constant"),
            vec![HistogramBin {
                lower: 7.0,
                upper: 7.0,
                count: 4
            }]
        );
    }

    #[test]
    fn empty_histogram_is_empty() {
        let result = result(
            &["lo", "hi", "bin", "count"],
            vec![vec![None, None, None, None]],
        );
        assert!(parse_histogram(&result, 10).expect("empty").is_empty());
    }
}
