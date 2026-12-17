mod actor;
pub mod analytics;
mod arrow_display;
pub mod error;
pub mod schema;
pub mod sql;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use duckdb::InterruptHandle;

pub use analytics::{Aggregate, AggregateFn, AnalyticsQuery, AnalyticsSort};
pub use error::{EngineError, EngineResult};
pub use schema::{
    Catalog, CatalogTable, ColumnNote, ColumnSpec, ColumnSum, ColumnTypeChange, CsvSpec, Filter,
    FilterOp, GridQuery, ImportFormatCheck, Inspection, Page, ProgressEvent, QueryResult,
    SavedTable, SortKey, Stats, TableInfo, TableNotes, check_import_format,
};

pub type Reply<T> = async_channel::Sender<EngineResult<T>>;

pub(crate) enum Request {
    Inspect {
        path: PathBuf,
        reply: Reply<Inspection>,
    },
    Import {
        spec: CsvSpec,
        table: String,
        reply: Reply<TableInfo>,
    },
    ReplaceImport {
        spec: CsvSpec,
        table: String,
        reply: Reply<TableInfo>,
    },
    Page {
        table: String,
        columns: Vec<ColumnSpec>,
        offset: u64,
        limit: u32,
        reply: Reply<Page>,
    },
    Count {
        table: String,
        reply: Reply<u64>,
    },
    SavedTables {
        reply: Reply<Vec<SavedTable>>,
    },
    Catalog {
        reply: Reply<Catalog>,
    },
    SavedTableInfo {
        table: String,
        reply: Reply<TableInfo>,
    },
    SavedTableNotes {
        table: String,
        reply: Reply<TableNotes>,
    },
    SetTableDescription {
        table: String,
        description: String,
        reply: Reply<()>,
    },
    SetColumnDescription {
        table: String,
        column: String,
        description: String,
        reply: Reply<()>,
    },
    DeleteSavedTable {
        table: String,
        reply: Reply<()>,
    },
    RenameSavedTable {
        table: String,
        title: String,
        reply: Reply<()>,
    },
    PageQuery {
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        offset: u64,
        limit: u32,
        reply: Reply<Page>,
    },
    CountQuery {
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        reply: Reply<u64>,
    },
    Stats {
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        reply: Reply<Stats>,
    },
    RunSql {
        sql: String,
        limit: usize,
        started: Option<async_channel::Sender<()>>,
        reply: Reply<QueryResult>,
    },
    MaterializeSql {
        sql: String,
        max_rows: u64,
        started: Option<async_channel::Sender<()>>,
        reply: Reply<TableInfo>,
    },
    StoreResult {
        result: Arc<QueryResult>,
        reply: Reply<TableInfo>,
    },
    ReleaseResult {
        table: String,
    },
    ExportCsv {
        sql: String,
        path: PathBuf,
        reply: Reply<u64>,
    },
    ExportTableCsv {
        table: String,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        path: PathBuf,
        reply: Reply<()>,
    },
    ExportRelationCsv {
        table: String,
        path: PathBuf,
        reply: Reply<u64>,
    },
    Shutdown,
}

/// A cheap, cloneable handle to the dedicated DuckDB thread.
///
/// Every method is asynchronous: the caller awaits a reply while the engine
/// thread performs the blocking DuckDB work. `Connection` is `Send` but not
/// `Sync`, so serializing calls through one thread keeps the model simple.
#[derive(Clone)]
pub struct EngineHandle {
    pub(crate) tx: async_channel::Sender<Request>,
    pub(crate) events: async_channel::Receiver<ProgressEvent>,
    pub(crate) interrupt: Arc<InterruptHandle>,
    _shutdown: Arc<EngineShutdown>,
}

/// Stops and joins the engine thread when the last `EngineHandle` goes away.
///
/// Without this, tests and short-lived processes could exit while DuckDB was
/// still dropping its connection, which is a SIGSEGV during teardown.
pub(crate) struct EngineShutdown {
    tx: async_channel::Sender<Request>,
    interrupt: Arc<InterruptHandle>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Drop for EngineShutdown {
    fn drop(&mut self) {
        // A long-running query must not make application shutdown hang.
        self.interrupt.interrupt();
        let _ = self.tx.send_blocking(Request::Shutdown);
        if let Ok(mut thread) = self.thread.lock()
            && let Some(thread) = thread.take()
        {
            let _ = thread.join();
        }
    }
}

pub struct ResultTable {
    pub info: TableInfo,
    engine: EngineHandle,
}

impl Drop for ResultTable {
    fn drop(&mut self) {
        let _ = self.engine.tx.try_send(Request::ReleaseResult {
            table: self.info.name.clone(),
        });
    }
}

impl EngineHandle {
    pub fn open(path: impl AsRef<Path>) -> EngineResult<Self> {
        let conn = actor::open_database(path.as_ref())?;
        Ok(actor::spawn_actor(conn))
    }

    pub fn open_in_memory() -> EngineResult<Self> {
        let conn = actor::open_memory()?;
        Ok(actor::spawn_actor(conn))
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send_blocking(Request::Shutdown);
    }

    /// Interrupt the query currently running on the DuckDB connection.
    /// Safe to call from the UI thread while the engine thread is blocked.
    pub fn cancel(&self) {
        self.interrupt.interrupt();
    }

    /// Progress events from long-running imports. Multiple receivers are
    /// allowed, but the MVP consumes them from one place (the workspace).
    pub fn events(&self) -> async_channel::Receiver<ProgressEvent> {
        self.events.clone()
    }

    async fn call<T>(&self, make: impl FnOnce(Reply<T>) -> Request) -> EngineResult<T> {
        let (reply, receiver) = async_channel::bounded(1);
        self.tx
            .send(make(reply))
            .await
            .map_err(|_| EngineError::Stopped)?;
        receiver.recv().await.map_err(|_| EngineError::Stopped)?
    }

    pub async fn inspect(&self, path: impl Into<PathBuf>) -> EngineResult<Inspection> {
        let path = path.into();
        self.call(|reply| Request::Inspect { path, reply }).await
    }

    pub async fn import(&self, spec: CsvSpec, table: String) -> EngineResult<TableInfo> {
        self.call(|reply| Request::Import { spec, table, reply })
            .await
    }

    /// Replaces the rows and schema of a saved dataset with a CSV while keeping
    /// its name, title and descriptions. The replacement is atomic.
    pub async fn replace_import(&self, spec: CsvSpec, table: String) -> EngineResult<TableInfo> {
        self.call(|reply| Request::ReplaceImport { spec, table, reply })
            .await
    }

    pub async fn saved_tables(&self) -> EngineResult<Vec<SavedTable>> {
        self.call(|reply| Request::SavedTables { reply }).await
    }

    /// Tables, views and their columns for SQL completion.
    pub async fn catalog(&self) -> EngineResult<Catalog> {
        self.call(|reply| Request::Catalog { reply }).await
    }

    pub async fn saved_table_info(&self, table: String) -> EngineResult<TableInfo> {
        self.call(|reply| Request::SavedTableInfo { table, reply })
            .await
    }

    pub async fn delete_saved_table(&self, table: String) -> EngineResult<()> {
        self.call(|reply| Request::DeleteSavedTable { table, reply })
            .await
    }

    /// Change the display title of a saved table without changing its name.
    pub async fn rename_saved_table(&self, table: String, title: String) -> EngineResult<()> {
        self.call(|reply| Request::RenameSavedTable {
            table,
            title,
            reply,
        })
        .await
    }

    /// Table and column descriptions stored as DuckDB comments.
    pub async fn saved_table_notes(&self, table: String) -> EngineResult<TableNotes> {
        self.call(|reply| Request::SavedTableNotes { table, reply })
            .await
    }

    pub async fn set_table_description(
        &self,
        table: String,
        description: String,
    ) -> EngineResult<()> {
        self.call(|reply| Request::SetTableDescription {
            table,
            description,
            reply,
        })
        .await
    }

    pub async fn set_column_description(
        &self,
        table: String,
        column: String,
        description: String,
    ) -> EngineResult<()> {
        self.call(|reply| Request::SetColumnDescription {
            table,
            column,
            description,
            reply,
        })
        .await
    }

    pub async fn page(
        &self,
        table: impl Into<String>,
        columns: Vec<ColumnSpec>,
        offset: u64,
        limit: u32,
    ) -> EngineResult<Page> {
        self.call(|reply| Request::Page {
            table: table.into(),
            columns,
            offset,
            limit,
            reply,
        })
        .await
    }

    pub async fn count(&self, table: impl Into<String>) -> EngineResult<u64> {
        self.call(|reply| Request::Count {
            table: table.into(),
            reply,
        })
        .await
    }

    pub async fn page_query(
        &self,
        table: impl Into<String>,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        offset: u64,
        limit: u32,
    ) -> EngineResult<Page> {
        self.call(|reply| Request::PageQuery {
            table: table.into(),
            columns,
            query,
            offset,
            limit,
            reply,
        })
        .await
    }

    pub async fn count_query(
        &self,
        table: impl Into<String>,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
    ) -> EngineResult<u64> {
        self.call(|reply| Request::CountQuery {
            table: table.into(),
            columns,
            query,
            reply,
        })
        .await
    }

    pub async fn stats(
        &self,
        table: impl Into<String>,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
    ) -> EngineResult<Stats> {
        self.call(|reply| Request::Stats {
            table: table.into(),
            columns,
            query,
            reply,
        })
        .await
    }

    pub async fn run_sql(&self, sql: impl Into<String>, limit: usize) -> EngineResult<QueryResult> {
        self.run_sql_with_start(sql, limit, None).await
    }

    pub async fn run_sql_with_start(
        &self,
        sql: impl Into<String>,
        limit: usize,
        started: Option<async_channel::Sender<()>>,
    ) -> EngineResult<QueryResult> {
        self.call(|reply| Request::RunSql {
            sql: sql.into(),
            limit,
            started,
            reply,
        })
        .await
    }

    /// Materializes a SELECT/WITH result in a temporary DuckDB table.
    ///
    /// The caller receives a handle that releases the table on drop. The
    /// statement is capped with an outer LIMIT before materialization, so a
    /// runaway query cannot fill the workspace before the row limit is checked.
    pub async fn materialize_sql(
        &self,
        sql: impl Into<String>,
        max_rows: u64,
    ) -> EngineResult<Arc<ResultTable>> {
        self.materialize_sql_with_start(sql, max_rows, None).await
    }

    pub async fn materialize_sql_with_start(
        &self,
        sql: impl Into<String>,
        max_rows: u64,
        started: Option<async_channel::Sender<()>>,
    ) -> EngineResult<Arc<ResultTable>> {
        let info = self
            .call(|reply| Request::MaterializeSql {
                sql: sql.into(),
                max_rows,
                started,
                reply,
            })
            .await?;
        Ok(Arc::new(ResultTable {
            info,
            engine: self.clone(),
        }))
    }

    pub async fn store_result(&self, result: Arc<QueryResult>) -> EngineResult<Arc<ResultTable>> {
        let info = self
            .call(|reply| Request::StoreResult { result, reply })
            .await?;
        Ok(Arc::new(ResultTable {
            info,
            engine: self.clone(),
        }))
    }

    pub async fn export_csv(
        &self,
        sql: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> EngineResult<u64> {
        self.call(|reply| Request::ExportCsv {
            sql: sql.into(),
            path: path.into(),
            reply,
        })
        .await
    }

    pub async fn export_table_csv(
        &self,
        table: impl Into<String>,
        columns: Vec<ColumnSpec>,
        query: GridQuery,
        path: impl Into<PathBuf>,
    ) -> EngineResult<()> {
        self.call(|reply| Request::ExportTableCsv {
            table: table.into(),
            columns,
            query,
            path: path.into(),
            reply,
        })
        .await
    }

    /// Exports a materialized result or a saved dataset without filters.
    pub async fn export_relation_csv(
        &self,
        table: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> EngineResult<u64> {
        self.call(|reply| Request::ExportRelationCsv {
            table: table.into(),
            path: path.into(),
            reply,
        })
        .await
    }
}
