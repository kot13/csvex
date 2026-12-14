use csvx_engine::{AnalyticsQuery, GridQuery};
use serde::{Deserialize, Serialize};

use csvx_engine::{ColumnSpec, FilterOp};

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

/// Analysis source for a saved view: filters are kept, sorting is dropped and
/// one all-column filter becomes the quick search.
pub fn analysis_source(query: &GridQuery) -> GridQuery {
    let mut source = GridQuery {
        sort: None,
        ..query.clone()
    };
    if source.search.is_empty()
        && let Some(index) = source.filters.iter().position(|filter| {
            filter.column.is_empty()
                && filter.op == FilterOp::Contains
                && !filter.value.is_empty()
                && filter.value.trim() == filter.value
        })
    {
        source.search = source.filters.remove(index).value;
    }
    source
}
