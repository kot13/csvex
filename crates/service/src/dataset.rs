use csvx_engine::{ColumnSpec, Filter, SortKey};
use serde::{Deserialize, Serialize};

pub type DatasetId = String;
pub type ResultId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatasetKind {
    Saved,
    Result,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultSource {
    Console,
    Mcp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetSummary {
    pub dataset_id: DatasetId,
    pub kind: DatasetKind,
    pub title: String,
    pub column_count: Option<usize>,
    pub row_count: Option<u64>,
    pub truncated: bool,
    pub open_tabs: usize,
    pub source: Option<ResultSource>,
    pub created_at_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveDatasetContext {
    pub dataset_id: DatasetId,
    pub kind: DatasetKind,
    pub title: String,
    pub columns: Vec<ColumnSpec>,
    pub row_count: u64,
    pub filtered_rows: u64,
    pub filters: Vec<Filter>,
    pub sort: Option<SortKey>,
    /// Ready-to-use SQL for the current filtered and sorted slice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_sql: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DatasetPage {
    pub datasets: Vec<DatasetSummary>,
    pub total: usize,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnDescription {
    pub name: String,
    pub duck_type: String,
    pub null_percentage: Option<f64>,
    pub approx_unique: Option<u64>,
    pub min: Option<String>,
    pub max: Option<String>,
    pub avg: Option<String>,
    pub std: Option<String>,
    pub q25: Option<String>,
    pub q50: Option<String>,
    pub q75: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetDescription {
    pub dataset_id: DatasetId,
    pub kind: DatasetKind,
    pub title: String,
    pub row_count: u64,
    pub columns: Vec<ColumnDescription>,
    pub columns_truncated: bool,
    pub stats_columns: usize,
    pub stats_omitted: bool,
    pub stats_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RowPage {
    pub dataset_id: DatasetId,
    pub columns: Vec<ColumnSpec>,
    pub rows: Vec<Vec<Option<String>>>,
    pub offset: u64,
    pub limit: u32,
    pub row_count: u64,
    pub next_offset: Option<u64>,
    pub cells_truncated: bool,
    pub columns_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleRows {
    pub rows: Vec<Vec<Option<String>>>,
    pub limit: u32,
    pub columns_truncated: bool,
    pub cells_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlOutcome {
    pub ok: bool,
    pub result_id: Option<ResultId>,
    pub sql: String,
    pub columns: Vec<ColumnSpec>,
    pub row_count: u64,
    pub truncated: bool,
    pub elapsed_ms: u128,
    pub queued_ms: Option<u64>,
    pub sample: Option<SampleRows>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultPage {
    pub result_id: ResultId,
    pub sql: String,
    pub title: String,
    pub created_at_ms: u64,
    pub source: ResultSource,
    pub columns: Vec<ColumnSpec>,
    pub row_count: u64,
    pub truncated: bool,
    pub offset: u64,
    pub limit: u32,
    pub rows: Vec<Vec<Option<String>>>,
    pub next_offset: Option<u64>,
    pub cells_truncated: bool,
    pub columns_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportInfo {
    pub dataset_id: DatasetId,
    pub path: String,
    pub rows: u64,
    pub bytes: u64,
    pub truncated: bool,
}

pub const MAX_PREVIEW_ROWS: u32 = 200;
pub const MAX_PAGE_COLUMNS: usize = 200;
pub const MAX_DESCRIBE_COLUMNS: usize = 500;
pub const MAX_STATS_COLUMNS: usize = 64;
pub const MAX_CELL_CHARS: usize = 2_000;
pub const MAX_EXPORT_FILE_NAME: usize = 120;
