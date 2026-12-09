use std::path::Path;
use std::time::Instant;

use duckdb::arrow::array::Array;
use duckdb::arrow::util::display::array_value_to_string;
use duckdb::{Connection, params, params_from_iter};

use crate::Request;
use crate::error::{EngineError, EngineResult};
use crate::schema::{
    ColumnSpec, ColumnSum, CsvSpec, GridQuery, Inspection, Page, QueryResult, Stats, TableInfo,
};
use crate::sql::{
    copy_to_csv_sql, count_query_sql, count_sql, create_table_sql, describe_sql, page_query_sql,
    page_sql, preview_sql, stats_query_sql,
};

pub(crate) struct Actor {
    conn: Connection,
}

impl Actor {
    pub(crate) fn new(conn: Connection) -> Self {
        // These are best-effort: an unsupported pragma should not prevent the app
        // from opening an existing database.
        let _ = conn.execute_batch(
            "SET threads = 8;
             SET preserve_insertion_order = false;",
        );
        Self { conn }
    }

    pub(crate) fn handle(&mut self, request: Request) {
        match request {
            Request::Inspect { path, reply } => {
                let _ = reply.send_blocking(self.inspect(&path));
            }
            Request::Import { spec, table, reply } => {
                let _ = reply.send_blocking(self.import(&spec, &table));
            }
            Request::Page {
                table,
                columns,
                offset,
                limit,
                reply,
            } => {
                let _ = reply.send_blocking(self.page(&table, &columns, offset, limit));
            }
            Request::Count { table, reply } => {
                let _ = reply.send_blocking(self.count(&table));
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
            Request::RunSql { sql, limit, reply } => {
                let _ = reply.send_blocking(self.run_sql(&sql, limit));
            }
            Request::ExportCsv { sql, path, reply } => {
                let _ = reply.send_blocking(self.export_csv(&sql, &path));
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

        let describe = describe_sql(&spec);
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

        let preview_sql = preview_sql(&spec, 100)?;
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
        self.conn.execute_batch(&create)?;
        let rows = self.count(table)?;
        Ok(TableInfo {
            name: table.to_string(),
            columns: spec.columns.clone(),
            rows,
        })
    }

    fn page(
        &mut self,
        table: &str,
        columns: &[ColumnSpec],
        offset: u64,
        limit: u32,
    ) -> EngineResult<Page> {
        let sql = page_sql(table, columns, offset, limit)?;
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mut cells = Vec::with_capacity(columns.len());
            for index in 0..columns.len() {
                cells.push(row.get::<_, Option<String>>(index)?);
            }
            out.push(cells);
        }
        Ok(Page { offset, rows: out })
    }

    fn count(&mut self, table: &str) -> EngineResult<u64> {
        let sql = count_sql(table)?;
        let count: i64 = self.conn.query_row(&sql, [], |row| row.get(0))?;
        Ok(count.max(0) as u64)
    }

    fn page_query(
        &mut self,
        table: &str,
        columns: &[ColumnSpec],
        query: &GridQuery,
        offset: u64,
        limit: u32,
    ) -> EngineResult<Page> {
        let (sql, params) = page_query_sql(table, columns, query, offset, limit)?;
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(params))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let mut cells = Vec::with_capacity(columns.len());
            for index in 0..columns.len() {
                cells.push(row.get::<_, Option<String>>(index)?);
            }
            out.push(cells);
        }
        Ok(Page { offset, rows: out })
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

        let mut stmt = self.conn.prepare(trimmed)?;
        if stmt.column_count() == 0 {
            drop(stmt);
            self.conn.execute_batch(trimmed)?;
            return Ok(QueryResult {
                message: Some("OK".into()),
                elapsed_ms: started.elapsed().as_millis(),
                ..QueryResult::default()
            });
        }

        let stream = stmt.stream_arrow([])?;
        let schema = stream.get_schema();
        let columns = schema
            .fields()
            .iter()
            .map(|field| field.name().to_string())
            .collect::<Vec<_>>();

        let mut result = QueryResult {
            columns,
            ..QueryResult::default()
        };

        'outer: for batch in stream {
            let batch = batch?;
            for row_index in 0..batch.num_rows() {
                if result.rows.len() >= limit {
                    result.truncated = true;
                    break 'outer;
                }
                let mut cells = Vec::with_capacity(batch.num_columns());
                for column_index in 0..batch.num_columns() {
                    let array = batch.column(column_index);
                    if array.is_null(row_index) {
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

    fn export_csv(&mut self, sql: &str, path: &Path) -> EngineResult<u64> {
        let path = path.to_string_lossy();
        let copy = copy_to_csv_sql(sql, &path)?;
        self.conn.execute_batch(&copy)?;
        Ok(0)
    }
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

    std::thread::Builder::new()
        .name("csvx-engine".into())
        .spawn(move || {
            let mut actor = Actor::new(conn);
            while let Ok(request) = rx.recv_blocking() {
                if matches!(request, Request::Shutdown) {
                    break;
                }
                actor.handle(request);
            }
        })
        .expect("failed to spawn csvx engine thread");

    super::EngineHandle { tx }
}
