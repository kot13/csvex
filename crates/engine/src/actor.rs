use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::time::Instant;

use duckdb::arrow::array::Array;
use duckdb::arrow::datatypes::DataType;
use duckdb::arrow::util::display::array_value_to_string;
use duckdb::{Connection, ProgressHandle, appender_params_from_iter, params, params_from_iter};

use crate::Request;
use crate::error::{EngineError, EngineResult};
use crate::schema::{
    Catalog, CatalogTable, ColumnNote, ColumnSpec, ColumnSum, CsvSpec, GridQuery, Inspection, Page,
    ProgressEvent, QueryResult, SavedTable, Stats, TableInfo, TableNotes, check_import_format,
};
use crate::sql::{
    bounded_page_sql, copy_to_csv_sql, count_query_sql, count_sql, create_table_sql,
    describe_sql_with_sample, export_table_sql, has_explicit_rowid, page_query_sql,
    preview_sql_with_sample, quote_ident, quote_literal, stats_query_sql,
};

pub(crate) struct Actor {
    conn: Connection,
    events: async_channel::Sender<ProgressEvent>,
    row_spans: HashMap<String, Option<Range<u64>>>,
}

const IMPORT_CATALOG: &str = "__csvx_imports";

/// A comment value for DuckDB, or SQL NULL when the note is being cleared.
fn comment_value(description: &str) -> String {
    let trimmed = description.trim();
    if trimmed.is_empty() {
        "NULL".into()
    } else {
        quote_literal(trimmed)
    }
}

impl Actor {
    pub(crate) fn new(conn: Connection, events: async_channel::Sender<ProgressEvent>) -> Self {
        // These are best-effort: an unsupported pragma should not prevent the app
        // from opening an existing database.
        let _ = conn.execute_batch(
            "SET threads = 8;
             SET preserve_insertion_order = true;",
        );
        let _ = conn.set_query_progress_tracking(true);
        Self {
            conn,
            events,
            row_spans: HashMap::new(),
        }
    }

    pub(crate) fn handle(&mut self, request: Request) {
        match request {
            Request::Inspect { path, reply } => {
                let _ = reply.send_blocking(self.inspect(&path));
            }
            Request::Import { spec, table, reply } => {
                let _ = reply.send_blocking(self.import(&spec, &table));
            }
            Request::ReplaceImport { spec, table, reply } => {
                let _ = reply.send_blocking(self.replace_import(&spec, &table));
            }
            Request::Page {
                table,
                columns,
                offset,
                limit,
                reply,
            } => {
                let _ = reply.send_blocking(self.page_query(
                    &table,
                    &columns,
                    &GridQuery::default(),
                    offset,
                    limit,
                ));
            }
            Request::Count { table, reply } => {
                let _ = reply.send_blocking(self.count(&table));
            }
            Request::SavedTables { reply } => {
                let _ = reply.send_blocking(self.saved_tables());
            }
            Request::Catalog { reply } => {
                let _ = reply.send_blocking(self.catalog());
            }
            Request::SavedTableInfo { table, reply } => {
                let _ = reply.send_blocking(self.saved_table_info(&table));
            }
            Request::SavedTableNotes { table, reply } => {
                let _ = reply.send_blocking(self.saved_table_notes(&table));
            }
            Request::SetTableDescription {
                table,
                description,
                reply,
            } => {
                let _ = reply.send_blocking(self.set_table_description(&table, &description));
            }
            Request::SetColumnDescription {
                table,
                column,
                description,
                reply,
            } => {
                let _ =
                    reply.send_blocking(self.set_column_description(&table, &column, &description));
            }
            Request::DeleteSavedTable { table, reply } => {
                let _ = reply.send_blocking(self.delete_saved_table(&table));
            }
            Request::RenameSavedTable {
                table,
                title,
                reply,
            } => {
                let _ = reply.send_blocking(self.rename_saved_table(&table, &title));
            }
            Request::PageQuery {
                table,
                columns,
                query,
                offset,
                limit,
                reply,
            } => {
                let _ =
                    reply.send_blocking(self.page_query(&table, &columns, &query, offset, limit));
            }
            Request::CountQuery {
                table,
                columns,
                query,
                reply,
            } => {
                let _ = reply.send_blocking(self.count_query(&table, &columns, &query));
            }
            Request::Stats {
                table,
                columns,
                query,
                reply,
            } => {
                let _ = reply.send_blocking(self.stats(&table, &columns, &query));
            }
            Request::RunSql {
                sql,
                limit,
                started,
                reply,
            } => {
                self.row_spans.clear();
                if let Some(started) = started {
                    let _ = started.send_blocking(());
                }
                let _ = reply.send_blocking(self.run_sql(&sql, limit));
            }
            Request::MaterializeSql {
                sql,
                max_rows,
                started,
                reply,
            } => {
                self.row_spans.clear();
                if let Some(started) = started {
                    let _ = started.send_blocking(());
                }
                match self.materialize_sql(&sql, max_rows) {
                    Ok(info) => {
                        let name = info.name.clone();
                        if reply.send_blocking(Ok(info)).is_err() {
                            self.release_result(&name);
                        }
                    }
                    Err(error) => {
                        let _ = reply.send_blocking(Err(error));
                    }
                }
            }
            Request::StoreResult { result, reply } => match self.store_result(&result) {
                Ok(info) => {
                    let name = info.name.clone();
                    if reply.send_blocking(Ok(info)).is_err() {
                        self.release_result(&name);
                    }
                }
                Err(error) => {
                    let _ = reply.send_blocking(Err(error));
                }
            },
            Request::ReleaseResult { table } => self.release_result(&table),
            Request::ExportCsv { sql, path, reply } => {
                let _ = reply.send_blocking(self.export_csv(&sql, &path));
            }
            Request::ExportTableCsv {
                table,
                columns,
                query,
                path,
                reply,
            } => {
                let _ = reply.send_blocking(self.export_table_csv(&table, &columns, &query, &path));
            }
            Request::ExportRelationCsv { table, path, reply } => {
                let _ = reply.send_blocking(self.export_relation_csv(&table, &path));
            }
            Request::Shutdown => {}
        }
    }

    fn inspect(&mut self, path: &Path) -> EngineResult<Inspection> {
        let path_str = path.to_string_lossy().into_owned();
        let file_size = std::fs::metadata(path)?.len();

        let (delimiter, quote, escape, has_header, skip_rows) = match self.sniff(&path_str) {
            Ok(values) => values,
            Err(error) => {
                tracing::warn!("sniff_csv failed for {path_str}: {error}; using defaults");
                (',', '"', '"', true, 0)
            }
        };

        let mut spec = CsvSpec {
            path: path_str,
            delimiter,
            quote,
            escape,
            has_header,
            skip_rows,
            columns: Vec::new(),
        };
        let sample_size = if file_size > 200 * 1024 * 1024 {
            500_000
        } else if file_size > 50 * 1024 * 1024 {
            1_000_000
        } else {
            -1
        };

        let describe = describe_sql_with_sample(&spec, sample_size);
        let mut stmt = self.conn.prepare(&describe)?;
        let mut rows = stmt.query([])?;
        let mut columns = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let duck_type: String = row.get(1)?;
            columns.push(ColumnSpec { name, duck_type });
        }
        if columns.is_empty() {
            return Err(EngineError::InvalidInput(
                "DuckDB did not detect any columns in this file".into(),
            ));
        }
        spec.columns = columns;

        let preview_sql = preview_sql_with_sample(&spec, 100, sample_size)?;
        let mut stmt = self.conn.prepare(&preview_sql)?;
        let mut rows = stmt.query([])?;
        let mut preview = Vec::new();
        while let Some(row) = rows.next()? {
            let mut cells = Vec::with_capacity(spec.columns.len());
            for index in 0..spec.columns.len() {
                cells.push(row.get::<_, Option<String>>(index)?);
            }
            preview.push(cells);
        }

        Ok(Inspection {
            spec,
            preview,
            file_size,
            sampled: sample_size != -1,
        })
    }

    fn sniff(&self, path: &str) -> EngineResult<(char, char, char, bool, u32)> {
        let mut stmt = self.conn.prepare("SELECT * FROM sniff_csv(?)")?;
        let mut rows = stmt.query(params![path])?;
        let Some(row) = rows.next()? else {
            return Err(EngineError::InvalidInput(
                "sniff_csv returned no rows".into(),
            ));
        };

        let delimiter: String = row.get("delimiter")?;
        let quote: String = row.get("quote")?;
        let escape: String = row.get("escape")?;
        let has_header: bool = row.get("HasHeader")?;
        let skip_rows: i64 = row.get("SkipRows")?;

        Ok((
            delimiter.chars().next().unwrap_or(','),
            quote.chars().next().unwrap_or('"'),
            escape.chars().next().unwrap_or('"'),
            has_header,
            skip_rows.max(0) as u32,
        ))
    }

    fn import(&mut self, spec: &CsvSpec, table: &str) -> EngineResult<TableInfo> {
        if spec.columns.is_empty() {
            return Err(EngineError::InvalidInput(
                "cannot import a CSV without columns".into(),
            ));
        }
        let create = create_table_sql(table, spec)?;
        self.ensure_import_catalog()?;
        let progress = self.conn.progress_handle();
        let events = self.events.clone();
        let transaction = self.conn.transaction()?;
        run_with_import_progress(progress, events, || {
            transaction.execute_batch(&create).map_err(map_query_error)
        })?;

        let title = Path::new(&spec.path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        transaction.execute(
            "INSERT OR REPLACE INTO main.__csvx_imports VALUES (?, ?)",
            params![table, title.as_ref()],
        )?;
        let rows = transaction.query_row(&count_sql(table)?, [], |row| row.get::<_, u64>(0))?;
        transaction.commit()?;
        if !has_explicit_rowid(&spec.columns) {
            self.row_spans.insert(table.into(), Some(0..rows));
        }
        let _ = self.events.send_blocking(ProgressEvent {
            phase: "import".into(),
            pct: Some(100.0),
            rows,
            total: rows,
        });
        Ok(TableInfo {
            name: table.to_string(),
            columns: spec.columns.clone(),
            rows,
        })
    }

    fn replace_import(&mut self, spec: &CsvSpec, table: &str) -> EngineResult<TableInfo> {
        if spec.columns.is_empty() {
            return Err(EngineError::InvalidInput(
                "cannot import a CSV without columns".into(),
            ));
        }
        let qualified = self.saved_table_name(table)?;
        let existing = self.table_columns(&qualified)?;
        let check = check_import_format(&existing, &spec.columns);
        if !check.is_compatible() {
            return Err(EngineError::InvalidInput(format!(
                "CSV format does not match dataset {table}: {}",
                check.problem_summary()
            )));
        }
        let notes = self.saved_table_notes(table)?;
        let create = create_table_sql(table, spec)?;
        self.ensure_import_catalog()?;
        let progress = self.conn.progress_handle();
        let events = self.events.clone();
        let transaction = self.conn.transaction()?;
        run_with_import_progress(progress, events, || {
            transaction
                .execute_batch(&format!("DROP TABLE {qualified}"))
                .map_err(map_query_error)?;
            transaction
                .execute_batch(&create)
                .map_err(map_query_error)?;
            let table_value = comment_value(&notes.description);
            transaction
                .execute_batch(&format!("COMMENT ON TABLE {qualified} IS {table_value}"))
                .map_err(map_query_error)?;
            for column in &notes.columns {
                let value = comment_value(&column.description);
                transaction
                    .execute_batch(&format!(
                        "COMMENT ON COLUMN {qualified}.{} IS {value}",
                        quote_ident(&column.name)
                    ))
                    .map_err(map_query_error)?;
            }
            Ok(())
        })?;
        let rows = transaction.query_row(&count_sql(table)?, [], |row| row.get::<_, u64>(0))?;
        transaction.commit()?;
        if !has_explicit_rowid(&spec.columns) {
            self.row_spans.insert(table.into(), Some(0..rows));
        } else {
            self.row_spans.remove(table);
        }
        let _ = self.events.send_blocking(ProgressEvent {
            phase: "import".into(),
            pct: Some(100.0),
            rows,
            total: rows,
        });
        Ok(TableInfo {
            name: table.to_string(),
            columns: spec.columns.clone(),
            rows,
        })
    }

    fn count(&mut self, table: &str) -> EngineResult<u64> {
        let sql = count_sql(table)?;
        let count: i64 = self.conn.query_row(&sql, [], |row| row.get(0))?;
        Ok(count.max(0) as u64)
    }

    fn ensure_import_catalog(&self) -> EngineResult<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS main.__csvx_imports (table_name VARCHAR PRIMARY KEY, title VARCHAR NOT NULL)",
        )?;
        Ok(())
    }

    fn saved_tables(&self) -> EngineResult<Vec<SavedTable>> {
        self.ensure_import_catalog()?;
        let mut statement = self.conn.prepare(
            "SELECT tables.table_name, imports.title, tables.comment
             FROM duckdb_tables() AS tables
             LEFT JOIN main.__csvx_imports AS imports ON imports.table_name = tables.table_name
             WHERE tables.database_name = current_database() AND tables.schema_name = 'main'
               AND NOT tables.temporary AND NOT tables.internal AND lower(tables.table_name) <> ?
             ORDER BY lower(coalesce(imports.title, tables.table_name)), tables.table_name",
        )?;
        let rows = statement.query_map([IMPORT_CATALOG], |row| {
            let name: String = row.get(0)?;
            let title: Option<String> = row.get(1)?;
            let title = title.unwrap_or_else(|| {
                name.strip_prefix("ds_")
                    .and_then(|name| name.rsplit_once('_'))
                    .filter(|(_, stamp)| stamp.bytes().all(|byte| byte.is_ascii_digit()))
                    .map_or_else(|| name.clone(), |(stem, _)| stem.to_string())
            });
            let description: Option<String> = row.get(2)?;
            Ok(SavedTable {
                name,
                title,
                description: description.unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One round trip for the SQL editor's completion catalog.
    ///
    /// `duckdb_columns()` covers tables, temp tables and views. Temp tables
    /// live in the `temp` database while persistent ones use the current
    /// database; both are queryable without qualification from this session.
    fn catalog(&self) -> EngineResult<Catalog> {
        self.ensure_import_catalog()?;
        let mut statement = self.conn.prepare(
            "SELECT c.table_name, c.database_name,
                    coalesce(i.title, c.table_name) AS title,
                    c.column_name, c.data_type
             FROM duckdb_columns() AS c
             LEFT JOIN main.__csvx_imports AS i ON i.table_name = c.table_name
             WHERE (c.database_name = current_database() OR c.database_name = 'temp')
               AND c.schema_name = 'main'
               AND NOT c.internal
               AND lower(c.table_name) <> ?
             ORDER BY lower(c.table_name), c.column_index",
        )?;
        let rows = statement.query_map([IMPORT_CATALOG], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;

        let mut tables: Vec<CatalogTable> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut total_columns = 0usize;
        let mut truncated = false;
        for row in rows {
            let (name, database, title, column_name, data_type) = row?;
            let temporary = database == "temp";
            if let Some(&ix) = index.get(&name) {
                // A temp table shadows a persistent table with the same name.
                if tables[ix].temporary && !temporary {
                    continue;
                }
                if temporary && !tables[ix].temporary {
                    total_columns = total_columns.saturating_sub(tables[ix].columns.len());
                    tables[ix] = CatalogTable {
                        name: name.clone(),
                        title: title.clone(),
                        temporary,
                        columns: Vec::new(),
                    };
                }
            } else {
                if tables.len() >= 500 {
                    truncated = true;
                    continue;
                }
                index.insert(name.clone(), tables.len());
                tables.push(CatalogTable {
                    name: name.clone(),
                    title,
                    temporary,
                    columns: Vec::new(),
                });
            }
            if total_columns >= 20_000 {
                truncated = true;
                continue;
            }
            total_columns += 1;
            if let Some(&ix) = index.get(&name) {
                tables[ix].columns.push(ColumnSpec {
                    name: column_name,
                    duck_type: data_type,
                });
            }
        }
        if truncated {
            tracing::warn!("SQL completion catalog truncated at 500 tables / 20 000 columns");
        }
        Ok(Catalog { tables })
    }

    fn saved_table_name(&self, table: &str) -> EngineResult<String> {
        let database = self.conn.query_row(
            "SELECT database_name FROM duckdb_tables()
             WHERE database_name = current_database() AND schema_name = 'main'
               AND NOT temporary AND NOT internal AND table_name = ? AND lower(table_name) <> ?",
            params![table, IMPORT_CATALOG],
            |row| row.get::<_, String>(0),
        )?;
        Ok(format!(
            "{}.main.{}",
            quote_ident(&database),
            quote_ident(table)
        ))
    }

    fn saved_table_info(&self, table: &str) -> EngineResult<TableInfo> {
        let qualified = self.saved_table_name(table)?;
        let columns = self.table_columns(&qualified)?;
        let rows =
            self.conn
                .query_row(&format!("SELECT COUNT(*) FROM {qualified}"), [], |row| {
                    row.get(0)
                })?;
        Ok(TableInfo {
            name: table.into(),
            columns,
            rows,
        })
    }

    fn table_columns(&self, qualified: &str) -> EngineResult<Vec<ColumnSpec>> {
        let mut statement = self
            .conn
            .prepare(&format!("DESCRIBE SELECT * FROM {qualified}"))?;
        let columns = statement
            .query_map([], |row| {
                Ok(ColumnSpec {
                    name: row.get(0)?,
                    duck_type: row.get(1)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(columns)
    }

    fn saved_table_notes(&self, table: &str) -> EngineResult<TableNotes> {
        self.saved_table_name(table)?;
        let description: Option<String> = self.conn.query_row(
            "SELECT comment FROM duckdb_tables()
             WHERE database_name = current_database() AND schema_name = 'main'
               AND NOT temporary AND NOT internal AND table_name = ?",
            [table],
            |row| row.get(0),
        )?;
        let mut statement = self.conn.prepare(
            "SELECT column_name, comment FROM duckdb_columns()
             WHERE database_name = current_database() AND schema_name = 'main'
               AND NOT internal AND table_name = ?
             ORDER BY column_index",
        )?;
        let columns = statement
            .query_map([table], |row| {
                let name: String = row.get(0)?;
                let comment: Option<String> = row.get(1)?;
                Ok(ColumnNote {
                    name,
                    description: comment.unwrap_or_default(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(TableNotes {
            description: description.unwrap_or_default(),
            columns,
        })
    }

    fn set_table_description(&self, table: &str, description: &str) -> EngineResult<()> {
        let qualified = self.saved_table_name(table)?;
        let value = comment_value(description);
        self.conn
            .execute_batch(&format!("COMMENT ON TABLE {qualified} IS {value}"))?;
        Ok(())
    }

    fn set_column_description(
        &self,
        table: &str,
        column: &str,
        description: &str,
    ) -> EngineResult<()> {
        let qualified = self.saved_table_name(table)?;
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM duckdb_columns()
             WHERE database_name = current_database() AND schema_name = 'main'
               AND NOT internal AND table_name = ? AND column_name = ?",
            params![table, column],
            |row| row.get(0),
        )?;
        if exists == 0 {
            return Err(EngineError::InvalidInput(format!(
                "unknown column for description: {column}"
            )));
        }
        let value = comment_value(description);
        self.conn.execute_batch(&format!(
            "COMMENT ON COLUMN {qualified}.{} IS {value}",
            quote_ident(column)
        ))?;
        Ok(())
    }

    fn rename_saved_table(&mut self, table: &str, title: &str) -> EngineResult<()> {
        self.saved_table_name(table)?;
        let title = title.trim();
        if title.is_empty() {
            return Err(EngineError::InvalidInput(
                "dataset title must not be empty".into(),
            ));
        }
        self.ensure_import_catalog()?;
        self.conn.execute(
            "INSERT OR REPLACE INTO main.__csvx_imports (table_name, title) VALUES (?, ?)",
            params![table, title],
        )?;
        Ok(())
    }

    fn delete_saved_table(&mut self, table: &str) -> EngineResult<()> {
        self.ensure_import_catalog()?;
        let qualified = self.saved_table_name(table)?;
        let transaction = self.conn.transaction()?;
        transaction.execute_batch(&format!("DROP TABLE {qualified}"))?;
        transaction.execute(
            "DELETE FROM main.__csvx_imports WHERE table_name = ?",
            [table],
        )?;
        transaction.commit()?;
        self.row_spans.remove(table);
        Ok(())
    }

    fn page_query(
        &mut self,
        table: &str,
        columns: &[ColumnSpec],
        query: &GridQuery,
        offset: u64,
        limit: u32,
    ) -> EngineResult<Page> {
        let span = if !columns.is_empty()
            && !has_explicit_rowid(columns)
            && query.filters.is_empty()
            && query.search.trim().is_empty()
            && query.sort.as_ref().is_none_or(|sort| sort.is_row_number())
        {
            self.dense_row_span(table)?
        } else {
            None
        };
        let (sql, params) = if let Some(span) = span {
            let descending = query.sort.as_ref().is_some_and(|sort| sort.descending);
            let (lo, hi) = if descending {
                let hi = span.end.saturating_sub(offset).max(span.start);
                (hi.saturating_sub(u64::from(limit)).max(span.start), hi)
            } else {
                let lo = span.start.saturating_add(offset).min(span.end);
                (lo, lo.saturating_add(u64::from(limit)).min(span.end))
            };
            (
                bounded_page_sql(table, columns, lo, hi, descending),
                Vec::new(),
            )
        } else {
            page_query_sql(table, columns, query, offset, limit)?
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(params))?;
        let mut out = Vec::new();
        let mut row_numbers = Vec::new();
        while let Some(row) = rows.next()? {
            let mut cells = Vec::with_capacity(columns.len());
            for index in 0..columns.len() {
                cells.push(row.get::<_, Option<String>>(index)?);
            }
            row_numbers.push(row.get(columns.len())?);
            out.push(cells);
        }
        Ok(Page {
            offset,
            rows: out,
            row_numbers,
        })
    }

    fn dense_row_span(&mut self, table: &str) -> EngineResult<Option<Range<u64>>> {
        if let Some(span) = self.row_spans.get(table) {
            return Ok(span.clone());
        }
        let name = quote_ident(table);
        let sql = format!("SELECT COUNT(*), MIN(rowid), MAX(rowid) FROM {name}");
        let (count, lo, hi): (u64, Option<u64>, Option<u64>) =
            self.conn
                .query_row(&sql, [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        let span = lo.zip(hi).and_then(|(lo, hi)| {
            let end = hi.checked_add(1)?;
            (end.checked_sub(lo)? == count).then_some(lo..end)
        });
        self.row_spans.insert(table.into(), span.clone());
        Ok(span)
    }

    fn count_query(
        &mut self,
        table: &str,
        columns: &[ColumnSpec],
        query: &GridQuery,
    ) -> EngineResult<u64> {
        let (sql, params) = count_query_sql(table, columns, query)?;
        let count: i64 = self
            .conn
            .query_row(&sql, params_from_iter(params), |row| row.get(0))?;
        Ok(count.max(0) as u64)
    }

    fn stats(
        &mut self,
        table: &str,
        columns: &[ColumnSpec],
        query: &GridQuery,
    ) -> EngineResult<Stats> {
        let (sql, params, numeric) = stats_query_sql(table, columns, query)?;
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(params))?;
        let Some(row) = rows.next()? else {
            return Ok(Stats::default());
        };
        let count: i64 = row.get(0)?;
        let mut sums = Vec::with_capacity(numeric.len());
        for (index, column) in numeric.into_iter().enumerate() {
            sums.push(ColumnSum {
                column,
                value: row.get::<_, Option<String>>(index + 1)?,
            });
        }
        Ok(Stats {
            rows: count.max(0) as u64,
            sums,
        })
    }

    fn run_sql(&mut self, sql: &str, limit: usize) -> EngineResult<QueryResult> {
        let started = Instant::now();
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidInput("empty query".into()));
        }

        // `prepare` can itself raise the interrupt error for DDL/DML such as
        // `CREATE TABLE ... AS SELECT`; map it like the execution paths so the
        // UI sees a cancellation instead of a DuckDB error.
        let mut stmt = self.conn.prepare(trimmed).map_err(map_query_error)?;
        if stmt.column_count() == 0 {
            drop(stmt);
            if let Err(error) = self.conn.execute_batch(trimmed) {
                return Err(map_query_error(error));
            }
            return Ok(QueryResult {
                message: Some("OK".into()),
                elapsed_ms: started.elapsed().as_millis(),
                ..QueryResult::default()
            });
        }

        let stream = stmt.stream_arrow([]).map_err(map_query_error)?;
        let schema = stream.get_schema();
        let columns = schema
            .fields()
            .iter()
            .map(|field| field.name().to_string())
            .collect::<Vec<_>>();

        let mut result = QueryResult {
            columns,
            column_types: schema
                .fields()
                .iter()
                .map(|field| snapshot_type(field.data_type()))
                .collect(),
            ..QueryResult::default()
        };

        'outer: for batch in stream {
            let batch = batch.map_err(map_query_error)?;
            for row_index in 0..batch.num_rows() {
                if result.rows.len() >= limit {
                    result.truncated = true;
                    break 'outer;
                }
                let mut cells = Vec::with_capacity(batch.num_columns());
                for column_index in 0..batch.num_columns() {
                    let array = batch.column(column_index);
                    if array.data_type() == &DataType::Null || array.is_null(row_index) {
                        cells.push(None);
                    } else {
                        cells.push(Some(
                            array_value_to_string(array.as_ref(), row_index)
                                .map_err(|error| EngineError::DuckDb(error.to_string()))?,
                        ));
                    }
                }
                result.rows.push(cells);
            }
        }

        result.elapsed_ms = started.elapsed().as_millis();
        Ok(result)
    }

    /// Materializes a SELECT/WITH query into a temporary table.
    ///
    /// The outer LIMIT bounds how many rows DuckDB writes before the row
    /// count is checked. The temporary table is released on any error.
    fn materialize_sql(&mut self, sql: &str, max_rows: u64) -> EngineResult<TableInfo> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            return Err(EngineError::InvalidInput("empty query".into()));
        }
        let table = format!("result_{}", uuid::Uuid::new_v4().simple());
        let create = format!(
            "CREATE TEMP TABLE {} AS SELECT * FROM ({}) AS csvx_materialized LIMIT {}",
            quote_ident(&table),
            trimmed,
            max_rows.saturating_add(1)
        );
        let result = (|| -> EngineResult<TableInfo> {
            self.conn.execute_batch(&create).map_err(map_query_error)?;
            let rows: u64 = self
                .conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {}", quote_ident(&table)),
                    [],
                    |row| row.get(0),
                )
                .map_err(map_query_error)?;
            if rows > max_rows {
                return Err(EngineError::ResultTooLarge { rows, max_rows });
            }
            let mut statement = self
                .conn
                .prepare(&format!("DESCRIBE SELECT * FROM {}", quote_ident(&table)))
                .map_err(map_query_error)?;
            let columns = statement
                .query_map([], |row| {
                    Ok(ColumnSpec {
                        name: row.get(0)?,
                        duck_type: row.get(1)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            if !has_explicit_rowid(&columns) {
                self.row_spans.insert(table.clone(), Some(0..rows));
            }
            Ok(TableInfo {
                name: table.clone(),
                columns,
                rows,
            })
        })();
        if result.is_err() {
            self.release_result(&table);
        }
        result
    }

    fn store_result(&mut self, result: &QueryResult) -> EngineResult<TableInfo> {
        let mut names = HashSet::new();
        let columns = result
            .columns
            .iter()
            .enumerate()
            .map(|(index, base)| {
                let base = if base.is_empty() { "column" } else { base };
                let name = std::iter::once(base.to_string())
                    .chain((2..).map(|suffix| format!("{base}_{suffix}")))
                    .find(|name| names.insert(name.to_ascii_lowercase()))
                    .expect("available result column name");
                let duck_type = result
                    .column_types
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| "VARCHAR".into());
                ColumnSpec { name, duck_type }
            })
            .collect::<Vec<_>>();
        if columns.is_empty() {
            return Err(EngineError::InvalidInput(
                "query returned no columns".into(),
            ));
        }
        let table = format!("result_{}", uuid::Uuid::new_v4().simple());
        let definitions = columns
            .iter()
            .map(|column| format!("{} {}", quote_ident(&column.name), column.duck_type))
            .collect::<Vec<_>>()
            .join(", ");
        self.conn.execute_batch(&format!(
            "CREATE TEMP TABLE {} ({definitions})",
            quote_ident(&table)
        ))?;
        let write = (|| {
            let mut appender = self
                .conn
                .appender_to_catalog_and_db(&table, "temp", "main")?;
            appender.append_rows(
                result
                    .rows
                    .iter()
                    .map(|row| appender_params_from_iter(row.iter())),
            )?;
            appender.flush()
        })();
        if let Err(error) = write {
            self.release_result(&table);
            return Err(error.into());
        }
        let rows = result.rows.len() as u64;
        if !has_explicit_rowid(&columns) {
            self.row_spans.insert(table.clone(), Some(0..rows));
        }
        Ok(TableInfo {
            name: table,
            columns,
            rows,
        })
    }

    fn release_result(&mut self, table: &str) {
        self.row_spans.remove(table);
        let _ = self.conn.execute_batch(&format!(
            "DROP TABLE IF EXISTS temp.main.{}",
            quote_ident(table)
        ));
    }

    fn export_csv(&mut self, sql: &str, path: &Path) -> EngineResult<u64> {
        let path = path.to_string_lossy();
        let copy = copy_to_csv_sql(sql, &path)?;
        self.conn.execute_batch(&copy)?;
        Ok(0)
    }

    fn export_table_csv(
        &mut self,
        table: &str,
        columns: &[ColumnSpec],
        query: &GridQuery,
        path: &Path,
    ) -> EngineResult<()> {
        let path = path.to_string_lossy();
        let copy = export_table_sql(table, columns, query, &path)?;
        self.conn.execute_batch(&copy)?;
        Ok(())
    }

    fn export_relation_csv(&mut self, table: &str, path: &Path) -> EngineResult<u64> {
        let rows: u64 = self.conn.query_row(
            &format!("SELECT COUNT(*) FROM {}", quote_ident(table)),
            [],
            |row| row.get(0),
        )?;
        let path = path.to_string_lossy();
        let copy = format!(
            "COPY (SELECT * FROM {}) TO {} (FORMAT CSV, HEADER true)",
            quote_ident(table),
            quote_literal(&path)
        );
        self.conn.execute_batch(&copy)?;
        Ok(rows)
    }
}

fn snapshot_type(data_type: &DataType) -> String {
    use DataType::*;

    match data_type {
        Int8 => "TINYINT".into(),
        Int16 => "SMALLINT".into(),
        Int32 => "INTEGER".into(),
        Int64 => "BIGINT".into(),
        UInt8 => "UTINYINT".into(),
        UInt16 => "USMALLINT".into(),
        UInt32 => "UINTEGER".into(),
        UInt64 => "UBIGINT".into(),
        Float16 | Float32 => "FLOAT".into(),
        Float64 => "DOUBLE".into(),
        Boolean => "BOOLEAN".into(),
        Utf8 | LargeUtf8 | Utf8View => "VARCHAR".into(),
        Date32 | Date64 => "DATE".into(),
        Time32(_) | Time64(_) => "TIME".into(),
        Timestamp(_, Some(_)) => "TIMESTAMPTZ".into(),
        Timestamp(_, None) => "TIMESTAMP".into(),
        Decimal32(precision, scale)
        | Decimal64(precision, scale)
        | Decimal128(precision, scale)
        | Decimal256(precision, scale) => decimal_type(*precision, *scale),
        _ => "VARCHAR".into(),
    }
}

fn run_with_import_progress<T>(
    progress: ProgressHandle,
    events: async_channel::Sender<ProgressEvent>,
    run: impl FnOnce() -> EngineResult<T>,
) -> EngineResult<T> {
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_monitor = stop.clone();
    let monitor = std::thread::Builder::new()
        .name("csvx-import-progress".into())
        .spawn(move || {
            while !stop_monitor.load(std::sync::atomic::Ordering::Relaxed) {
                let snapshot = progress.query_progress();
                if snapshot.is_available() {
                    let _ = events.send_blocking(ProgressEvent {
                        phase: "import".into(),
                        pct: snapshot.percentage(),
                        rows: snapshot.rows_processed(),
                        total: snapshot.total_rows_to_process(),
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        })
        .map_err(|error| EngineError::Io(error.to_string()))?;
    let result = run();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = monitor.join();
    result
}

fn decimal_type(precision: u8, scale: i8) -> String {
    let precision = precision.clamp(1, 38);
    let scale = scale.clamp(0, precision as i8);
    format!("DECIMAL({precision},{scale})")
}

pub(crate) fn open_database(path: &Path) -> EngineResult<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    Ok(conn)
}

pub(crate) fn open_memory() -> EngineResult<Connection> {
    Ok(Connection::open_in_memory()?)
}

pub(crate) fn spawn_actor(conn: Connection) -> super::EngineHandle {
    let (tx, rx) = async_channel::unbounded::<Request>();
    let (event_tx, event_rx) = async_channel::unbounded::<ProgressEvent>();
    let interrupt = conn.interrupt_handle();

    let thread = std::thread::Builder::new()
        .name("csvx-engine".into())
        .spawn(move || {
            let mut actor = Actor::new(conn, event_tx);
            while let Ok(request) = rx.recv_blocking() {
                if matches!(request, Request::Shutdown) {
                    break;
                }
                actor.handle(request);
            }
        })
        .expect("failed to spawn csvx engine thread");
    let shutdown = std::sync::Arc::new(super::EngineShutdown {
        tx: tx.clone(),
        interrupt: interrupt.clone(),
        thread: std::sync::Mutex::new(Some(thread)),
    });

    super::EngineHandle {
        tx,
        events: event_rx,
        interrupt,
        _shutdown: shutdown,
    }
}

fn map_query_error(error: duckdb::Error) -> EngineError {
    let message = error.to_string();
    if message.to_ascii_lowercase().contains("interrupt") {
        EngineError::Cancelled
    } else {
        EngineError::DuckDb(message)
    }
}
