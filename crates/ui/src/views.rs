//! Persisted dataset views and saved SQL queries.
//!
//! Views live in `views.json` next to `workspace.json`. They describe a slice of
//! a dataset (filters, sorting, the visible column set and an optional analysis)
//! or a SQL text. They never create DuckDB objects.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use csvx_engine::analytics::AnalyticsQuery;
use csvx_engine::{ColumnSpec, GridQuery};
use csvx_service::{SavedViewDetails, SavedViewKind as ViewKind, SavedViewPage, SavedViewSummary};
use serde::{Deserialize, Serialize};

use crate::settings::Settings;
use crate::virtual_table::analysis_source;

pub const VIEWS_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SavedViewKind {
    Dataset {
        dataset: String,
        /// Visible columns in display order. Empty means every dataset column.
        #[serde(default)]
        columns: Vec<String>,
        #[serde(default)]
        query: GridQuery,
        #[serde(default)]
        analytics: Option<Box<AnalyticsQuery>>,
    },
    Sql {
        sql: String,
    },
}

impl SavedViewKind {
    pub fn is_sql(&self) -> bool {
        matches!(self, Self::Sql { .. })
    }

    pub fn label_key(&self) -> &'static str {
        if self.is_sql() {
            "views.sql_kind"
        } else {
            "views.dataset_kind"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedView {
    pub id: String,
    pub title: String,
    #[serde(flatten)]
    pub kind: SavedViewKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewStore {
    pub version: u32,
    #[serde(default)]
    pub views: Vec<SavedView>,
}

impl Default for ViewStore {
    fn default() -> Self {
        Self {
            version: VIEWS_VERSION,
            views: Vec::new(),
        }
    }
}

impl ViewStore {
    pub fn path() -> PathBuf {
        Settings::data_dir().join("views.json")
    }

    /// Loads saved views. A missing file is an empty store; an unknown version
    /// or broken JSON is reported and ignored rather than overwritten.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &std::path::Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(store) if store.version <= VIEWS_VERSION => store,
            Ok(store) => {
                tracing::warn!(
                    "views file version {} is newer than {VIEWS_VERSION}; ignoring {}",
                    store.version,
                    path.display()
                );
                Self::default()
            }
            Err(error) => {
                tracing::warn!("failed to parse {}: {error}", path.display());
                Self::default()
            }
        }
    }

    /// Writes the store through a temporary file so a crash cannot leave a
    /// half-written `views.json`.
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        let Some(parent) = path.parent() else {
            return Err("no data directory".into());
        };
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        let temp = path.with_extension("json.tmp");
        std::fs::write(&temp, text).map_err(|error| error.to_string())?;
        std::fs::rename(&temp, path).map_err(|error| error.to_string())
    }

    pub fn list(&self, offset: usize, limit: usize) -> SavedViewPage {
        let total = self.views.len();
        let views = self
            .views
            .iter()
            .skip(offset)
            .take(limit)
            .map(|view| {
                let (kind, dataset_id) = match &view.kind {
                    SavedViewKind::Dataset { dataset, .. } => {
                        (ViewKind::Dataset, Some(dataset.clone()))
                    }
                    SavedViewKind::Sql { .. } => (ViewKind::Sql, None),
                };
                SavedViewSummary {
                    view_id: view.id.clone(),
                    title: view.title.clone(),
                    kind,
                    dataset_id,
                }
            })
            .collect::<Vec<_>>();
        let end = offset.saturating_add(views.len());
        SavedViewPage {
            views,
            total,
            next_offset: (end < total).then_some(end),
        }
    }

    pub fn details(&self, view_id: &str) -> Option<SavedViewDetails> {
        let view = self.views.iter().find(|view| view.id == view_id)?;
        let view_id = view.id.clone();
        let title = view.title.clone();
        Some(match &view.kind {
            SavedViewKind::Dataset {
                dataset,
                columns,
                query,
                analytics,
            } => {
                let mut analytics = analytics.clone();
                if let Some(analytics) = analytics.as_mut() {
                    analytics.source = analysis_source(query);
                }
                SavedViewDetails::Dataset {
                    view_id,
                    title,
                    dataset_id: dataset.clone(),
                    columns: columns.clone(),
                    query: query.clone(),
                    analytics,
                }
            }
            SavedViewKind::Sql { sql } => SavedViewDetails::Sql {
                view_id,
                title,
                sql: sql.clone(),
            },
        })
    }

    /// Adds a view, replacing an earlier view with the same title.
    pub fn upsert(&mut self, view: SavedView) {
        if let Some(existing) = self
            .views
            .iter_mut()
            .find(|existing| existing.title.eq_ignore_ascii_case(&view.title))
        {
            *existing = view;
        } else {
            self.views.push(view);
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.views.len();
        self.views.retain(|view| view.id != id);
        self.views.len() != before
    }
}

/// New identifier unique among `existing` views.
pub fn new_id(existing: &[SavedView]) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let taken = |candidate: &str| existing.iter().any(|view| view.id == candidate);
    for suffix in 0..10_000 {
        let candidate = if suffix == 0 {
            format!("view_{stamp}")
        } else {
            format!("view_{stamp}_{suffix}")
        };
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("view_{stamp}_x")
}

/// Dataset columns selected by a saved view, in saved order.
///
/// Empty `saved` means all columns. Missing or hidden columns are skipped; a
/// view whose columns all disappeared yields the full dataset so the tab still
/// opens.
pub fn apply_columns(all: &[ColumnSpec], saved: &[String]) -> Vec<ColumnSpec> {
    if saved.is_empty() {
        return all.to_vec();
    }
    let columns = saved
        .iter()
        .filter_map(|name| {
            all.iter()
                .find(|column| column.name.eq_ignore_ascii_case(name))
                .cloned()
        })
        .collect::<Vec<_>>();
    if columns.is_empty() {
        all.to_vec()
    } else {
        columns
    }
}

/// Drops grid filters and sorting that refer to columns the view hides.
pub fn prune_query(query: &GridQuery, columns: &[ColumnSpec]) -> GridQuery {
    let has = |name: &str| {
        name.is_empty()
            || columns
                .iter()
                .any(|column| column.name.eq_ignore_ascii_case(name))
    };
    GridQuery {
        filters: query
            .filters
            .iter()
            .filter(|filter| has(&filter.column))
            .cloned()
            .collect(),
        search: query.search.clone(),
        sort: query.sort.clone().filter(|sort| has(&sort.column)),
    }
}

/// Drops analysis parts that refer to hidden columns.
///
/// Returns `None` when nothing meaningful is left.
pub fn prune_analytics(
    analytics: &AnalyticsQuery,
    columns: &[ColumnSpec],
) -> Option<AnalyticsQuery> {
    let has = |name: &str| {
        columns
            .iter()
            .any(|column| column.name.eq_ignore_ascii_case(name))
    };
    let group_by = analytics
        .group_by
        .iter()
        .filter(|name| has(name))
        .cloned()
        .collect::<Vec<_>>();
    let aggregates = analytics
        .aggregates
        .iter()
        .filter(|aggregate| aggregate.column.is_empty() || has(&aggregate.column))
        .cloned()
        .collect::<Vec<_>>();
    let sort = analytics
        .sort
        .clone()
        .filter(|sort| has(&sort.column) || aggregates.iter().any(|a| a.alias == sort.column));
    if group_by.is_empty() && aggregates.is_empty() {
        return None;
    }
    let mut pruned = analytics.clone();
    pruned.group_by = group_by;
    pruned.aggregates = aggregates;
    pruned.sort = sort;
    pruned.limit = analytics.limit;
    Some(pruned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use csvx_engine::analytics::{Aggregate, AggregateFn, AnalyticsSort};
    use csvx_engine::{Filter, FilterOp, SortKey};

    fn column(name: &str) -> ColumnSpec {
        ColumnSpec {
            name: name.into(),
            duck_type: "VARCHAR".into(),
        }
    }

    fn sample_columns() -> Vec<ColumnSpec> {
        vec![column("region"), column("amount"), column("note")]
    }

    #[test]
    fn views_round_trip_through_json() {
        let mut store = ViewStore::default();
        store.upsert(SavedView {
            id: new_id(&store.views),
            title: "Revenue".into(),
            kind: SavedViewKind::Dataset {
                dataset: "ds_sales".into(),
                columns: vec!["region".into(), "amount".into()],
                query: GridQuery {
                    filters: vec![Filter {
                        column: "region".into(),
                        op: FilterOp::Eq,
                        value: "north".into(),
                    }],
                    search: "wholesale".into(),
                    ..GridQuery::default()
                },
                analytics: Some(Box::new(AnalyticsQuery::default())),
            },
        });
        store.upsert(SavedView {
            id: new_id(&store.views),
            title: "Big orders".into(),
            kind: SavedViewKind::Sql {
                sql: "SELECT * FROM ds_sales".into(),
            },
        });
        assert_eq!(store.views.len(), 2);
        assert!(!store.views[0].id.is_empty());

        let text = serde_json::to_string(&store).expect("json");
        let parsed: ViewStore = serde_json::from_str(&text).expect("parse");
        assert_eq!(parsed.version, VIEWS_VERSION);
        assert_eq!(parsed.views, store.views);
        assert!(
            text.contains("\"kind\":\"dataset\"") && text.contains("\"kind\":\"sql\""),
            "kind is tagged in place: {text}"
        );

        let page = parsed.list(0, 1);
        assert_eq!(page.total, 2);
        assert_eq!(page.next_offset, Some(1));
        assert_eq!(page.views[0].dataset_id.as_deref(), Some("ds_sales"));
        let details = parsed
            .details(&page.views[0].view_id)
            .expect("dataset view");
        let SavedViewDetails::Dataset {
            columns,
            query,
            analytics,
            ..
        } = details
        else {
            panic!("expected a dataset view");
        };
        assert_eq!(columns, ["region", "amount"]);
        let source = analytics.expect("saved analysis").source;
        assert_eq!(source.filters, query.filters);
        assert_eq!(source.search, "wholesale");
        let page = parsed.list(1, 1);
        assert_eq!(page.next_offset, None);
        assert!(page.views[0].dataset_id.is_none());
        assert!(
            matches!(parsed.details(&page.views[0].view_id), Some(SavedViewDetails::Sql { sql, .. }) if sql == "SELECT * FROM ds_sales")
        );
        assert!(parsed.list(usize::MAX, 1).views.is_empty());
        assert!(parsed.details("missing").is_none());
    }

    #[test]
    fn same_title_replaces_the_earlier_view() {
        let mut store = ViewStore::default();
        let first = SavedView {
            id: "a".into(),
            title: "Revenue".into(),
            kind: SavedViewKind::Sql {
                sql: "SELECT 1".into(),
            },
        };
        store.upsert(first);
        store.upsert(SavedView {
            id: "b".into(),
            title: "revenue".into(),
            kind: SavedViewKind::Sql {
                sql: "SELECT 2".into(),
            },
        });
        assert_eq!(store.views.len(), 1);
        assert_eq!(store.views[0].id, "b");
        assert!(store.remove("b"));
        assert!(store.views.is_empty());
    }

    #[test]
    fn store_writes_atomically_and_reads_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("views.json");
        let mut store = ViewStore::default();
        store.upsert(SavedView {
            id: "view_1".into(),
            title: "Revenue".into(),
            kind: SavedViewKind::Sql {
                sql: "SELECT 1".into(),
            },
        });
        store.save_to(&path).expect("save");
        assert!(path.exists());
        assert!(!dir.path().join("views.json.tmp").exists());
        let loaded = ViewStore::load_from(&path);
        assert_eq!(loaded.views, store.views);

        std::fs::write(&path, r#"{"version": 99, "views": []}"#).expect("write");
        let newer = ViewStore::load_from(&path);
        assert!(newer.views.is_empty());
        assert!(
            std::fs::read_to_string(&path).expect("file").contains("99"),
            "an unknown version is not overwritten on load"
        );
    }

    #[test]
    fn unknown_versions_and_broken_json_fall_back_to_default() {
        let parsed: ViewStore =
            serde_json::from_str(r#"{"version": 99, "views": []}"#).expect("parse");
        assert!(parsed.version > VIEWS_VERSION);
        let broken = serde_json::from_str::<ViewStore>("{");
        assert!(broken.is_err());
        assert!(
            serde_json::from_str::<ViewStore>(r#"{"views":[]}"#).is_err(),
            "version is required"
        );
    }

    #[test]
    fn columns_apply_in_saved_order_and_fall_back_to_all() {
        let all = sample_columns();
        let selected = apply_columns(&all, &["amount".into(), "REGION".into()]);
        assert_eq!(
            selected
                .iter()
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>(),
            ["amount", "region"]
        );
        assert_eq!(apply_columns(&all, &[]).len(), 3);
        assert_eq!(apply_columns(&all, &["missing".into()]).len(), 3);
    }

    #[test]
    fn hidden_columns_drop_filters_sort_and_analytics() {
        let columns = apply_columns(&sample_columns(), &["amount".into()]);
        let query = GridQuery {
            filters: vec![
                Filter::all_columns("x".into()),
                Filter {
                    column: "note".into(),
                    op: FilterOp::Contains,
                    value: "y".into(),
                },
            ],
            search: String::new(),
            sort: Some(SortKey {
                column: "note".into(),
                descending: false,
            }),
        };
        let pruned = prune_query(&query, &columns);
        assert_eq!(pruned.filters.len(), 1);
        assert!(pruned.filters[0].column.is_empty());
        assert!(pruned.sort.is_none());

        let analytics = AnalyticsQuery {
            group_by: vec!["region".into(), "amount".into()],
            aggregates: vec![
                Aggregate {
                    function: AggregateFn::Sum,
                    column: "amount".into(),
                    alias: "sum_amount".into(),
                },
                Aggregate {
                    function: AggregateFn::Sum,
                    column: "note".into(),
                    alias: "sum_note".into(),
                },
            ],
            sort: Some(AnalyticsSort {
                column: "sum_amount".into(),
                descending: true,
            }),
            ..AnalyticsQuery::default()
        };
        let pruned = prune_analytics(&analytics, &columns).expect("analytics");
        assert_eq!(pruned.group_by, vec!["amount"]);
        assert_eq!(pruned.aggregates.len(), 1);
        assert_eq!(pruned.aggregates[0].alias, "sum_amount");
        assert!(pruned.sort.is_some());

        assert!(prune_analytics(&analytics, &[]).is_none());
    }

    #[test]
    fn ids_do_not_collide() {
        let existing = vec![SavedView {
            id: "view_1".into(),
            title: "x".into(),
            kind: SavedViewKind::Sql {
                sql: "SELECT 1".into(),
            },
        }];
        let id = new_id(&existing);
        assert!(id.starts_with("view_"));
        assert_ne!(id, "view_1");
    }
}
