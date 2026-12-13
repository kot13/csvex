use csvx_engine::{AnalyticsQuery, GridQuery};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedViewKind {
    Dataset,
    Sql,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedViewSummary {
    pub view_id: String,
    pub title: String,
    pub kind: SavedViewKind,
    pub dataset_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedViewPage {
    pub views: Vec<SavedViewSummary>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedViewDetails {
    Dataset {
        view_id: String,
        title: String,
        dataset_id: String,
        columns: Vec<String>,
        query: GridQuery,
        analytics: Option<Box<AnalyticsQuery>>,
    },
    Sql {
        view_id: String,
        title: String,
        sql: String,
    },
}
