//! Query model and SQL for the analysis panel.
//!
//! An analysis groups a dataset by zero or more columns, computes aggregates
//! over each group, and applies the same filters and quick search as the grid.
//! The result is a regular `SELECT`, so it can be materialized and exported
//! through the existing query paths.

use serde::{Deserialize, Serialize};

use crate::error::{EngineError, EngineResult};
use crate::schema::{ColumnSpec, GridQuery};
use crate::sql::{filter_clause_literal, numeric_type, quote_ident};

/// Default cap on analysis output rows.
pub const DEFAULT_LIMIT: u32 = 1_000;
/// Hard cap accepted from clients. The service additionally caps the result
/// store, but the SQL itself is bounded so a wide grouping cannot run forever.
pub const MAX_LIMIT: u32 = 100_000;
/// Maximum number of grouping columns in one analysis.
pub const MAX_GROUPS: usize = 32;
/// Maximum number of aggregates in one analysis.
pub const MAX_AGGREGATES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregateFn {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
}

impl AggregateFn {
    pub fn sql_name(self) -> &'static str {
        match self {
            Self::Count | Self::CountDistinct => "COUNT",
            Self::Sum => "SUM",
            Self::Avg => "AVG",
            Self::Min => "MIN",
            Self::Max => "MAX",
        }
    }

    /// Stable key used in aliases and in UI choices.
    pub fn key(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::CountDistinct => "count_distinct",
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Min => "min",
            Self::Max => "max",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "count" => Some(Self::Count),
            "count_distinct" => Some(Self::CountDistinct),
            "sum" => Some(Self::Sum),
            "avg" => Some(Self::Avg),
            "min" => Some(Self::Min),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    /// `COUNT(*)` works without a column; every other function needs one.
    pub fn requires_column(self) -> bool {
        !matches!(self, Self::Count)
    }

    pub fn numeric_only(self) -> bool {
        matches!(self, Self::Sum | Self::Avg)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aggregate {
    pub function: AggregateFn,
    /// Empty for `COUNT(*)`.
    #[serde(default)]
    pub column: String,
    /// Output column name. Empty means "derive one with [`default_alias`]".
    #[serde(default)]
    pub alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyticsSort {
    /// A grouping column or an aggregate alias.
    pub column: String,
    #[serde(default)]
    pub descending: bool,
}

/// Grouping, aggregates, filters, sort and row cap for one analysis.
///
/// `source.sort` is ignored: the grid sort applies to raw rows, while the
/// aggregated output is ordered by [`AnalyticsQuery::sort`] or, by default,
/// by the grouping columns. `source.filters` and `source.search` are applied
/// before grouping, so an analysis can describe the current filtered view.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyticsQuery {
    #[serde(default)]
    pub group_by: Vec<String>,
    #[serde(default)]
    pub aggregates: Vec<Aggregate>,
    #[serde(default)]
    pub source: GridQuery,
    #[serde(default)]
    pub sort: Option<AnalyticsSort>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl AnalyticsQuery {
    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
    }
}

/// A readable default alias: `SUM("Order Total")` becomes `sum_order_total`.
pub fn default_alias(function: AggregateFn, column: &str) -> String {
    let mut stem = String::new();
    for ch in column.chars() {
        if ch.is_ascii_alphanumeric() {
            stem.push(ch.to_ascii_lowercase());
        } else if !stem.ends_with('_') {
            stem.push('_');
        }
    }
    let stem = stem.trim_matches('_');
    let stem = &stem[..stem.len().min(60)];
    if stem.is_empty() {
        function.key().to_string()
    } else {
        format!("{}_{stem}", function.key())
    }
}

fn alias_is_valid(alias: &str) -> bool {
    !alias.trim().is_empty() && alias.chars().count() <= 128 && !alias.chars().any(char::is_control)
}

fn column_exists(columns: &[ColumnSpec], name: &str) -> bool {
    columns
        .iter()
        .any(|column| column.name.eq_ignore_ascii_case(name))
}

fn column_type<'a>(columns: &'a [ColumnSpec], name: &str) -> Option<&'a str> {
    columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(name))
        .map(|column| column.duck_type.as_str())
}

/// SQL for one analysis. Filter values are inlined as escaped literals because
/// materialization runs through `EngineHandle` without bound parameters.
pub fn analytics_sql(
    table: &str,
    columns: &[ColumnSpec],
    query: &AnalyticsQuery,
) -> EngineResult<String> {
    if columns.is_empty() {
        return Err(EngineError::InvalidInput("table has no columns".into()));
    }
    if query.group_by.len() > MAX_GROUPS {
        return Err(EngineError::InvalidInput(format!(
            "at most {MAX_GROUPS} grouping columns"
        )));
    }
    if query.aggregates.len() > MAX_AGGREGATES {
        return Err(EngineError::InvalidInput(format!(
            "at most {MAX_AGGREGATES} aggregates"
        )));
    }
    if query.group_by.is_empty() && query.aggregates.is_empty() {
        return Err(EngineError::InvalidInput(
            "select a grouping column or an aggregate".into(),
        ));
    }

    let mut groups = Vec::with_capacity(query.group_by.len());
    for name in &query.group_by {
        if !column_exists(columns, name) {
            return Err(EngineError::InvalidInput(format!("unknown column: {name}")));
        }
        if groups
            .iter()
            .any(|group: &String| group.eq_ignore_ascii_case(name))
        {
            return Err(EngineError::InvalidInput(format!(
                "duplicate grouping column: {name}"
            )));
        }
        groups.push(name.clone());
    }

    let mut output = groups.clone();
    let mut aggregates = Vec::with_capacity(query.aggregates.len());
    for aggregate in &query.aggregates {
        let column = aggregate.column.trim();
        let explicit_alias = !aggregate.alias.trim().is_empty();
        let mut alias = if explicit_alias {
            aggregate.alias.trim().to_string()
        } else {
            default_alias(aggregate.function, column)
        };
        if !alias_is_valid(&alias) {
            return Err(EngineError::InvalidInput(format!(
                "invalid aggregate alias: {alias}"
            )));
        }

        let expression = if column.is_empty() {
            if aggregate.function.requires_column() {
                return Err(EngineError::InvalidInput(format!(
                    "{} needs a column",
                    aggregate.function.key()
                )));
            }
            "COUNT(*)".to_string()
        } else {
            let Some(kind) = column_type(columns, column) else {
                return Err(EngineError::InvalidInput(format!(
                    "unknown column: {column}"
                )));
            };
            if aggregate.function.numeric_only() && !numeric_type(kind) {
                return Err(EngineError::InvalidInput(format!(
                    "{} needs a numeric column: {column}",
                    aggregate.function.key()
                )));
            }
            let ident = quote_ident(column);
            match aggregate.function {
                AggregateFn::Count => format!("COUNT({ident})"),
                AggregateFn::CountDistinct => format!("COUNT(DISTINCT {ident})"),
                other => format!("{}({ident})", other.sql_name()),
            }
        };

        if output.iter().any(|name| name.eq_ignore_ascii_case(&alias)) {
            if explicit_alias {
                return Err(EngineError::InvalidInput(format!(
                    "duplicate output column: {alias}"
                )));
            }
            // Derived aliases are adjusted instead of failing the whole query.
            let base = alias.clone();
            for suffix in 2..10_000 {
                let candidate = format!("{base}_{suffix}");
                if !output
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&candidate))
                {
                    alias = candidate;
                    break;
                }
            }
        }
        output.push(alias.clone());
        aggregates.push((expression, alias));
    }

    let sort = match &query.sort {
        Some(sort) if sort.column.trim().is_empty() => None,
        Some(sort) => {
            let resolved = output
                .iter()
                .find(|name| name.eq_ignore_ascii_case(sort.column.trim()))
                .cloned()
                .ok_or_else(|| {
                    EngineError::InvalidInput(format!("unknown sort column: {}", sort.column))
                })?;
            Some((resolved, sort.descending))
        }
        None => None,
    };

    let mut select = groups
        .iter()
        .map(|name| quote_ident(name))
        .collect::<Vec<_>>();
    select.extend(
        aggregates
            .iter()
            .map(|(expression, alias)| format!("{expression} AS {}", quote_ident(alias))),
    );

    let where_clause = filter_clause_literal(&query.source, columns)?;
    let where_sql = where_clause
        .map(|clause| format!(" WHERE {clause}"))
        .unwrap_or_default();

    let mut sql = format!(
        "SELECT {} FROM {}{where_sql}",
        select.join(", "),
        quote_ident(table)
    );
    if !groups.is_empty() {
        sql.push_str(&format!(
            " GROUP BY {}",
            groups
                .iter()
                .map(|name| quote_ident(name))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    match sort {
        Some((name, descending)) => sql.push_str(&format!(
            " ORDER BY {} {}",
            quote_ident(&name),
            if descending { "DESC" } else { "ASC" }
        )),
        None if !groups.is_empty() => sql.push_str(&format!(
            " ORDER BY {}",
            groups
                .iter()
                .map(|name| quote_ident(name))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        None => {}
    }
    sql.push_str(&format!(" LIMIT {}", query.limit()));
    Ok(sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Filter;

    fn columns() -> Vec<ColumnSpec> {
        vec![
            ColumnSpec {
                name: "region".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "Order Total".into(),
                duck_type: "DECIMAL(10,2)".into(),
            },
            ColumnSpec {
                name: "items".into(),
                duck_type: "INTEGER".into(),
            },
        ]
    }

    fn sales() -> AnalyticsQuery {
        AnalyticsQuery {
            group_by: vec!["region".into()],
            aggregates: vec![
                Aggregate {
                    function: AggregateFn::Sum,
                    column: "Order Total".into(),
                    alias: String::new(),
                },
                Aggregate {
                    function: AggregateFn::Count,
                    column: String::new(),
                    alias: "rows".into(),
                },
            ],
            sort: Some(AnalyticsSort {
                column: "sum_order_total".into(),
                descending: true,
            }),
            ..AnalyticsQuery::default()
        }
    }

    #[test]
    fn aliases_are_readable_and_stable() {
        assert_eq!(
            default_alias(AggregateFn::Sum, "Order Total"),
            "sum_order_total"
        );
        assert_eq!(default_alias(AggregateFn::Count, ""), "count");
        assert_eq!(
            default_alias(AggregateFn::CountDistinct, "user.id"),
            "count_distinct_user_id"
        );
        assert_eq!(AggregateFn::from_key("avg"), Some(AggregateFn::Avg));
        assert_eq!(AggregateFn::from_key("nope"), None);
    }

    #[test]
    fn grouping_sql_quotes_identifiers_and_orders_by_alias() {
        let sql = analytics_sql("ds_sales", &columns(), &sales()).expect("sql");
        assert_eq!(
            sql,
            "SELECT \"region\", SUM(\"Order Total\") AS \"sum_order_total\", COUNT(*) AS \"rows\" \
             FROM \"ds_sales\" GROUP BY \"region\" ORDER BY \"sum_order_total\" DESC LIMIT 1000"
        );
    }

    #[test]
    fn filters_and_search_apply_before_grouping() {
        let mut query = sales();
        query.source = GridQuery {
            filters: vec![Filter {
                column: "region".into(),
                op: crate::FilterOp::Contains,
                value: "o'k".into(),
            }],
            search: "acme".into(),
            sort: Some(crate::SortKey {
                column: "items".into(),
                descending: true,
            }),
        };
        query.limit = Some(0);
        let sql = analytics_sql("ds_sales", &columns(), &query).expect("sql");
        assert!(sql.contains("WHERE (CAST(\"region\" AS VARCHAR) ILIKE '%acme%' ESCAPE '$'"));
        assert!(sql.contains(" AND CAST(\"region\" AS VARCHAR) ILIKE '%o''k%' ESCAPE '$'"));
        assert!(!sql.contains("ORDER BY \"items\""));
        assert!(sql.ends_with("LIMIT 1"));
    }

    #[test]
    fn global_aggregate_has_no_group_by() {
        let query = AnalyticsQuery {
            aggregates: vec![Aggregate {
                function: AggregateFn::Avg,
                column: "items".into(),
                alias: String::new(),
            }],
            ..AnalyticsQuery::default()
        };
        let sql = analytics_sql("ds_sales", &columns(), &query).expect("sql");
        assert_eq!(
            sql,
            "SELECT AVG(\"items\") AS \"avg_items\" FROM \"ds_sales\" LIMIT 1000"
        );
    }

    #[test]
    fn groupings_are_sorted_by_default() {
        let query = AnalyticsQuery {
            group_by: vec!["region".into()],
            ..AnalyticsQuery::default()
        };
        let sql = analytics_sql("ds_sales", &columns(), &query).expect("sql");
        assert!(sql.ends_with("GROUP BY \"region\" ORDER BY \"region\" LIMIT 1000"));
    }

    #[test]
    fn validation_rejects_bad_queries() {
        let mut query = sales();
        query.group_by = vec!["missing".into()];
        assert!(analytics_sql("ds", &columns(), &query).is_err());

        let mut query = sales();
        query.group_by = vec!["region".into(), "REGION".into()];
        assert!(analytics_sql("ds", &columns(), &query).is_err());

        let mut query = sales();
        query.aggregates[0].column = "region".into();
        assert!(analytics_sql("ds", &columns(), &query).is_err());

        let mut query = sales();
        query.aggregates[0].alias = "rows".into();
        assert!(analytics_sql("ds", &columns(), &query).is_err());

        let mut query = sales();
        query.aggregates[0].alias = "region".into();
        assert!(analytics_sql("ds", &columns(), &query).is_err());

        assert!(analytics_sql("ds", &columns(), &AnalyticsQuery::default()).is_err());
    }

    #[test]
    fn derived_aliases_are_made_unique() {
        let query = AnalyticsQuery {
            aggregates: vec![
                Aggregate {
                    function: AggregateFn::Count,
                    column: String::new(),
                    alias: String::new(),
                },
                Aggregate {
                    function: AggregateFn::Count,
                    column: String::new(),
                    alias: String::new(),
                },
            ],
            ..AnalyticsQuery::default()
        };
        let sql = analytics_sql("ds", &columns(), &query).expect("sql");
        assert!(sql.contains("AS \"count\""));
        assert!(sql.contains("AS \"count_2\""));
    }

    #[test]
    fn explicit_aliases_with_quotes_and_spaces_are_quoted() {
        let query = AnalyticsQuery {
            aggregates: vec![Aggregate {
                function: AggregateFn::Min,
                column: "items".into(),
                alias: "min \"items\"".into(),
            }],
            ..AnalyticsQuery::default()
        };
        let sql = analytics_sql("ds", &columns(), &query).expect("sql");
        assert!(sql.contains("AS \"min \"\"items\"\"\""));
    }
}
