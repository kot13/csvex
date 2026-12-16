//! Query service shared by the grid, the SQL console, and MCP.
//!
//! The service owns the only `EngineHandle` clone used for dataset access and
//! the in-memory result store. MCP talks to it through the GUI process; it never
//! opens DuckDB itself.

mod controller;
mod dashboard;
mod dashboard_edit;
pub use dashboard_edit::{DashboardCommit, WidgetPatch, new_widget_id};
mod dataset;
mod ipc;
mod profile;
mod query;
mod results;
mod views;

use csvx_engine::EngineError;
use thiserror::Error;

pub use controller::{McpController, McpStatus};
pub use dashboard::{
    CreateDashboardParams, DEFAULT_DASHBOARD_CHART_POINTS, Dashboard, DashboardChart,
    DashboardChartKind, DashboardData, DashboardDetails, DashboardExecution, DashboardPage,
    DashboardPoint, DashboardSeriesData, DashboardSeriesPoint, DashboardSummary, DashboardWidget,
    DashboardWidgetData, DashboardWidgetDetails, DashboardWidgetError, DashboardWidgetInput,
    DashboardWidgetKind, DashboardWidgetLayout, DeleteDashboardParams, MAX_DASHBOARD_CHART_POINTS,
    MAX_DASHBOARD_CHART_SERIES, MAX_DASHBOARD_WIDGETS, MAX_WIDGET_SQL_ROWS, UpdateDashboardParams,
    WidgetFilters, chart_points,
};
pub use dashboard::{
    DashboardSeriesData as DashboardLineData, DashboardSeriesPoint as DashboardLinePoint,
    MAX_DASHBOARD_CHART_SERIES as MAX_DASHBOARD_LINE_SERIES,
};
pub use dataset::{
    ActiveDatasetContext, ColumnDescription, ColumnDetail, ColumnProfile, DatasetDescription,
    DatasetId, DatasetKind, DatasetPage, DatasetProfile, DatasetSummary, ExportInfo, HistogramBin,
    MAX_CELL_CHARS, MAX_DESCRIBE_COLUMNS, MAX_PAGE_COLUMNS, MAX_PREVIEW_ROWS, MAX_STATS_COLUMNS,
    ProfileValue, ResultId, ResultPage, ResultSource, RowPage, SampleRows, SqlOutcome,
};
pub use ipc::{IpcServer, IpcStartError, LocalToolHost, TabHost, TabInfo};
pub use query::{MAX_RESULT_ROWS, QueryService};
pub use views::{
    SavedViewDetails, SavedViewKind, SavedViewPage, SavedViewSummary, analysis_source,
    apply_columns, prune_analytics, prune_query,
};

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("dataset not found: {0}")]
    DatasetNotFound(String),

    #[error("result not found: {0}")]
    ResultNotFound(String),

    #[error("saved view not found: {0}")]
    ViewNotFound(String),

    #[error("dashboard not found: {0}")]
    DashboardNotFound(String),

    #[error("dashboard writes are disabled in settings")]
    DashboardWriteNotAllowed,

    #[error("result too large: {rows} rows (max {max_rows})")]
    ResultTooLarge { rows: u64, max_rows: u64 },

    #[error("result store is full")]
    ResultStoreFull,

    #[error("result is in use")]
    ResultInUse,

    #[error("only read-only SQL is allowed")]
    SqlNotAllowed,

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("export failed: {0}")]
    Export(String),

    #[error("tab unavailable")]
    TabUnavailable,

    #[error("engine: {0}")]
    Engine(EngineError),
}

impl From<EngineError> for ServiceError {
    fn from(value: EngineError) -> Self {
        match value {
            EngineError::ResultTooLarge { rows, max_rows } => {
                Self::ResultTooLarge { rows, max_rows }
            }
            other => Self::Engine(other),
        }
    }
}
