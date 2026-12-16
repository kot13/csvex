use csvx_engine::{AnalyticsQuery, ColumnSpec, Filter, SortKey};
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
    Assistant,
    Analysis,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetSummary {
    pub dataset_id: DatasetId,
    pub kind: DatasetKind,
    pub title: String,
    /// User description of a saved dataset; empty for results.
    #[serde(default)]
    pub description: String,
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
    #[serde(default)]
    pub search: String,
    pub sort: Option<SortKey>,
    #[serde(default)]
    pub analytics: Option<AnalyticsQuery>,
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
    /// User description of the column; empty when not set or for results.
    #[serde(default)]
    pub description: String,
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
    /// User description of a saved dataset; empty for results.
    #[serde(default)]
    pub description: String,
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

/// Summary statistics for one column, parsed from DuckDB `SUMMARIZE`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnProfile {
    pub name: String,
    pub duck_type: String,
    /// User description of the column.
    #[serde(default)]
    pub description: String,
    pub rows: u64,
    pub non_null: u64,
    pub nulls: u64,
    pub null_percentage: f64,
    pub approx_unique: Option<u64>,
    pub min: Option<String>,
    pub max: Option<String>,
    pub avg: Option<String>,
    pub std: Option<String>,
    pub q25: Option<String>,
    pub q50: Option<String>,
    pub q75: Option<String>,
}

/// Column summaries for every column of one dataset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatasetProfile {
    pub dataset_id: DatasetId,
    pub title: String,
    /// User description of a saved dataset.
    #[serde(default)]
    pub description: String,
    pub rows: u64,
    pub columns: Vec<ColumnProfile>,
    pub error: Option<String>,
}

/// One frequent value and how many rows contain it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileValue {
    pub value: Option<String>,
    pub count: u64,
}

/// One equal-width histogram bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistogramBin {
    pub lower: f64,
    pub upper: f64,
    pub count: u64,
}

/// Frequent values and a numeric histogram for one column.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDetail {
    pub dataset_id: DatasetId,
    pub column: String,
    pub duck_type: String,
    /// User description of the column.
    #[serde(default)]
    pub description: String,
    /// Exact row count, including rows where the column is `NULL`.
    pub rows: u64,
    /// Exact count of non-null values.
    pub non_null: u64,
    /// Exact count of `NULL` values.
    pub nulls: u64,
    pub bins: u32,
    pub top_values: Vec<ProfileValue>,
    pub histogram: Vec<HistogramBin>,
    pub histogram_error: Option<String>,
}

pub const MAX_PREVIEW_ROWS: u32 = 200;
pub const MAX_PAGE_COLUMNS: usize = 200;
pub const MAX_DESCRIBE_COLUMNS: usize = 500;
pub const MAX_STATS_COLUMNS: usize = 64;
pub const MAX_CELL_CHARS: usize = 2_000;
pub const MAX_EXPORT_FILE_NAME: usize = 120;
