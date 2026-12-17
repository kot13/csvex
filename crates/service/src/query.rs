use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use csvx_engine::analytics::{AnalyticsQuery, analytics_sql};
use csvx_engine::sql::quote_ident;
use csvx_engine::sql::{
    PROFILE_BINS, PROFILE_TOP_VALUES, histogram_sql, null_count_sql, numeric_type, summarize_sql,
    top_values_sql,
};
use csvx_engine::{
    ColumnSpec, EngineHandle, GridQuery, Page, ResultTable, SavedTable, Stats, TableInfo,
    TableNotes,
};

use crate::ServiceError;
use crate::dataset::{
    ColumnDetail, DatasetDescription, DatasetId, DatasetKind, DatasetPage, DatasetProfile,
    DatasetSummary, ExportInfo, MAX_CELL_CHARS, MAX_DESCRIBE_COLUMNS, MAX_EXPORT_FILE_NAME,
    MAX_PAGE_COLUMNS, MAX_PREVIEW_ROWS, MAX_STATS_COLUMNS, ResultPage, ResultSource, RowPage,
    SampleRows, SqlOutcome,
};
use crate::profile::{parse_histogram, parse_null_count, parse_summarize, parse_top_values};
use crate::results::{ResultEntry, ResultStore, now_ms, result_title};

pub const MAX_RESULT_ROWS: u64 = 10_000_000;
const CAPTURE_LIMIT: usize = 10_000;
const SAMPLE_ROWS: u32 = 20;
const SAMPLE_COLUMNS: usize = 100;

#[derive(Clone)]
struct CatalogCache {
    saved: Vec<SavedTable>,
    columns: HashMap<String, usize>,
}

#[derive(Clone)]
pub(crate) struct ResultSnapshot {
    table: Arc<ResultTable>,
    sql: String,
    title: String,
    created_at_ms: u64,
    source: ResultSource,
    truncated: bool,
}

pub(crate) enum DatasetRef {
    Saved { info: TableInfo, title: String },
    Result(ResultSnapshot),
}

impl DatasetRef {
    fn kind(&self) -> DatasetKind {
        match self {
            Self::Saved { .. } => DatasetKind::Saved,
            Self::Result(_) => DatasetKind::Result,
        }
    }

    fn title(&self) -> &str {
        match self {
            Self::Saved { title, .. } => title,
            Self::Result(snapshot) => &snapshot.title,
        }
    }

    pub(crate) fn columns(&self) -> &[ColumnSpec] {
        match self {
            Self::Saved { info, .. } => &info.columns,
            Self::Result(snapshot) => &snapshot.table.info.columns,
        }
    }

    fn row_count(&self) -> u64 {
        match self {
            Self::Saved { info, .. } => info.rows,
            Self::Result(snapshot) => snapshot.table.info.rows,
        }
    }

    fn truncated(&self) -> bool {
        match self {
            Self::Saved { .. } => false,
            Self::Result(snapshot) => snapshot.truncated,
        }
    }
}

#[derive(Default, Clone)]
struct ColumnStats {
    null_percentage: Option<f64>,
    approx_unique: Option<u64>,
    min: Option<String>,
    max: Option<String>,
    avg: Option<String>,
    std: Option<String>,
    q25: Option<String>,
    q50: Option<String>,
    q75: Option<String>,
}

/// The single data API used by the grid, MCP, and the local AI assistant.
pub struct QueryService {
    engine: EngineHandle,
    results: Mutex<ResultStore>,
    open_tabs: Mutex<HashMap<DatasetId, usize>>,
    catalog: Mutex<Option<CatalogCache>>,
    allow_write: AtomicBool,
    importing: AtomicBool,
}

impl QueryService {
    pub fn new(engine: EngineHandle) -> Self {
        Self {
            engine,
            results: Mutex::new(ResultStore::default()),
            open_tabs: Mutex::new(HashMap::new()),
            catalog: Mutex::new(None),
            allow_write: AtomicBool::new(false),
            importing: AtomicBool::new(false),
        }
    }

    pub fn engine(&self) -> EngineHandle {
        self.engine.clone()
    }

    pub fn set_allow_write(&self, allow: bool) {
        self.allow_write.store(allow, Ordering::Relaxed);
    }

    pub fn allow_write(&self) -> bool {
        self.allow_write.load(Ordering::Relaxed)
    }

    pub fn set_importing(&self, busy: bool) {
        self.importing.store(busy, Ordering::Relaxed);
    }

    pub fn importing(&self) -> bool {
        self.importing.load(Ordering::Relaxed)
    }

    pub fn invalidate_catalog(&self) {
        *self.catalog.lock().expect("catalog lock") = None;
    }

    pub async fn page_query(
        &self,
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        offset: u64,
        limit: u32,
    ) -> Result<Page, ServiceError> {
        self.engine
            .page_query(table, columns, query, offset, limit)
            .await
            .map_err(Into::into)
    }

    pub async fn count_query(
        &self,
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
    ) -> Result<u64, ServiceError> {
        self.engine
            .count_query(table, columns, query)
            .await
            .map_err(Into::into)
    }

    pub async fn stats(
        &self,
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
    ) -> Result<Stats, ServiceError> {
        self.engine
            .stats(table, columns, query)
            .await
            .map_err(Into::into)
    }

    pub async fn export_table_csv(
        &self,
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        path: &Path,
    ) -> Result<(), ServiceError> {
        self.engine
            .export_table_csv(table, columns, query, path.to_path_buf())
            .await
            .map_err(Into::into)
    }

    /// One catalog snapshot for the library, excluding temporary results.
    pub async fn library_tables(
        &self,
    ) -> Result<(Vec<SavedTable>, HashMap<String, usize>), ServiceError> {
        let cache = self.catalog_cache().await?;
        Ok((cache.saved, cache.columns))
    }

    pub async fn list_datasets(
        &self,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<DatasetPage, ServiceError> {
        let limit = limit.clamp(1, 200);
        let offset = match cursor {
            Some(cursor) => cursor
                .parse::<usize>()
                .map_err(|_| ServiceError::InvalidInput("invalid cursor".into()))?,
            None => 0,
        };
        let cache = self.catalog_cache().await?;
        let open_tabs = self.open_tabs.lock().expect("open tabs").clone();

        let mut datasets = Vec::with_capacity(cache.saved.len());
        for saved in &cache.saved {
            datasets.push(DatasetSummary {
                dataset_id: saved.name.clone(),
                kind: DatasetKind::Saved,
                title: saved.title.clone(),
                description: saved.description.clone(),
                column_count: cache.columns.get(&saved.name).copied(),
                row_count: None,
                truncated: false,
                open_tabs: open_tabs.get(&saved.name).copied().unwrap_or(0),
                source: None,
                created_at_ms: None,
            });
        }

        let mut results = self.results.lock().expect("results lock").entries();
        results.sort_by_key(|entry| std::cmp::Reverse(entry.created_at_ms));
        for entry in results {
            datasets.push(DatasetSummary {
                dataset_id: entry.table.info.name.clone(),
                kind: DatasetKind::Result,
                title: entry.title,
                description: String::new(),
                column_count: Some(entry.table.info.columns.len()),
                row_count: Some(entry.table.info.rows),
                truncated: entry.truncated,
                open_tabs: open_tabs.get(&entry.table.info.name).copied().unwrap_or(0),
                source: Some(entry.source),
                created_at_ms: Some(entry.created_at_ms),
            });
        }

        let total = datasets.len();
        let end = offset.saturating_add(limit).min(total);
        let page = if offset < total {
            datasets[offset..end].to_vec()
        } else {
            Vec::new()
        };
        Ok(DatasetPage {
            datasets: page,
            total,
            next_cursor: (end < total).then(|| end.to_string()),
        })
    }

    pub async fn describe_dataset(
        &self,
        id: &str,
        include_stats: bool,
    ) -> Result<DatasetDescription, ServiceError> {
        let dataset = self.resolve(id).await?;
        let notes = self.notes_for(id, &dataset).await?;
        let columns = dataset.columns().to_vec();
        let (stats, stats_error) = if include_stats {
            self.column_stats(id).await
        } else {
            (HashMap::new(), None)
        };
        let columns_truncated = columns.len() > MAX_DESCRIBE_COLUMNS;
        let descriptions = columns
            .iter()
            .take(MAX_DESCRIBE_COLUMNS)
            .enumerate()
            .map(|(position, column)| {
                let stat = if position < MAX_STATS_COLUMNS {
                    stats.get(&column.name).cloned().unwrap_or_default()
                } else {
                    ColumnStats::default()
                };
                crate::dataset::ColumnDescription {
                    name: column.name.clone(),
                    duck_type: column.duck_type.clone(),
                    description: notes
                        .columns
                        .iter()
                        .find(|note| note.name == column.name)
                        .map(|note| note.description.clone())
                        .unwrap_or_default(),
                    null_percentage: stat.null_percentage,
                    approx_unique: stat.approx_unique,
                    min: stat.min,
                    max: stat.max,
                    avg: stat.avg,
                    std: stat.std,
                    q25: stat.q25,
                    q50: stat.q50,
                    q75: stat.q75,
                }
            })
            .collect();
        Ok(DatasetDescription {
            dataset_id: id.to_string(),
            kind: dataset.kind(),
            title: dataset.title().to_string(),
            description: notes.description,
            row_count: dataset.row_count(),
            columns: descriptions,
            columns_truncated,
            stats_columns: stats.len().min(MAX_STATS_COLUMNS),
            stats_omitted: include_stats && columns.len() > MAX_STATS_COLUMNS,
            stats_error,
        })
    }

    /// Column schema for a saved dataset or a registered result without the
    /// notes and statistics gathered by [`QueryService::describe_dataset`].
    pub async fn schema_columns(&self, id: &str) -> Result<Vec<ColumnSpec>, ServiceError> {
        Ok(self.resolve(id).await?.columns().to_vec())
    }

    pub async fn preview_rows(
        &self,
        id: &str,
        offset: u64,
        limit: u32,
    ) -> Result<RowPage, ServiceError> {
        let limit = limit.clamp(1, MAX_PREVIEW_ROWS);
        let dataset = self.resolve(id).await?;
        let (columns, columns_truncated) = take_columns(dataset.columns());
        let page = self
            .engine
            .page_query(
                id.to_string(),
                columns.clone(),
                GridQuery::default(),
                offset,
                limit,
            )
            .await?;
        let (rows, cells_truncated) = truncate_rows(page.rows);
        let row_count = dataset.row_count();
        let next_offset = (offset.saturating_add(rows.len() as u64) < row_count)
            .then_some(offset.saturating_add(rows.len() as u64));
        Ok(RowPage {
            dataset_id: id.to_string(),
            columns,
            rows,
            offset,
            limit,
            row_count,
            next_offset,
            cells_truncated,
            columns_truncated,
        })
    }

    pub async fn execute_sql(
        &self,
        sql: &str,
        max_rows: u64,
        source: ResultSource,
    ) -> Result<SqlOutcome, ServiceError> {
        let trimmed = sql.trim().trim_end_matches(';').trim();
        if trimmed.is_empty() {
            return Err(ServiceError::InvalidInput("empty query".into()));
        }
        if has_multiple_statements(trimmed) {
            return Err(ServiceError::InvalidInput(
                "multiple SQL statements are not supported".into(),
            ));
        }
        let max_rows = max_rows.clamp(1, MAX_RESULT_ROWS);
        let keyword = first_keyword(trimmed);
        let read_only = keyword.as_deref().is_some_and(is_read_only_keyword);
        if !read_only && !self.allow_write() {
            return Err(ServiceError::SqlNotAllowed);
        }

        let started = Instant::now();
        if keyword
            .as_deref()
            .is_some_and(|keyword| matches!(keyword, "SELECT" | "WITH"))
        {
            let table = self.engine.materialize_sql(trimmed, max_rows).await?;
            let elapsed_ms = started.elapsed().as_millis();
            let info = table.info.clone();
            let sample = self.sample(&info).await;
            let title = result_title(trimmed);
            let result_id = info.name.clone();
            self.results
                .lock()
                .expect("results lock")
                .insert(ResultEntry {
                    table,
                    sql: trimmed.to_string(),
                    title,
                    created_at_ms: now_ms(),
                    source,
                    truncated: false,
                    pinned: 0,
                })?;
            return Ok(SqlOutcome {
                ok: true,
                result_id: Some(result_id),
                sql: trimmed.to_string(),
                columns: info.columns,
                row_count: info.rows,
                truncated: false,
                elapsed_ms,
                queued_ms: None,
                sample,
                message: None,
            });
        }

        if !read_only {
            let result = self.engine.run_sql(trimmed, CAPTURE_LIMIT).await?;
            self.invalidate_catalog();
            return Ok(SqlOutcome {
                ok: true,
                result_id: None,
                sql: trimmed.to_string(),
                columns: Vec::new(),
                row_count: 0,
                truncated: false,
                elapsed_ms: started.elapsed().as_millis(),
                queued_ms: None,
                sample: None,
                message: result.message.or_else(|| Some("OK".into())),
            });
        }

        let result = self.engine.run_sql(trimmed, CAPTURE_LIMIT).await?;
        let elapsed_ms = started.elapsed().as_millis();
        if result.columns.is_empty() {
            return Ok(SqlOutcome {
                ok: true,
                result_id: None,
                sql: trimmed.to_string(),
                columns: Vec::new(),
                row_count: 0,
                truncated: false,
                elapsed_ms,
                queued_ms: None,
                sample: None,
                message: result.message.or_else(|| Some("OK".into())),
            });
        }
        let truncated = result.truncated;
        let table = self.engine.store_result(Arc::new(result)).await?;
        let info = table.info.clone();
        let sample = self.sample(&info).await;
        let title = result_title(trimmed);
        let result_id = info.name.clone();
        self.results
            .lock()
            .expect("results lock")
            .insert(ResultEntry {
                table,
                sql: trimmed.to_string(),
                title,
                created_at_ms: now_ms(),
                source,
                truncated,
                pinned: 0,
            })?;
        Ok(SqlOutcome {
            ok: true,
            result_id: Some(result_id),
            sql: trimmed.to_string(),
            columns: info.columns,
            row_count: info.rows,
            truncated,
            elapsed_ms,
            queued_ms: None,
            sample,
            message: None,
        })
    }

    /// Runs a grouped analysis and keeps the result as a temporary dataset.
    ///
    /// The generated SQL is returned with the outcome so the UI can show it.
    /// Like `execute_sql`, the statement is read-only on the workspace.
    pub async fn run_analytics(
        &self,
        id: &str,
        query: &AnalyticsQuery,
        title: &str,
    ) -> Result<SqlOutcome, ServiceError> {
        let dataset = self.resolve(id).await?;
        let sql = analytics_sql(id, dataset.columns(), query)?;
        let started = Instant::now();
        let table = self.engine.materialize_sql(&sql, MAX_RESULT_ROWS).await?;
        let elapsed_ms = started.elapsed().as_millis();
        let info = table.info.clone();
        let sample = self.sample(&info).await;
        let result_id = info.name.clone();
        let title = if title.trim().is_empty() {
            format!("{} · Σ", dataset.title())
        } else {
            title.to_string()
        };
        self.results
            .lock()
            .expect("results lock")
            .insert(ResultEntry {
                table,
                sql: sql.clone(),
                title,
                created_at_ms: now_ms(),
                source: ResultSource::Analysis,
                truncated: false,
                pinned: 0,
            })?;
        Ok(SqlOutcome {
            ok: true,
            result_id: Some(result_id),
            sql,
            columns: info.columns,
            row_count: info.rows,
            truncated: false,
            elapsed_ms,
            queued_ms: None,
            sample,
            message: None,
        })
    }

    async fn notes_for(&self, id: &str, dataset: &DatasetRef) -> Result<TableNotes, ServiceError> {
        match dataset {
            DatasetRef::Saved { .. } => Ok(self.engine.saved_table_notes(id.to_string()).await?),
            DatasetRef::Result(_) => Ok(TableNotes::default()),
        }
    }

    /// Rename the display title of a saved dataset; its table name is unchanged.
    pub async fn rename_dataset(&self, id: &str, title: &str) -> Result<(), ServiceError> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 200 {
            return Err(ServiceError::InvalidInput(
                "Use a dataset name of 1–200 characters".into(),
            ));
        }
        let dataset = self.resolve(id).await?;
        if !matches!(dataset, DatasetRef::Saved { .. }) {
            return Err(ServiceError::InvalidInput(
                "only saved datasets can be renamed".into(),
            ));
        }
        self.engine
            .rename_saved_table(id.to_string(), title.to_string())
            .await?;
        self.invalidate_catalog();
        Ok(())
    }

    /// User descriptions of a dataset and its columns.
    pub async fn dataset_notes(&self, id: &str) -> Result<TableNotes, ServiceError> {
        let dataset = self.resolve(id).await?;
        self.notes_for(id, &dataset).await
    }

    /// Set the dataset description; only saved datasets keep descriptions.
    pub async fn set_dataset_description(
        &self,
        id: &str,
        description: &str,
    ) -> Result<(), ServiceError> {
        let dataset = self.resolve(id).await?;
        if !matches!(dataset, DatasetRef::Saved { .. }) {
            return Err(ServiceError::InvalidInput(
                "descriptions are available only for saved datasets".into(),
            ));
        }
        self.engine
            .set_table_description(id.to_string(), description.trim().to_string())
            .await?;
        self.invalidate_catalog();
        Ok(())
    }

    /// Set a column description; only saved datasets keep descriptions.
    pub async fn set_column_description(
        &self,
        id: &str,
        column: &str,
        description: &str,
    ) -> Result<(), ServiceError> {
        let dataset = self.resolve(id).await?;
        if !dataset
            .columns()
            .iter()
            .any(|candidate| candidate.name == column)
        {
            return Err(ServiceError::InvalidInput(format!(
                "unknown column: {column}"
            )));
        }
        if !matches!(dataset, DatasetRef::Saved { .. }) {
            return Err(ServiceError::InvalidInput(
                "descriptions are available only for saved datasets".into(),
            ));
        }
        self.engine
            .set_column_description(
                id.to_string(),
                column.to_string(),
                description.trim().to_string(),
            )
            .await?;
        Ok(())
    }

    /// `SUMMARIZE` statistics for every column of a dataset.
    pub async fn profile_dataset(&self, id: &str) -> Result<DatasetProfile, ServiceError> {
        let dataset = self.resolve(id).await?;
        if dataset.columns().is_empty() {
            return Err(ServiceError::InvalidInput("dataset has no columns".into()));
        }
        let notes = self.notes_for(id, &dataset).await?;
        let rows = dataset.row_count();
        let result = self
            .engine
            .run_sql(summarize_sql(id), CAPTURE_LIMIT)
            .await?;
        let mut columns = parse_summarize(&result, rows).map_err(ServiceError::InvalidInput)?;
        for column in &mut columns {
            column.description = notes
                .columns
                .iter()
                .find(|note| note.name == column.name)
                .map(|note| note.description.clone())
                .unwrap_or_default();
        }
        Ok(DatasetProfile {
            dataset_id: id.to_string(),
            title: dataset.title().to_string(),
            description: notes.description,
            rows,
            columns,
            error: None,
        })
    }

    /// Frequent values and, for numeric columns, a histogram of one column.
    pub async fn profile_column(
        &self,
        id: &str,
        column: &str,
    ) -> Result<ColumnDetail, ServiceError> {
        let dataset = self.resolve(id).await?;
        let spec = dataset
            .columns()
            .iter()
            .find(|candidate| candidate.name == column)
            .cloned()
            .ok_or_else(|| ServiceError::InvalidInput(format!("unknown column: {column}")))?;
        let notes = self.notes_for(id, &dataset).await?;
        let description = notes
            .columns
            .iter()
            .find(|note| note.name == spec.name)
            .map(|note| note.description.clone())
            .unwrap_or_default();
        let counts = self
            .engine
            .run_sql(null_count_sql(id, &spec.name)?, CAPTURE_LIMIT)
            .await?;
        let (rows, non_null) = parse_null_count(&counts)
            .ok_or_else(|| ServiceError::InvalidInput("could not count column values".into()))?;
        let top = self
            .engine
            .run_sql(
                top_values_sql(id, &spec.name, PROFILE_TOP_VALUES)?,
                CAPTURE_LIMIT,
            )
            .await?;
        let top_values = parse_top_values(&top);
        let mut histogram = Vec::new();
        let mut histogram_error = None;
        if numeric_type(&spec.duck_type) {
            match self
                .engine
                .run_sql(histogram_sql(id, &spec.name, PROFILE_BINS)?, CAPTURE_LIMIT)
                .await
            {
                Ok(result) => match parse_histogram(&result, PROFILE_BINS) {
                    Ok(bins) => histogram = bins,
                    Err(error) => histogram_error = Some(error),
                },
                Err(error) => histogram_error = Some(error.to_string()),
            }
        }
        Ok(ColumnDetail {
            dataset_id: id.to_string(),
            column: spec.name,
            duck_type: spec.duck_type,
            description,
            rows,
            non_null,
            nulls: rows.saturating_sub(non_null),
            bins: PROFILE_BINS,
            top_values,
            histogram,
            histogram_error,
        })
    }

    pub async fn get_result(
        &self,
        id: &str,
        offset: u64,
        limit: u32,
    ) -> Result<ResultPage, ServiceError> {
        let limit = limit.clamp(1, MAX_PREVIEW_ROWS);
        let snapshot = self
            .result_snapshot(id)
            .ok_or_else(|| ServiceError::ResultNotFound(id.to_string()))?;
        let (columns, columns_truncated) = take_columns(&snapshot.table.info.columns);
        let page = self
            .engine
            .page_query(
                id.to_string(),
                columns.clone(),
                GridQuery::default(),
                offset,
                limit,
            )
            .await?;
        let (rows, cells_truncated) = truncate_rows(page.rows);
        let row_count = snapshot.table.info.rows;
        let next_offset = (offset.saturating_add(rows.len() as u64) < row_count)
            .then_some(offset.saturating_add(rows.len() as u64));
        Ok(ResultPage {
            result_id: id.to_string(),
            sql: snapshot.sql,
            title: snapshot.title,
            created_at_ms: snapshot.created_at_ms,
            source: snapshot.source,
            columns,
            row_count,
            truncated: snapshot.truncated,
            offset,
            limit,
            rows,
            next_offset,
            cells_truncated,
            columns_truncated,
        })
    }

    pub fn register_result(
        &self,
        table: Arc<ResultTable>,
        sql: String,
        source: ResultSource,
        truncated: bool,
    ) -> Result<(), ServiceError> {
        let title = result_title(&sql);
        self.results
            .lock()
            .expect("results lock")
            .insert(ResultEntry {
                table,
                sql,
                title,
                created_at_ms: now_ms(),
                source,
                truncated,
                pinned: 0,
            })
    }

    pub async fn export_csv(
        &self,
        id: &str,
        file_name: Option<&str>,
    ) -> Result<ExportInfo, ServiceError> {
        let dataset = self.resolve(id).await?;
        let dir = export_dir();
        std::fs::create_dir_all(&dir).map_err(|error| ServiceError::Export(error.to_string()))?;
        let name = match file_name {
            Some(name) => sanitize_file_name(name)?,
            None => default_file_name(dataset.title()),
        };
        let path = unique_path(&dir, &name);
        let rows = match &dataset {
            DatasetRef::Saved { info, .. } => {
                self.engine
                    .export_table_csv(
                        info.name.clone(),
                        info.columns.clone(),
                        GridQuery::default(),
                        &path,
                    )
                    .await?;
                info.rows
            }
            DatasetRef::Result(_) => {
                self.engine
                    .export_relation_csv(id.to_string(), &path)
                    .await?
            }
        };
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        Ok(ExportInfo {
            dataset_id: id.to_string(),
            path: path.to_string_lossy().into_owned(),
            rows,
            bytes,
            truncated: dataset.truncated(),
        })
    }

    pub fn release_result(&self, id: &str) -> Result<(), ServiceError> {
        self.results.lock().expect("results lock").release(id)
    }

    /// Result table and title for opening a GUI tab through the IPC server.
    pub fn result_for_tab(&self, id: &str) -> Option<(Arc<ResultTable>, String)> {
        let entry = self.results.lock().expect("results lock").get(id)?;
        Some((entry.table, entry.title))
    }

    pub fn mark_open(&self, id: &str) {
        *self
            .open_tabs
            .lock()
            .expect("open tabs")
            .entry(id.to_string())
            .or_insert(0) += 1;
        self.results.lock().expect("results lock").pin(id);
    }

    pub fn mark_closed(&self, id: &str) {
        let mut open_tabs = self.open_tabs.lock().expect("open tabs");
        if let Some(count) = open_tabs.get_mut(id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open_tabs.remove(id);
            }
        }
        drop(open_tabs);
        self.results.lock().expect("results lock").unpin(id);
    }

    pub(crate) async fn resolve(&self, id: &str) -> Result<DatasetRef, ServiceError> {
        if let Some(snapshot) = self.result_snapshot(id) {
            return Ok(DatasetRef::Result(snapshot));
        }
        let cache = self.catalog_cache().await?;
        let saved = cache
            .saved
            .iter()
            .find(|saved| saved.name == id)
            .cloned()
            .ok_or_else(|| ServiceError::DatasetNotFound(id.to_string()))?;
        let info = self.engine.saved_table_info(id.to_string()).await?;
        Ok(DatasetRef::Saved {
            info,
            title: saved.title,
        })
    }

    fn result_snapshot(&self, id: &str) -> Option<ResultSnapshot> {
        let entry = self.results.lock().expect("results lock").get(id)?;
        Some(ResultSnapshot {
            table: entry.table,
            sql: entry.sql,
            title: entry.title,
            created_at_ms: entry.created_at_ms,
            source: entry.source,
            truncated: entry.truncated,
        })
    }

    async fn catalog_cache(&self) -> Result<CatalogCache, ServiceError> {
        if let Some(cache) = self.catalog.lock().expect("catalog lock").clone() {
            return Ok(cache);
        }
        let saved = self.engine.saved_tables().await?;
        let columns = match self.engine.catalog().await {
            Ok(catalog) => catalog
                .tables
                .into_iter()
                .map(|table| (table.name, table.columns.len()))
                .collect(),
            Err(error) => {
                tracing::warn!("could not load dataset column counts: {error}");
                HashMap::new()
            }
        };
        let cache = CatalogCache { saved, columns };
        *self.catalog.lock().expect("catalog lock") = Some(cache.clone());
        Ok(cache)
    }

    async fn sample(&self, info: &TableInfo) -> Option<SampleRows> {
        let columns_truncated = info.columns.len() > SAMPLE_COLUMNS;
        let columns = info
            .columns
            .iter()
            .take(SAMPLE_COLUMNS)
            .cloned()
            .collect::<Vec<_>>();
        let page = self
            .engine
            .page_query(
                info.name.clone(),
                columns,
                GridQuery::default(),
                0,
                SAMPLE_ROWS,
            )
            .await
            .ok()?;
        let (rows, cells_truncated) = truncate_rows(page.rows);
        Some(SampleRows {
            rows,
            limit: SAMPLE_ROWS,
            columns_truncated,
            cells_truncated,
        })
    }

    async fn column_stats(&self, id: &str) -> (HashMap<String, ColumnStats>, Option<String>) {
        let sql = format!("SUMMARIZE SELECT * FROM {}", quote_ident(id));
        let result = match self.engine.run_sql(sql, CAPTURE_LIMIT).await {
            Ok(result) => result,
            Err(error) => return (HashMap::new(), Some(error.to_string())),
        };
        let mut index = HashMap::new();
        for (position, column) in result.columns.iter().enumerate() {
            index.insert(column.as_str(), position);
        }
        let Some(&name_index) = index.get("column_name") else {
            return (
                HashMap::new(),
                Some("SUMMARIZE did not return column_name".into()),
            );
        };
        let mut stats = HashMap::new();
        for row in &result.rows {
            let name = row
                .get(name_index)
                .and_then(Option::as_deref)
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            stats.insert(
                name.to_string(),
                ColumnStats {
                    null_percentage: cell_f64(row, &index, "null_percentage"),
                    approx_unique: cell_u64(row, &index, "approx_unique"),
                    min: cell_string(row, &index, "min").map(truncate_stat),
                    max: cell_string(row, &index, "max").map(truncate_stat),
                    avg: cell_string(row, &index, "avg"),
                    std: cell_string(row, &index, "std"),
                    q25: cell_string(row, &index, "q25"),
                    q50: cell_string(row, &index, "q50"),
                    q75: cell_string(row, &index, "q75"),
                },
            );
        }
        (stats, None)
    }
}

fn take_columns(columns: &[ColumnSpec]) -> (Vec<ColumnSpec>, bool) {
    let truncated = columns.len() > MAX_PAGE_COLUMNS;
    (
        columns.iter().take(MAX_PAGE_COLUMNS).cloned().collect(),
        truncated,
    )
}

fn truncate_rows(rows: Vec<Vec<Option<String>>>) -> (Vec<Vec<Option<String>>>, bool) {
    let mut truncated = false;
    let rows = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| {
                    let value = cell?;
                    if value.chars().count() > MAX_CELL_CHARS {
                        truncated = true;
                        Some(value.chars().take(MAX_CELL_CHARS).collect())
                    } else {
                        Some(value)
                    }
                })
                .collect()
        })
        .collect();
    (rows, truncated)
}

fn cell_string(row: &[Option<String>], index: &HashMap<&str, usize>, name: &str) -> Option<String> {
    index
        .get(name)
        .and_then(|position| row.get(*position))
        .cloned()
        .flatten()
}

fn cell_f64(row: &[Option<String>], index: &HashMap<&str, usize>, name: &str) -> Option<f64> {
    cell_string(row, index, name)?.parse().ok()
}

fn cell_u64(row: &[Option<String>], index: &HashMap<&str, usize>, name: &str) -> Option<u64> {
    cell_string(row, index, name)?
        .parse::<f64>()
        .ok()
        .map(|value| value.max(0.0) as u64)
}

fn truncate_stat(value: String) -> String {
    if value.chars().count() > 500 {
        value.chars().take(500).collect()
    } else {
        value
    }
}

pub(crate) fn first_keyword(sql: &str) -> Option<String> {
    let bytes = sql.as_bytes();
    let mut index = 0;
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        if index + 1 < bytes.len() && bytes[index] == b'-' && bytes[index + 1] == b'-' {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            continue;
        }
        break;
    }
    let start = index;
    while index < bytes.len() && (bytes[index].is_ascii_alphabetic() || bytes[index] == b'_') {
        index += 1;
    }
    (start < index).then(|| sql[start..index].to_ascii_uppercase())
}

pub(crate) fn has_multiple_statements(sql: &str) -> bool {
    let bytes = sql.as_bytes();
    let mut index = 0;
    let mut single_quote = false;
    let mut double_quote = false;
    let mut line_comment = false;
    let mut block_comment = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
            }
            index += 1;
            continue;
        }
        if block_comment {
            if byte == b'*' && bytes.get(index + 1) == Some(&b'/') {
                block_comment = false;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if single_quote {
            if byte == b'\'' {
                if bytes.get(index + 1) == Some(&b'\'') {
                    index += 2;
                } else {
                    single_quote = false;
                    index += 1;
                }
            } else {
                index += 1;
            }
            continue;
        }
        if double_quote {
            if byte == b'"' {
                if bytes.get(index + 1) == Some(&b'"') {
                    index += 2;
                } else {
                    double_quote = false;
                    index += 1;
                }
            } else {
                index += 1;
            }
            continue;
        }
        match byte {
            b'\'' => {
                single_quote = true;
                index += 1;
            }
            b'"' => {
                double_quote = true;
                index += 1;
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                line_comment = true;
                index += 2;
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                block_comment = true;
                index += 2;
            }
            b';' => {
                if !sql[index + 1..].trim().is_empty() {
                    return true;
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    false
}

fn is_read_only_keyword(keyword: &str) -> bool {
    matches!(
        keyword,
        "SELECT" | "WITH" | "FROM" | "VALUES" | "DESCRIBE" | "SUMMARIZE" | "SHOW"
    )
}

fn export_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CSVX_EXPORT_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(user) = directories::UserDirs::new()
        && let Some(downloads) = user.download_dir()
    {
        return downloads.join("CSV Explorer");
    }
    csvx_ipc::data_dir().join("exports")
}

fn default_file_name(title: &str) -> String {
    let stem = sanitize_stem(title);
    let stamp = now_ms();
    format!("{stem}-{stamp}.csv")
}

fn sanitize_file_name(name: &str) -> Result<String, ServiceError> {
    let name = name.trim();
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(char::is_control)
    {
        return Err(ServiceError::Export("invalid file name".into()));
    }
    let mut stem = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
            stem.push(ch);
        } else {
            stem.push('_');
        }
    }
    let stem = stem.trim_matches([' ', '.']).to_string();
    if stem.is_empty() {
        return Err(ServiceError::Export("invalid file name".into()));
    }
    let stem = stem
        .strip_suffix(".csv")
        .or_else(|| stem.strip_suffix(".CSV"))
        .unwrap_or(&stem);
    let mut stem = stem
        .chars()
        .take(MAX_EXPORT_FILE_NAME - 4)
        .collect::<String>();
    while stem.ends_with([' ', '.']) {
        stem.pop();
    }
    if stem.is_empty() {
        return Err(ServiceError::Export("invalid file name".into()));
    }
    Ok(format!("{stem}.csv"))
}

fn sanitize_stem(title: &str) -> String {
    let mut stem = String::new();
    for ch in title.chars().take(80) {
        if ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '-' | '_') {
            stem.push(ch);
        } else {
            stem.push('_');
        }
    }
    let stem = stem.trim().trim_matches('_');
    if stem.is_empty() {
        "result".into()
    } else {
        stem.to_string()
    }
}

fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    if !path.exists() {
        return path;
    }
    let stem = name.strip_suffix(".csv").unwrap_or(name);
    for suffix in 2..10_000 {
        let candidate = dir.join(format!("{stem}-{suffix}.csv"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}.csv", now_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_keywords_are_detected() {
        assert_eq!(first_keyword("  select 1").as_deref(), Some("SELECT"));
        assert_eq!(
            first_keyword("-- comment\n/* block */ WITH x AS (SELECT 1) SELECT * FROM x")
                .as_deref(),
            Some("WITH")
        );
        assert!(is_read_only_keyword("DESCRIBE"));
        assert!(is_read_only_keyword("SUMMARIZE"));
        assert!(!is_read_only_keyword("EXPLAIN"));
        assert!(!is_read_only_keyword("CREATE"));
    }

    #[test]
    fn multiple_statements_are_rejected() {
        assert!(!has_multiple_statements("SELECT 1"));
        assert!(!has_multiple_statements("SELECT ';' AS semi"));
        assert!(!has_multiple_statements("SELECT 1 /* ; */"));
        assert!(has_multiple_statements("SELECT 1; SELECT 2"));
        assert!(has_multiple_statements("SELECT 1; DROP TABLE ds_basic"));
    }

    #[test]
    fn file_names_are_sanitized() {
        assert_eq!(
            sanitize_file_name("report.csv").expect("name"),
            "report.csv"
        );
        assert_eq!(
            sanitize_file_name("my report").expect("name"),
            "my report.csv"
        );
        assert!(sanitize_file_name("../secret").is_err());
        assert!(sanitize_file_name("a/b").is_err());
        assert_eq!(sanitize_file_name("a:b?c").expect("name"), "a_b_c.csv");
    }

    #[test]
    fn long_cells_are_truncated() {
        let rows = vec![vec![Some("x".repeat(MAX_CELL_CHARS + 1))]];
        let (rows, truncated) = truncate_rows(rows);
        assert!(truncated);
        assert_eq!(
            rows[0][0].as_ref().expect("cell").chars().count(),
            MAX_CELL_CHARS
        );
    }
}
