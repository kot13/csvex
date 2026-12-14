use std::path::PathBuf;

use csvx_engine::analytics::AnalyticsQuery;
use csvx_engine::{ColumnSpec, GridQuery};
use serde::{Deserialize, Serialize};

use crate::settings::Settings;

/// Initial width of the chart sidebar in the Analysis section.
pub const DEFAULT_ANALYSIS_CHART_WIDTH: f32 = 340.0;

fn default_analysis_chart_width() -> f32 {
    DEFAULT_ANALYSIS_CHART_WIDTH
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTab {
    pub title: String,
    pub table: String,
    pub columns: Vec<ColumnSpec>,
    pub query: GridQuery,
    pub filter_column: String,
    pub filter_value: String,
    #[serde(default)]
    pub widths: Vec<f32>,
    /// Analysis definition shown in the panel. Filters live in `query`.
    #[serde(default)]
    pub analytics: Option<AnalyticsQuery>,
    /// Width of the chart sidebar in the Analysis section.
    #[serde(default = "default_analysis_chart_width")]
    pub chart_width: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LibrarySection {
    #[default]
    Datasets,
    Views,
    Sql,
    Dashboards,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryState {
    pub section: LibrarySection,
    pub search: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub library: LibraryState,
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub tabs: Vec<SessionTab>,
    #[serde(default)]
    pub active: Option<usize>,
}

fn default_version() -> u32 {
    1
}

impl Session {
    pub fn path() -> PathBuf {
        Settings::data_dir().join("workspace.json")
    }

    pub fn load() -> Option<Self> {
        let path = Self::path();
        let text = std::fs::read_to_string(&path).ok()?;
        match serde_json::from_str(&text) {
            Ok(session) => Some(session),
            Err(error) => {
                tracing::warn!("failed to parse {}: {error}", path.display());
                None
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        let Some(parent) = path.parent() else {
            return;
        };
        if let Err(error) = std::fs::create_dir_all(parent) {
            tracing::warn!("failed to create session directory: {error}");
            return;
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temp, text) {
            tracing::warn!("failed to write session: {error}");
            return;
        }
        if let Err(error) = std::fs::rename(&temp, &path) {
            tracing::warn!("failed to replace session: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use csvx_engine::analytics::{Aggregate, AggregateFn, AnalyticsQuery, AnalyticsSort};

    use super::*;

    #[test]
    fn old_tabs_without_analytics_still_load() {
        let tab: SessionTab = serde_json::from_str(
            r#"{
                "title": "basic.csv",
                "table": "ds_basic",
                "columns": [{"name": "amount", "duck_type": "DOUBLE"}],
                "query": {"filters": [], "search": "", "sort": null},
                "filter_column": "",
                "filter_value": "",
                "widths": [120.0]
            }"#,
        )
        .expect("old session tab");
        assert!(tab.analytics.is_none());
        assert_eq!(tab.columns.len(), 1);
        assert_eq!(tab.chart_width, DEFAULT_ANALYSIS_CHART_WIDTH);
    }

    #[test]
    fn analysis_is_restored_with_the_tab() {
        let tab = SessionTab {
            title: "basic.csv".into(),
            table: "ds_basic".into(),
            columns: vec![ColumnSpec {
                name: "amount".into(),
                duck_type: "DOUBLE".into(),
            }],
            query: GridQuery::default(),
            filter_column: String::new(),
            filter_value: String::new(),
            widths: vec![120.0],
            chart_width: 420.0,
            analytics: Some(AnalyticsQuery {
                group_by: vec!["name".into()],
                aggregates: vec![Aggregate {
                    function: AggregateFn::Sum,
                    column: "amount".into(),
                    alias: "sum_amount".into(),
                }],
                sort: Some(AnalyticsSort {
                    column: "sum_amount".into(),
                    descending: true,
                }),
                ..AnalyticsQuery::default()
            }),
        };
        let text = serde_json::to_string(&tab).expect("json");
        let parsed: SessionTab = serde_json::from_str(&text).expect("parse");
        assert_eq!(parsed.chart_width, 420.0);
        let analytics = parsed.analytics.expect("analytics");
        assert_eq!(analytics.group_by, vec!["name"]);
        assert_eq!(analytics.aggregates[0].alias, "sum_amount");
        assert_eq!(
            analytics.sort.as_ref().map(|sort| sort.descending),
            Some(true)
        );
    }
}
