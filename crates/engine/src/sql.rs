use crate::error::{EngineError, EngineResult};
use crate::schema::{ColumnSpec, CsvSpec};

pub fn quote_ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub fn quote_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn validate_identifier(value: &str) -> EngineResult<()> {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return Err(EngineError::InvalidInput("empty identifier".into()));
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(EngineError::InvalidInput(format!(
            "identifier must start with a letter or underscore: {value}"
        )));
    }
    if !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(EngineError::InvalidInput(format!(
            "identifier contains unsupported characters: {value}"
        )));
    }
    if value.len() > 128 {
        return Err(EngineError::InvalidInput("identifier is too long".into()));
    }
    Ok(())
}

/// Renders `read_csv(...)` with every option explicit. Keeping the same
/// expression for DESCRIBE, preview and CREATE TABLE guarantees that the
/// detected types and the imported data agree.
pub fn read_csv_expr(spec: &CsvSpec, sample_size: i64) -> String {
    let delimiter = if spec.delimiter == '\0' {
        ','
    } else {
        spec.delimiter
    };
    let quote = if spec.quote == '\0' { '"' } else { spec.quote };
    let escape = if spec.escape == '\0' {
        quote
    } else {
        spec.escape
    };

    let mut args = vec![
        quote_literal(&spec.path),
        format!("delim={}", quote_literal(&delimiter.to_string())),
        format!("header={}", spec.has_header),
        format!("quote={}", quote_literal(&quote.to_string())),
        format!("escape={}", quote_literal(&escape.to_string())),
        format!("skip={}", spec.skip_rows),
        format!("sample_size={sample_size}"),
    ];

    if !spec.columns.is_empty() {
        let columns = spec
            .columns
            .iter()
            .map(|column| {
                format!(
                    "{}: {}",
                    quote_literal(&column.name),
                    quote_literal(&column.duck_type)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        args.push(format!("columns={{{columns}}}"));
    }

    format!("read_csv({})", args.join(", "))
}

pub fn describe_sql(spec: &CsvSpec) -> String {
    describe_sql_with_sample(spec, -1)
}

pub fn describe_sql_with_sample(spec: &CsvSpec, sample_size: i64) -> String {
    format!(
        "DESCRIBE SELECT * FROM {}",
        read_csv_expr(spec, sample_size)
    )
}

pub fn select_as_text(columns: &[ColumnSpec]) -> String {
    columns
        .iter()
        .map(|column| {
            format!(
                "CAST({} AS VARCHAR) AS {}",
                quote_ident(&column.name),
                quote_ident(&column.name)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn preview_sql(spec: &CsvSpec, limit: u32) -> EngineResult<String> {
    preview_sql_with_sample(spec, limit, -1)
}

pub fn preview_sql_with_sample(
    spec: &CsvSpec,
    limit: u32,
    sample_size: i64,
) -> EngineResult<String> {
    if spec.columns.is_empty() {
        return Err(EngineError::InvalidInput(
            "no columns detected in CSV".into(),
        ));
    }
    Ok(format!(
        "SELECT {} FROM {} LIMIT {}",
        select_as_text(&spec.columns),
        read_csv_expr(spec, sample_size),
        limit
    ))
}

pub fn create_table_sql(table: &str, spec: &CsvSpec) -> EngineResult<String> {
    validate_identifier(table)?;
    if spec.columns.is_empty() {
        return Err(EngineError::InvalidInput(
            "no columns detected in CSV".into(),
        ));
    }
    Ok(format!(
        "CREATE TABLE {} AS SELECT * FROM {}",
        quote_ident(table),
        read_csv_expr(spec, -1)
    ))
}

pub fn page_sql(
    table: &str,
    columns: &[ColumnSpec],
    offset: u64,
    limit: u32,
) -> EngineResult<String> {
    page_query_sql(table, columns, &crate::GridQuery::default(), offset, limit).map(|(sql, _)| sql)
}

pub fn count_sql(table: &str) -> EngineResult<String> {
    Ok(format!("SELECT COUNT(*) FROM {}", quote_ident(table)))
}

/// Wraps a user SELECT in a `COPY` statement. The query is executed by DuckDB
/// directly to the target path, so the UI never materializes the result.
pub fn copy_to_csv_sql(query: &str, path: &str) -> EngineResult<String> {
    let trimmed = query.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(EngineError::InvalidInput("empty query".into()));
    }
    let first = trimmed
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if first != "select" && first != "with" {
        return Err(EngineError::InvalidInput(
            "only SELECT/WITH queries can be exported".into(),
        ));
    }
    Ok(format!(
        "COPY ({trimmed}) TO {} (FORMAT CSV, HEADER true)",
        quote_literal(path)
    ))
}

pub fn numeric_type(duck_type: &str) -> bool {
    let ty = duck_type.trim().to_ascii_uppercase();
    ty.starts_with("TINYINT")
        || ty.starts_with("SMALLINT")
        || ty.starts_with("INTEGER")
        || ty.starts_with("BIGINT")
        || ty.starts_with("HUGEINT")
        || ty.starts_with("UTINYINT")
        || ty.starts_with("USMALLINT")
        || ty.starts_with("UINTEGER")
        || ty.starts_with("UBIGINT")
        || ty.starts_with("FLOAT")
        || ty.starts_with("DOUBLE")
        || ty.starts_with("DECIMAL")
        || ty.starts_with("NUMERIC")
}

fn column_type<'a>(columns: &'a [ColumnSpec], name: &str) -> EngineResult<&'a str> {
    columns
        .iter()
        .find(|column| column.name == name)
        .map(|column| column.duck_type.as_str())
        .ok_or_else(|| EngineError::InvalidInput(format!("unknown column: {name}")))
}

fn where_clause(
    query: &crate::GridQuery,
    columns: &[ColumnSpec],
) -> EngineResult<(Option<String>, Vec<String>)> {
    where_clause_mode(query, columns, false)
}

fn escape_like(value: &str) -> String {
    let mut pattern = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '%' | '_' | '$') {
            pattern.push('$');
        }
        pattern.push(ch);
    }
    pattern
}

fn contains_columns(
    columns: &[ColumnSpec],
    mut bind: impl FnMut(String) -> String,
    value: &str,
) -> String {
    let pattern = format!("%{}%", escape_like(value));
    let parts = columns
        .iter()
        .map(|column| {
            format!(
                "CAST({} AS VARCHAR) ILIKE {} ESCAPE '$'",
                quote_ident(&column.name),
                bind(pattern.clone())
            )
        })
        .collect::<Vec<_>>();
    if parts.is_empty() {
        "FALSE".into()
    } else {
        format!("({})", parts.join(" OR "))
    }
}

fn where_clause_mode(
    query: &crate::GridQuery,
    columns: &[ColumnSpec],
    literal: bool,
) -> EngineResult<(Option<String>, Vec<String>)> {
    let mut parts = Vec::new();
    let mut params = Vec::new();
    let bind = |params: &mut Vec<String>, value: String| {
        if literal {
            quote_literal(&value)
        } else {
            params.push(value);
            "?".to_string()
        }
    };

    if !query.search.trim().is_empty() {
        parts.push(contains_columns(
            columns,
            |value| bind(&mut params, value),
            query.search.trim(),
        ));
    }

    for filter in &query.filters {
        let column = filter.column.as_str();
        if column.is_empty() && filter.op == crate::FilterOp::Contains {
            parts.push(contains_columns(
                columns,
                |value| bind(&mut params, value),
                &filter.value,
            ));
            continue;
        }
        let kind = column_type(columns, column)?;
        let ident = quote_ident(column);
        match filter.op {
            crate::FilterOp::IsNull => parts.push(format!("{ident} IS NULL")),
            crate::FilterOp::IsNotNull => parts.push(format!("{ident} IS NOT NULL")),
            crate::FilterOp::Contains => {
                let pattern = bind(&mut params, format!("%{}%", escape_like(&filter.value)));
                parts.push(format!(
                    "CAST({ident} AS VARCHAR) ILIKE {pattern} ESCAPE '$'"
                ));
            }
            crate::FilterOp::StartsWith => {
                let pattern = bind(&mut params, format!("{}%", filter.value));
                parts.push(format!("CAST({ident} AS VARCHAR) ILIKE {pattern}"));
            }
            crate::FilterOp::EndsWith => {
                let pattern = bind(&mut params, format!("%{}", filter.value));
                parts.push(format!("CAST({ident} AS VARCHAR) ILIKE {pattern}"));
            }
            crate::FilterOp::Eq
            | crate::FilterOp::NotEq
            | crate::FilterOp::Gt
            | crate::FilterOp::Gte
            | crate::FilterOp::Lt
            | crate::FilterOp::Lte => {
                let operator = match filter.op {
                    crate::FilterOp::Eq => "=",
                    crate::FilterOp::NotEq => "!=",
                    crate::FilterOp::Gt => ">",
                    crate::FilterOp::Gte => ">=",
                    crate::FilterOp::Lt => "<",
                    crate::FilterOp::Lte => "<=",
                    _ => unreachable!(),
                };
                let value = bind(&mut params, filter.value.clone());
                parts.push(format!("{ident} {operator} CAST({value} AS {kind})"));
            }
        }
    }

    if parts.is_empty() {
        Ok((None, params))
    } else {
        Ok((Some(parts.join(" AND ")), params))
    }
}

pub(crate) fn has_explicit_rowid(columns: &[ColumnSpec]) -> bool {
    columns
        .iter()
        .any(|column| column.name.eq_ignore_ascii_case("rowid"))
}

fn numbered_source(table: &str, columns: &[ColumnSpec]) -> (String, String) {
    let table = quote_ident(table);
    if !has_explicit_rowid(columns) {
        return (table, "rowid".into());
    }
    let name = (0..)
        .map(|i| format!("_csvx_row_number_{i}"))
        .find(|name| {
            !columns
                .iter()
                .any(|column| column.name.eq_ignore_ascii_case(name))
        })
        .expect("available row-number alias");
    let row = quote_ident(&name);
    (
        format!("(SELECT *, ROW_NUMBER() OVER () - 1 AS {row} FROM {table})"),
        row,
    )
}

fn order_clause(
    query: &crate::GridQuery,
    columns: &[ColumnSpec],
    row: &str,
) -> EngineResult<String> {
    match &query.sort {
        Some(sort) if sort.is_row_number() => Ok(format!(
            "ORDER BY {row} {}",
            if sort.descending { "DESC" } else { "ASC" }
        )),
        Some(sort) => {
            column_type(columns, &sort.column)?;
            Ok(format!(
                "ORDER BY csvx_data.{} {} NULLS LAST, {row} ASC",
                quote_ident(&sort.column),
                if sort.descending { "DESC" } else { "ASC" }
            ))
        }
        None => Ok(format!("ORDER BY {row} ASC")),
    }
}

pub(crate) fn bounded_page_sql(
    table: &str,
    columns: &[ColumnSpec],
    from: u64,
    to: u64,
    descending: bool,
) -> String {
    format!(
        "SELECT {}, rowid + 1 FROM {} WHERE rowid >= {from} AND rowid < {to} ORDER BY rowid {}",
        select_as_text(columns),
        quote_ident(table),
        if descending { "DESC" } else { "ASC" }
    )
}

pub fn page_query_sql(
    table: &str,
    columns: &[ColumnSpec],
    query: &crate::GridQuery,
    offset: u64,
    limit: u32,
) -> EngineResult<(String, Vec<String>)> {
    if columns.is_empty() {
        return Err(EngineError::InvalidInput("table has no columns".into()));
    }
    let (r#where, params) = where_clause(query, columns)?;
    let where_sql = r#where
        .map(|value| format!(" WHERE {value}"))
        .unwrap_or_default();
    let (source, row) = numbered_source(table, columns);
    let sql = format!(
        "SELECT {}, {row} + 1 FROM {source} AS csvx_data{where_sql} {} LIMIT {} OFFSET {}",
        select_as_text(columns),
        order_clause(query, columns, &row)?,
        limit,
        offset
    );
    Ok((sql, params))
}

pub fn count_query_sql(
    table: &str,
    columns: &[ColumnSpec],
    query: &crate::GridQuery,
) -> EngineResult<(String, Vec<String>)> {
    let (r#where, params) = where_clause(query, columns)?;
    let where_sql = r#where
        .map(|value| format!(" WHERE {value}"))
        .unwrap_or_default();
    Ok((
        format!("SELECT COUNT(*) FROM {}{where_sql}", quote_ident(table)),
        params,
    ))
}

pub fn stats_query_sql(
    table: &str,
    columns: &[ColumnSpec],
    query: &crate::GridQuery,
) -> EngineResult<(String, Vec<String>, Vec<String>)> {
    let numeric = columns
        .iter()
        .filter(|column| numeric_type(&column.duck_type))
        .take(8)
        .collect::<Vec<_>>();

    let mut select = vec!["COUNT(*)".to_string()];
    for (index, column) in numeric.iter().enumerate() {
        select.push(format!(
            "CAST(SUM({}) AS VARCHAR) AS {}",
            quote_ident(&column.name),
            quote_ident(&format!("sum_{index}"))
        ));
    }

    let (r#where, params) = where_clause(query, columns)?;
    let where_sql = r#where
        .map(|value| format!(" WHERE {value}"))
        .unwrap_or_default();
    let sql = format!(
        "SELECT {} FROM {}{where_sql}",
        select.join(", "),
        quote_ident(table)
    );
    Ok((
        sql,
        params,
        numeric
            .into_iter()
            .map(|column| column.name.clone())
            .collect(),
    ))
}

/// SQL for the current filtered and sorted dataset view.
///
/// Unlike the page query, filter values are inlined as literals, so the agent
/// can use the returned SELECT as a subquery. Data columns keep their DuckDB
/// types; the grid's text cast is intentionally not applied.
pub fn view_sql(
    table: &str,
    columns: &[ColumnSpec],
    query: &crate::GridQuery,
) -> EngineResult<String> {
    if columns.is_empty() {
        return Err(EngineError::InvalidInput("table has no columns".into()));
    }
    let (where_clause, _) = where_clause_mode(query, columns, true)?;
    let where_sql = where_clause
        .map(|value| format!(" WHERE {value}"))
        .unwrap_or_default();
    let select = columns
        .iter()
        .map(|column| quote_ident(&column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let (source, row) = numbered_source(table, columns);
    Ok(format!(
        "SELECT {select} FROM {source} AS csvx_data{where_sql} {}",
        order_clause(query, columns, &row)?
    ))
}

/// Build a `COPY` statement for the current table view. Unlike the page query,
/// this cannot bind parameters, so filter values are inlined as literals.
pub fn export_table_sql(
    table: &str,
    columns: &[ColumnSpec],
    query: &crate::GridQuery,
    path: &str,
) -> EngineResult<String> {
    if columns.is_empty() {
        return Err(EngineError::InvalidInput("table has no columns".into()));
    }
    let (r#where, _) = where_clause_mode(query, columns, true)?;
    let where_sql = r#where
        .map(|value| format!(" WHERE {value}"))
        .unwrap_or_default();
    let select = columns
        .iter()
        .map(|column| quote_ident(&column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let (source, row) = numbered_source(table, columns);
    Ok(format!(
        "COPY (SELECT {select} FROM {source} AS csvx_data{where_sql} {}) TO {} (FORMAT CSV, HEADER true)",
        order_clause(query, columns, &row)?,
        quote_literal(path)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> CsvSpec {
        CsvSpec {
            path: "/tmp/a'b.csv".into(),
            delimiter: ',',
            quote: '"',
            escape: '"',
            has_header: true,
            skip_rows: 0,
            columns: vec![ColumnSpec {
                name: "a'b".into(),
                duck_type: "BIGINT".into(),
            }],
        }
    }

    #[test]
    fn identifiers_are_quoted() {
        assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
        assert!(validate_identifier("ds_ok_1").is_ok());
        assert!(validate_identifier("bad name").is_err());
        assert!(validate_identifier("1bad").is_err());
    }

    #[test]
    fn literals_are_escaped() {
        assert_eq!(quote_literal("a'b"), "'a''b'");
    }

    #[test]
    fn read_csv_escapes_path_and_column() {
        let sql = read_csv_expr(&spec(), -1);
        assert!(sql.contains("'/tmp/a''b.csv'"));
        assert!(sql.contains("'a''b': 'BIGINT'"));
    }

    #[test]
    fn view_sql_inlines_filters_and_keeps_types() {
        let columns = vec![
            ColumnSpec {
                name: "name".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "amount".into(),
                duck_type: "BIGINT".into(),
            },
        ];
        let query = crate::GridQuery {
            filters: vec![
                crate::Filter {
                    column: "name".into(),
                    op: crate::FilterOp::Contains,
                    value: "o'k".into(),
                },
                crate::Filter {
                    column: "amount".into(),
                    op: crate::FilterOp::Gt,
                    value: "10".into(),
                },
            ],
            sort: Some(crate::SortKey {
                column: "amount".into(),
                descending: true,
            }),
            ..Default::default()
        };
        let sql = view_sql("ds_sales", &columns, &query).expect("view sql");
        assert!(sql.starts_with("SELECT \"name\", \"amount\" FROM \"ds_sales\""));
        assert!(sql.contains("ILIKE '%o''k%'"));
        assert!(sql.contains("CAST('10' AS BIGINT)"));
        assert!(sql.contains("ORDER BY csvx_data.\"amount\" DESC"));
    }

    #[test]
    fn only_select_can_be_exported() {
        assert!(copy_to_csv_sql("SELECT 1;", "/tmp/x.csv").is_ok());
        assert!(copy_to_csv_sql("CREATE TABLE x AS SELECT 1", "/tmp/x.csv").is_err());
    }
}
