//! Persisted dashboards.
//!
//! Dashboards live in `dashboards.json` next to `views.json`. A dashboard is a
//! grid of metric and chart widgets over one saved dataset; each widget pins
//! an analysis, references a saved dataset view, or runs its own SQL. The file
//! never creates DuckDB objects.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use csvx_engine::analytics::{Aggregate, AggregateFn, analytics_sql};
use csvx_engine::sql::numeric_type;
use csvx_engine::{AnalyticsQuery, ColumnSpec, GridQuery};
use csvx_service::{
    Dashboard, DashboardDetails, DashboardPage, DashboardSummary, DashboardWidget,
    DashboardWidgetKind, DashboardWidgetLayout, SavedViewDetails,
};
use csvx_service::{analysis_source, apply_columns, prune_analytics, prune_query};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use crate::settings::Settings;
use crate::views::ViewStore;

pub const DASHBOARDS_VERSION: u32 = 1;

/// Cards are two grid rows tall by default, so one card has the height the
/// metric and chart bodies were designed for.
pub const DEFAULT_WIDGET_ROW_SPAN: usize = 2;

fn layouts_overlap(a: &DashboardWidgetLayout, b: &DashboardWidgetLayout) -> bool {
    a.col < b.col.saturating_add(b.col_span)
        && b.col < a.col.saturating_add(a.col_span)
        && a.row < b.row.saturating_add(b.row_span)
        && b.row < a.row.saturating_add(a.row_span)
}

/// Placements for every widget: saved placements when present, and a stable
/// row-major flow for old dashboards and cards that were never arranged.
pub fn widget_layouts(board: &Dashboard) -> Vec<DashboardWidgetLayout> {
    let columns = usize::from(board.effective_columns()).max(1);
    let mut layouts = vec![None; board.widgets.len()];
    let mut occupied = Vec::new();
    let mut any_saved = false;
    for (index, widget) in board.widgets.iter().enumerate() {
        if let Some(layout) = widget.layout {
            any_saved = true;
            let layout = layout.clamped(columns);
            layouts[index] = Some(layout);
            occupied.push(layout);
        }
    }
    if !any_saved {
        for (index, layout) in layouts.iter_mut().enumerate() {
            *layout = Some(DashboardWidgetLayout {
                col: index % columns,
                row: (index / columns) * DEFAULT_WIDGET_ROW_SPAN,
                col_span: 1,
                row_span: DEFAULT_WIDGET_ROW_SPAN,
            });
        }
        return layouts.into_iter().flatten().collect();
    }
    for slot in &mut layouts {
        if slot.is_some() {
            continue;
        }
        let mut row = 0;
        'search: loop {
            for col in 0..columns {
                let candidate = DashboardWidgetLayout {
                    col,
                    row,
                    col_span: 1,
                    row_span: DEFAULT_WIDGET_ROW_SPAN,
                };
                if occupied
                    .iter()
                    .any(|other| layouts_overlap(other, &candidate))
                {
                    continue;
                }
                *slot = Some(candidate);
                occupied.push(candidate);
                break 'search;
            }
            row += 1;
        }
    }
    layouts.into_iter().flatten().collect()
}

#[derive(Clone, PartialEq)]
pub struct WidgetOption {
    pub view_id: String,
    pub title: String,
    pub analytics: Option<Box<AnalyticsQuery>>,
    pub kind: DashboardWidgetKind,
    pub measure: String,
    pub column: String,
    pub label_column: String,
    pub value_column: String,
    pub label: String,
}

impl WidgetOption {
    pub fn already_pinned(&self, board: &Dashboard) -> bool {
        board.widgets.iter().any(|widget| {
            if self.analytics.is_some() {
                widget.kind == self.kind
                    && widget.measure == self.measure
                    && widget.analytics == self.analytics
            } else if !self.column.is_empty() {
                widget.kind == self.kind && widget.column == self.column
            } else if !self.label_column.is_empty() {
                widget.kind == self.kind
                    && widget.label == self.label_column
                    && widget.value == self.value_column
            } else {
                false
            }
        })
    }
}

pub(crate) fn aggregate_expression(aggregate: &Aggregate) -> String {
    match aggregate.function {
        AggregateFn::Count if aggregate.column.is_empty() => "COUNT(*)".to_string(),
        AggregateFn::Count => format!("COUNT({})", aggregate.column),
        AggregateFn::CountDistinct => format!("COUNT(DISTINCT {})", aggregate.column),
        other => format!("{}({})", other.key().to_ascii_uppercase(), aggregate.column),
    }
}

pub(crate) fn aggregate_is_numeric(aggregate: &Aggregate, columns: &[ColumnSpec]) -> bool {
    match aggregate.function {
        AggregateFn::Count | AggregateFn::CountDistinct => true,
        AggregateFn::Sum | AggregateFn::Avg | AggregateFn::Min | AggregateFn::Max => columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(&aggregate.column))
            .is_some_and(|column| numeric_type(&column.duck_type)),
    }
}

pub fn pinned_options<'a>(
    analysis: &'a AnalyticsQuery,
    columns: &'a [ColumnSpec],
) -> impl Iterator<Item = WidgetOption> + 'a {
    analysis
        .aggregates
        .iter()
        .filter(|a| aggregate_is_numeric(a, columns))
        .map(|aggregate| {
            let label = aggregate_expression(aggregate);
            let (kind, title) = if analysis.group_by.is_empty() {
                (DashboardWidgetKind::Metric, label.clone())
            } else {
                (
                    DashboardWidgetKind::Chart,
                    format!("{} · {}", label, analysis.group_by.join(" · ")),
                )
            };
            WidgetOption {
                view_id: String::new(),
                title,
                analytics: Some(Box::new(analysis.clone())),
                kind,
                measure: aggregate.alias.clone(),
                column: String::new(),
                label_column: String::new(),
                value_column: String::new(),
                label,
            }
        })
}

pub fn row_count_option(source: GridQuery) -> WidgetOption {
    let label = t!("dashboards.row_count").to_string();
    let measure = "rows".to_string();
    WidgetOption {
        title: label.clone(),
        label,
        view_id: String::new(),
        kind: DashboardWidgetKind::Metric,
        column: String::new(),
        label_column: String::new(),
        value_column: String::new(),
        analytics: Some(Box::new(AnalyticsQuery {
            source,
            aggregates: vec![Aggregate {
                function: AggregateFn::Count,
                column: String::new(),
                alias: measure.clone(),
            }],
            ..Default::default()
        })),
        measure,
    }
}

/// Metric and chart options for the columns of a widget SQL result.
///
/// Numeric columns become metric cards; every numeric column also becomes one
/// chart option with the first text column as the label. The SQL itself defines
/// aggregation and ordering, so these widgets read the result rows as-is.
pub fn sql_widget_options(columns: &[ColumnSpec]) -> Vec<WidgetOption> {
    let numeric = columns
        .iter()
        .filter(|column| numeric_type(&column.duck_type))
        .collect::<Vec<_>>();
    let text = columns
        .iter()
        .filter(|column| !numeric_type(&column.duck_type))
        .collect::<Vec<_>>();
    let mut options = Vec::new();
    for column in &numeric {
        options.push(WidgetOption {
            view_id: String::new(),
            title: column.name.clone(),
            analytics: None,
            kind: DashboardWidgetKind::Metric,
            measure: String::new(),
            column: column.name.clone(),
            label_column: String::new(),
            value_column: String::new(),
            label: column.name.clone(),
        });
    }
    for value in numeric {
        let labels = if text.is_empty() {
            columns
                .iter()
                .filter(|column| column.name != value.name)
                .collect::<Vec<_>>()
        } else {
            text.clone()
        };
        for label in labels {
            if label.name == value.name {
                continue;
            }
            options.push(WidgetOption {
                view_id: String::new(),
                title: format!("{} → {}", label.name, value.name),
                analytics: None,
                kind: DashboardWidgetKind::Chart,
                measure: String::new(),
                column: String::new(),
                label_column: label.name.clone(),
                value_column: value.name.clone(),
                label: format!("{} → {}", label.name, value.name),
            });
        }
    }
    options
}

pub fn unique_title(base: &str, taken: impl Fn(&str) -> bool) -> String {
    for number in 1.. {
        let suffix = if number == 1 {
            String::new()
        } else {
            format!(" · {number}")
        };
        let prefix: String = base
            .trim()
            .chars()
            .take(200 - suffix.chars().count())
            .collect();
        let candidate = format!("{}{suffix}", prefix.trim_end());
        if !taken(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

pub fn widget_options(
    views: &ViewStore,
    dataset: &str,
    columns: &[ColumnSpec],
) -> Vec<WidgetOption> {
    let mut options = Vec::new();
    for view in &views.views {
        let Some(SavedViewDetails::Dataset {
            dataset_id,
            columns: saved_columns,
            analytics,
            ..
        }) = views.details(&view.id)
        else {
            continue;
        };
        if !dataset_id.eq_ignore_ascii_case(dataset) {
            continue;
        }
        let selected = apply_columns(columns, &saved_columns);
        let analytics = match analytics {
            Some(analytics) => match prune_analytics(&analytics, &selected) {
                Some(analytics) => Some(analytics),
                None => continue,
            },
            None => None,
        };
        let Some(analytics) = analytics else {
            options.push(WidgetOption {
                view_id: view.id.clone(),
                title: view.title.clone(),
                analytics: None,
                kind: DashboardWidgetKind::Metric,
                measure: String::new(),
                column: String::new(),
                label_column: String::new(),
                value_column: String::new(),
                label: format!("{} · {}", view.title, t!("dashboards.rows")),
            });
            continue;
        };
        let kind = if analytics.group_by.is_empty() {
            DashboardWidgetKind::Metric
        } else {
            DashboardWidgetKind::Chart
        };
        for aggregate in &analytics.aggregates {
            if aggregate_is_numeric(aggregate, columns) {
                options.push(WidgetOption {
                    view_id: view.id.clone(),
                    title: view.title.clone(),
                    analytics: None,
                    kind,
                    measure: aggregate.alias.clone(),
                    column: String::new(),
                    label_column: String::new(),
                    value_column: String::new(),
                    label: format!("{} · {}", view.title, aggregate_expression(aggregate)),
                });
            }
        }
    }
    options
}

/// SQL that reproduces the source of a widget that is not stored as SQL.
///
/// The SQL panel uses it to turn a pinned analysis or a saved view into an
/// editable SQL widget without retyping the query. Dashboard-wide filters are
/// not inlined: SQL widgets receive them after execution, as on every refresh.
pub fn widget_source_sql(
    board: &Dashboard,
    dataset_columns: &[ColumnSpec],
    widget: &DashboardWidget,
    views: &ViewStore,
) -> Option<String> {
    if let Some(sql) = widget
        .sql
        .as_deref()
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
    {
        return Some(sql.to_string());
    }
    if let Some(analytics) = widget.analytics.as_deref() {
        return analytics_sql(&board.dataset, dataset_columns, analytics).ok();
    }
    let Some(SavedViewDetails::Dataset {
        dataset_id,
        columns: saved_columns,
        query,
        analytics,
        ..
    }) = views.details(&widget.view)
    else {
        return None;
    };
    if !dataset_id.eq_ignore_ascii_case(&board.dataset) {
        return None;
    }
    let selected = apply_columns(dataset_columns, &saved_columns);
    let source = analysis_source(&prune_query(&query, &selected));
    if let Some(analytics) = analytics {
        let mut analytics = prune_analytics(&analytics, &selected)?;
        analytics.source = source;
        return analytics_sql(&board.dataset, dataset_columns, &analytics).ok();
    }
    let count = AnalyticsQuery {
        source,
        aggregates: vec![Aggregate {
            function: AggregateFn::Count,
            column: String::new(),
            alias: "count".into(),
        }],
        ..Default::default()
    };
    analytics_sql(&board.dataset, dataset_columns, &count).ok()
}

/// Picks the metric or chart for a checked SQL result that best preserves the
/// widget's current binding. Falls back to the same kind and then to the first
/// available option.
pub fn default_sql_widget_option(
    options: &[WidgetOption],
    preferred: Option<&WidgetOption>,
    kind: DashboardWidgetKind,
) -> Option<WidgetOption> {
    if let Some(preferred) = preferred
        && let Some(option) = options.iter().find(|option| {
            option.kind == preferred.kind
                && option.column.eq_ignore_ascii_case(preferred.column.trim())
                && option
                    .label_column
                    .eq_ignore_ascii_case(preferred.label_column.trim())
                && option
                    .value_column
                    .eq_ignore_ascii_case(preferred.value_column.trim())
        })
    {
        return Some(option.clone());
    }
    options
        .iter()
        .find(|option| option.kind == kind)
        .or_else(|| options.first())
        .cloned()
}

fn group_integer(text: &str) -> String {
    let (sign, digits) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_ascii_digit()) {
        return text.to_string();
    }
    let mut out = String::new();
    for (index, ch) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    let out = out.chars().rev().collect::<String>();
    format!("{sign}{out}")
}

pub fn format_metric_value(value: Option<&str>, is_null: bool) -> String {
    let Some(value) = value.filter(|_| !is_null) else {
        return "—".into();
    };
    let value = value.trim();
    if let Ok(number) = value.parse::<f64>()
        && !value.chars().all(|ch| ch.is_ascii_digit() || ch == '-')
    {
        if number.is_finite() {
            return format!("{number:.2}");
        }
        return value.to_string();
    }
    group_integer(value)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardStore {
    pub version: u32,
    #[serde(default)]
    pub dashboards: Vec<Dashboard>,
}

impl Default for DashboardStore {
    fn default() -> Self {
        Self {
            version: DASHBOARDS_VERSION,
            dashboards: Vec::new(),
        }
    }
}

impl DashboardStore {
    pub fn path() -> PathBuf {
        Settings::data_dir().join("dashboards.json")
    }

    /// Loads dashboards. A missing file is empty; an unknown version or broken
    /// JSON is reported and ignored rather than overwritten.
    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &std::path::Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(store) if store.version <= DASHBOARDS_VERSION => store,
            Ok(store) => {
                tracing::warn!(
                    "dashboards file version {} is newer than {DASHBOARDS_VERSION}; ignoring {}",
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
    /// half-written `dashboards.json`.
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        let Some(parent) = path.parent() else {
            return Err("no data directory".into());
        };
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        crate::atomic::write_atomic(path, text.as_bytes()).map_err(|error| error.to_string())
    }

    pub fn list(&self, offset: usize, limit: usize) -> DashboardPage {
        let total = self.dashboards.len();
        let dashboards = self
            .dashboards
            .iter()
            .skip(offset)
            .take(limit)
            .map(|dashboard| DashboardSummary {
                dashboard_id: dashboard.id.clone(),
                title: dashboard.title.clone(),
                dataset_id: dashboard.dataset.clone(),
                widget_count: dashboard.widgets.len(),
                filter_count: dashboard.filters.len(),
                sources: ["analytics", "view", "sql"]
                    .into_iter()
                    .filter(|source| {
                        dashboard.widgets.iter().any(|w| match *source {
                            "analytics" => w.analytics.is_some(),
                            "view" => !w.view.is_empty(),
                            _ => w.sql.is_some(),
                        })
                    })
                    .map(String::from)
                    .collect(),
                available: true,
            })
            .collect::<Vec<_>>();
        let end = offset.saturating_add(dashboards.len());
        DashboardPage {
            dashboards,
            total,
            next_offset: (end < total).then_some(end),
        }
    }

    pub fn details(&self, dashboard_id: &str) -> Option<DashboardDetails> {
        self.dashboards
            .iter()
            .find(|dashboard| dashboard.id == dashboard_id)
            .map(Dashboard::details)
    }

    pub fn get(&self, dashboard_id: &str) -> Option<&Dashboard> {
        self.dashboards
            .iter()
            .find(|dashboard| dashboard.id == dashboard_id)
    }

    pub fn get_mut(&mut self, dashboard_id: &str) -> Option<&mut Dashboard> {
        self.dashboards
            .iter_mut()
            .find(|dashboard| dashboard.id == dashboard_id)
    }

    pub fn insert(&mut self, dashboard: Dashboard) {
        self.dashboards.push(dashboard);
    }

    pub fn remove(&mut self, dashboard_id: &str) -> bool {
        let before = self.dashboards.len();
        self.dashboards
            .retain(|dashboard| dashboard.id != dashboard_id);
        self.dashboards.len() != before
    }

    pub fn for_dataset<'a>(&'a self, dataset: &'a str) -> impl Iterator<Item = &'a Dashboard> {
        self.dashboards
            .iter()
            .filter(move |dashboard| dashboard.dataset == dataset)
    }

    pub fn draft(&self, dataset: &str, title: &str) -> Dashboard {
        let base = if title.trim().is_empty() {
            dataset
        } else {
            title
        };
        Dashboard {
            id: new_dashboard_id(&self.dashboards),
            title: unique_title(base, |candidate| self.title_taken(candidate, None)),
            dataset: dataset.to_string(),
            columns: 2,
            filters: Vec::new(),
            widgets: Vec::new(),
        }
    }

    pub fn title_taken(&self, title: &str, except: Option<&str>) -> bool {
        self.dashboards.iter().any(|dashboard| {
            Some(dashboard.id.as_str()) != except
                && dashboard.title.to_lowercase() == title.to_lowercase()
        })
    }
}

/// New identifier unique among existing dashboards.
pub fn new_dashboard_id(existing: &[Dashboard]) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let taken = |candidate: &str| existing.iter().any(|dashboard| dashboard.id == candidate);
    for suffix in 0..10_000 {
        let candidate = if suffix == 0 {
            format!("dash_{stamp}")
        } else {
            format!("dash_{stamp}_{suffix}")
        };
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("dash_{stamp}_x")
}

pub use csvx_service::new_widget_id;

#[cfg(test)]
mod tests {
    use csvx_engine::analytics::{Aggregate, AggregateFn, AnalyticsQuery};
    use csvx_engine::{Filter, FilterOp, GridQuery};
    use csvx_service::{DashboardWidget, DashboardWidgetKind};

    use super::*;
    use crate::views::{SavedView, SavedViewKind};

    fn sample() -> Dashboard {
        Dashboard {
            id: "dash_1".into(),
            title: "Sales".into(),
            dataset: "ds_sales".into(),
            columns: 2,
            filters: vec![Filter {
                column: "amount".into(),
                op: FilterOp::Gte,
                value: "1000".into(),
            }],
            widgets: vec![DashboardWidget {
                id: "widget_1".into(),
                analytics: None,
                kind: DashboardWidgetKind::Metric,
                title: "Revenue".into(),
                view: "view_1".into(),
                measure: "sum_amount".into(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: Default::default(),
                layout: None,
            }],
        }
    }

    #[test]
    fn dashboards_round_trip_and_page() {
        let mut store = DashboardStore::default();
        store.insert(sample());
        let text = serde_json::to_string(&store).expect("json");
        assert!(text.contains("\"kind\":\"metric\""));
        let parsed: DashboardStore = serde_json::from_str(&text).expect("parse");
        assert_eq!(parsed.dashboards, store.dashboards);
        let page = parsed.list(0, 1);
        assert_eq!(page.total, 1);
        assert_eq!(page.dashboards[0].widget_count, 1);
        assert_eq!(page.dashboards[0].dataset_id, "ds_sales");
        assert_eq!(page.next_offset, None);
        assert!(parsed.details("dash_1").is_some());
        assert!(parsed.details("missing").is_none());
    }

    #[test]
    fn store_writes_atomically_and_rejects_unknown_versions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("dashboards.json");
        let mut store = DashboardStore::default();
        store.insert(sample());
        store.save_to(&path).expect("save");
        assert!(path.exists());
        assert!(!dir.path().join("dashboards.json.tmp").exists());
        assert_eq!(
            DashboardStore::load_from(&path).dashboards,
            store.dashboards
        );

        std::fs::write(&path, r#"{"version": 99, "dashboards": []}"#).expect("write");
        let newer = DashboardStore::load_from(&path);
        assert!(newer.dashboards.is_empty());
        assert!(std::fs::read_to_string(&path).expect("file").contains("99"));
    }

    #[test]
    fn ids_and_titles_do_not_collide() {
        let mut store = DashboardStore::default();
        store.insert(sample());
        assert!(store.title_taken("sales", None));
        assert!(!store.title_taken("sales", Some("dash_1")));
        let id = new_dashboard_id(&store.dashboards);
        assert!(id.starts_with("dash_"));
        assert_ne!(id, "dash_1");
        let widget = new_widget_id(&store.dashboards[0].widgets);
        assert!(widget.starts_with("widget_"));
        assert_ne!(widget, "widget_1");
        assert!(store.remove("dash_1"));
        assert!(store.dashboards.is_empty());
    }

    #[test]
    fn drafts_are_lazy_and_titles_stay_unique_at_the_character_limit() {
        let mut store = DashboardStore::default();
        let name = "Я".repeat(200);
        let draft = store.draft("sales", &name);
        assert_eq!(store.list(0, 10).total, 0);
        store.insert(draft);
        let second = store.draft("sales", &name.to_lowercase());
        assert_eq!(second.title.chars().count(), 200);
        assert!(second.title.ends_with(" · 2"));
        assert_eq!(store.for_dataset("other").count(), 0);
    }

    #[test]
    fn pinned_widget_round_trips_alongside_an_existing_view() {
        let mut dashboard = sample();
        let option = row_count_option(GridQuery {
            search: "north".into(),
            ..Default::default()
        });
        let same = option.clone();
        assert!(!same.already_pinned(&dashboard));
        dashboard.widgets.push(DashboardWidget {
            id: "widget_2".into(),
            kind: option.kind,
            title: option.title,
            view: option.view_id,
            analytics: option.analytics,
            measure: option.measure,
            sql: None,
            column: option.column,
            label: option.label_column,
            value: option.value_column,
            chart: Default::default(),
            layout: None,
        });
        assert!(same.already_pinned(&dashboard));
        assert!(!row_count_option(GridQuery::default()).already_pinned(&dashboard));
        let value = serde_json::to_value(&dashboard).expect("json");
        assert!(value["widgets"][0].get("analytics").is_none());
        assert!(value["widgets"][1].get("view").is_none());
        let restored: Dashboard = serde_json::from_value(value).expect("both source types");
        assert_eq!(dashboard, restored);
        assert_eq!(
            restored.details().widgets[1]
                .analytics
                .as_ref()
                .unwrap()
                .source
                .search,
            "north"
        );
    }

    #[test]
    fn layouts_flow_in_order_and_keep_saved_placements() {
        let mut dashboard = sample();
        dashboard.columns = 2;
        for index in 2..=5 {
            dashboard.widgets.push(DashboardWidget {
                id: format!("widget_{index}"),
                kind: DashboardWidgetKind::Metric,
                title: format!("Widget {index}"),
                view: format!("view_{index}"),
                analytics: None,
                measure: "sum_amount".into(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: Default::default(),
                layout: None,
            });
        }
        let flow = widget_layouts(&dashboard);
        assert_eq!((flow[0].col, flow[0].row), (0, 0));
        assert_eq!((flow[1].col, flow[1].row), (1, 0));
        assert_eq!((flow[2].col, flow[2].row), (0, 2));
        assert_eq!((flow[3].col, flow[3].row), (1, 2));

        dashboard.columns = 3;
        dashboard.widgets[0].layout = Some(DashboardWidgetLayout {
            col: 2,
            row: 1,
            col_span: 1,
            row_span: 4,
        });
        dashboard.widgets[1].layout = Some(DashboardWidgetLayout {
            col: 1,
            row: 0,
            col_span: 1,
            row_span: 2,
        });
        let placed = widget_layouts(&dashboard);
        assert_eq!(placed[0], dashboard.widgets[0].layout.unwrap());
        assert_eq!(placed[1], dashboard.widgets[1].layout.unwrap());
        // Unarranged cards fill free cells without overlapping placed ones.
        assert_eq!((placed[2].col, placed[2].row), (0, 0));
        for (index, layout) in placed.iter().enumerate().skip(2) {
            for other in &placed[2..index.min(placed.len())] {
                assert!(!layouts_overlap(layout, other));
            }
        }
    }

    #[test]
    fn a_single_unplaced_widget_uses_one_grid_column() {
        let mut dashboard = sample();
        for columns in [1u8, 2, 3] {
            dashboard.columns = columns;
            let layouts = widget_layouts(&dashboard);
            assert_eq!(layouts.len(), 1);
            assert_eq!((layouts[0].col, layouts[0].row), (0, 0));
            assert_eq!(layouts[0].col_span, 1);
            assert_eq!(layouts[0].row_span, DEFAULT_WIDGET_ROW_SPAN);
        }
    }

    #[test]
    fn sql_editing_starts_from_a_pinned_analysis() {
        let columns = [
            ColumnSpec {
                name: "Date".into(),
                duck_type: "TIMESTAMP".into(),
            },
            ColumnSpec {
                name: "External user id".into(),
                duck_type: "VARCHAR".into(),
            },
        ];
        let mut dashboard = sample();
        dashboard.dataset = "ds_advent".into();
        dashboard.widgets[0].view.clear();
        dashboard.widgets[0].analytics = Some(Box::new(AnalyticsQuery {
            group_by: vec!["Date".into()],
            aggregates: vec![Aggregate {
                function: AggregateFn::Count,
                column: String::new(),
                alias: "count".into(),
            }],
            ..Default::default()
        }));
        dashboard.widgets[0].measure = "count".into();
        let views = ViewStore::default();
        let sql = widget_source_sql(&dashboard, &columns, &dashboard.widgets[0], &views)
            .expect("pinned analysis SQL");
        assert!(sql.starts_with("SELECT \"Date\", COUNT(*) AS \"count\" FROM \"ds_advent\""));
        assert!(sql.contains("GROUP BY \"Date\""));

        // Shared dashboard filters stay in the dashboard layer for SQL widgets.
        dashboard.filters.push(Filter {
            column: "Date".into(),
            op: FilterOp::Gte,
            value: "2026-10-01".into(),
        });
        let sql = widget_source_sql(&dashboard, &columns, &dashboard.widgets[0], &views)
            .expect("pinned analysis SQL");
        assert!(!sql.contains("2026-10-01"));
    }

    #[test]
    fn sql_editing_reads_a_saved_view_query_and_analysis() {
        let columns = [
            ColumnSpec {
                name: "name".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "amount".into(),
                duck_type: "DOUBLE".into(),
            },
        ];
        let mut views = ViewStore::default();
        views.views.push(SavedView {
            id: "view_1".into(),
            title: "By name".into(),
            kind: SavedViewKind::Dataset {
                dataset: "ds_sales".into(),
                columns: vec!["name".into(), "amount".into()],
                query: GridQuery {
                    filters: vec![Filter {
                        column: "amount".into(),
                        op: FilterOp::Gte,
                        value: "1000".into(),
                    }],
                    ..Default::default()
                },
                analytics: Some(Box::new(AnalyticsQuery {
                    group_by: vec!["name".into()],
                    aggregates: vec![Aggregate {
                        function: AggregateFn::Sum,
                        column: "amount".into(),
                        alias: "sum_amount".into(),
                    }],
                    ..Default::default()
                })),
            },
        });
        let mut dashboard = sample();
        dashboard.widgets[0].kind = DashboardWidgetKind::Chart;
        let sql = widget_source_sql(&dashboard, &columns, &dashboard.widgets[0], &views)
            .expect("saved view SQL");
        assert!(sql.contains("SUM(\"amount\") AS \"sum_amount\""));
        assert!(sql.contains("WHERE \"amount\" >= CAST('1000' AS DOUBLE)"));

        views.views[0].kind = SavedViewKind::Dataset {
            dataset: "ds_sales".into(),
            columns: vec!["name".into(), "amount".into()],
            query: GridQuery {
                filters: vec![Filter {
                    column: "name".into(),
                    op: FilterOp::Contains,
                    value: "AC".into(),
                }],
                ..Default::default()
            },
            analytics: None,
        };
        let count = widget_source_sql(&dashboard, &columns, &dashboard.widgets[0], &views)
            .expect("row count SQL");
        assert!(count.starts_with("SELECT COUNT(*) AS \"count\" FROM \"ds_sales\""));
        assert!(count.contains("ILIKE '%AC%'"));
    }

    #[test]
    fn sql_save_keeps_a_fitting_binding_and_falls_back_to_the_widget_kind() {
        let columns = [
            ColumnSpec {
                name: "label".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "total".into(),
                duck_type: "DOUBLE".into(),
            },
            ColumnSpec {
                name: "other".into(),
                duck_type: "DOUBLE".into(),
            },
        ];
        let options = sql_widget_options(&columns);
        let preferred = WidgetOption {
            view_id: String::new(),
            title: String::new(),
            analytics: None,
            kind: DashboardWidgetKind::Chart,
            measure: String::new(),
            column: String::new(),
            label_column: "label".into(),
            value_column: "total".into(),
            label: String::new(),
        };
        let picked =
            default_sql_widget_option(&options, Some(&preferred), DashboardWidgetKind::Metric)
                .expect("chart option");
        assert_eq!(picked.kind, DashboardWidgetKind::Chart);
        assert_eq!(picked.value_column, "total");

        let stale = WidgetOption {
            value_column: "gone".into(),
            ..preferred
        };
        let picked = default_sql_widget_option(&options, Some(&stale), DashboardWidgetKind::Metric)
            .expect("metric option");
        assert_eq!(picked.kind, DashboardWidgetKind::Metric);
        assert_eq!(picked.column, "total");
    }

    #[test]
    fn metrics_keep_integers_and_round_fractions() {
        assert_eq!(format_metric_value(Some("1250"), false), "1 250");
        assert_eq!(format_metric_value(Some("-1000"), false), "-1 000");
        assert_eq!(format_metric_value(Some("2230.5"), false), "2230.50");
        assert_eq!(format_metric_value(Some("0"), false), "0");
        assert_eq!(format_metric_value(None, true), "—");
        assert_eq!(format_metric_value(Some("1"), true), "—");
    }

    #[test]
    fn sql_widget_options_use_direct_columns() {
        let columns = vec![
            ColumnSpec {
                name: "label".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "total".into(),
                duck_type: "DOUBLE".into(),
            },
        ];
        let options = sql_widget_options(&columns);
        assert!(options.iter().any(|option| {
            option.kind == DashboardWidgetKind::Metric && option.column == "total"
        }));
        assert!(options.iter().any(|option| {
            option.kind == DashboardWidgetKind::Chart
                && option.label_column == "label"
                && option.value_column == "total"
        }));
    }

    #[test]
    fn pin_uses_first_numeric_measure_and_freezes_the_executed_query() {
        let columns = [
            ColumnSpec {
                name: "name".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "amount".into(),
                duck_type: "DOUBLE".into(),
            },
        ];
        let mut query = AnalyticsQuery {
            aggregates: vec![
                Aggregate {
                    function: AggregateFn::Min,
                    column: "name".into(),
                    alias: "first_name".into(),
                },
                Aggregate {
                    function: AggregateFn::Sum,
                    column: "amount".into(),
                    alias: "total".into(),
                },
            ],
            ..Default::default()
        };
        let metric = pinned_options(&query, &columns).next().expect("metric");
        assert_eq!(metric.kind, DashboardWidgetKind::Metric);
        assert_eq!(metric.measure, "total");
        query.group_by.push("name".into());
        let chart = pinned_options(&query, &columns).next().expect("chart");
        assert_eq!(chart.kind, DashboardWidgetKind::Chart);
        assert_eq!(chart.title, "SUM(amount) · name");
        assert!(metric.analytics.unwrap().group_by.is_empty());
        query.aggregates.pop();
        assert!(pinned_options(&query, &columns).next().is_none());
    }

    #[test]
    fn widget_options_follow_the_saved_analysis_shape() {
        let columns = vec![
            ColumnSpec {
                name: "name".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "amount".into(),
                duck_type: "DOUBLE".into(),
            },
        ];
        let mut store = ViewStore::default();
        store.views.push(SavedView {
            id: "view_total".into(),
            title: "Total".into(),
            kind: SavedViewKind::Dataset {
                dataset: "ds_sales".into(),
                columns: Vec::new(),
                query: GridQuery::default(),
                analytics: Some(Box::new(AnalyticsQuery {
                    group_by: Vec::new(),
                    aggregates: vec![Aggregate {
                        function: AggregateFn::Sum,
                        column: "amount".into(),
                        alias: "sum_amount".into(),
                    }],
                    ..AnalyticsQuery::default()
                })),
            },
        });
        store.views.push(SavedView {
            id: "view_grouped".into(),
            title: "By name".into(),
            kind: SavedViewKind::Dataset {
                dataset: "ds_sales".into(),
                columns: Vec::new(),
                query: GridQuery::default(),
                analytics: Some(Box::new(AnalyticsQuery {
                    group_by: vec!["name".into()],
                    aggregates: vec![Aggregate {
                        function: AggregateFn::Sum,
                        column: "amount".into(),
                        alias: "sum_amount".into(),
                    }],
                    ..AnalyticsQuery::default()
                })),
            },
        });
        store.views.push(SavedView {
            id: "view_sql".into(),
            title: "SQL".into(),
            kind: SavedViewKind::Sql {
                sql: "SELECT 1".into(),
            },
        });

        let options = widget_options(&store, "ds_sales", &columns);
        assert_eq!(options.len(), 2);
        assert!(options.iter().any(|option| {
            option.kind == DashboardWidgetKind::Metric && option.measure == "sum_amount"
        }));
        assert!(options.iter().any(|option| {
            option.kind == DashboardWidgetKind::Chart && option.measure == "sum_amount"
        }));
        assert!(options.iter().all(|option| option.view_id != "view_sql"));
    }
}
