//! Saved dashboard configuration and bounded widget execution.
//!
//! Dashboards describe one saved dataset and a small grid of metric cards and
//! configurable charts. Widgets pin an analysis, link to a saved view, or run
//! their own read-only SQL; execution reuses the same filter, column and
//! analysis rules as the UI and never registers results in the shared Result
//! Store.

use std::collections::HashMap;

use csvx_engine::analytics::{AnalyticsQuery, analytics_sql};
use csvx_engine::sql::numeric_type;
use csvx_engine::{ColumnSpec, Filter, GridQuery};
use serde::{Deserialize, Serialize};

use crate::query::{first_keyword, has_multiple_statements};
use crate::views::{
    SavedViewDetails, analysis_source, apply_columns, prune_analytics, prune_query,
};
use crate::{QueryService, ServiceError};

/// Maximum widgets in one dashboard. The grid and refresh cost stay bounded.
pub const MAX_DASHBOARD_WIDGETS: usize = 12;
pub const DEFAULT_DASHBOARD_CHART_POINTS: u32 = 12;
pub const MAX_DASHBOARD_CHART_POINTS: u32 = 100;
pub const MAX_DASHBOARD_CHART_SERIES: usize = 5;
/// SQL widgets materialize at most this many rows before reading a card.
pub const MAX_WIDGET_SQL_ROWS: u64 = 1_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardChartKind {
    #[default]
    HorizontalBar,
    VerticalBar,
    StackedPercent,
    Line,
    Pie,
}

impl DashboardChartKind {
    pub fn supports_multiple_series(self) -> bool {
        matches!(self, Self::Line | Self::StackedPercent)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DashboardChart {
    pub kind: DashboardChartKind,
    pub limit: u32,
    /// Extra numeric SQL columns or aggregate aliases, after the primary value.
    pub extra_series: Vec<String>,
}

impl Default for DashboardChart {
    fn default() -> Self {
        Self {
            kind: DashboardChartKind::default(),
            limit: DEFAULT_DASHBOARD_CHART_POINTS,
            extra_series: Vec::new(),
        }
    }
}

impl DashboardChart {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn point_limit(&self) -> u32 {
        self.limit.clamp(1, MAX_DASHBOARD_CHART_POINTS)
    }

    fn series<'a>(&'a self, primary: &'a str) -> impl Iterator<Item = &'a str> {
        std::iter::once(primary).chain(
            self.extra_series
                .iter()
                .take(if self.kind.supports_multiple_series() {
                    MAX_DASHBOARD_CHART_SERIES - 1
                } else {
                    0
                })
                .map(String::as_str),
        )
    }
}

fn default_columns() -> u8 {
    2
}

fn default_widget_col_span() -> usize {
    1
}

fn default_widget_row_span() -> usize {
    2
}

/// Placement of one widget in the dashboard grid, in zero-based cells.
///
/// Columns belong to the dashboard's 1–3 column grid; a widget may span
/// several columns and rows. Stored next to the widget so the order of the
/// list stays meaningful even after cards are dragged or resized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardWidgetLayout {
    #[serde(default)]
    pub col: usize,
    #[serde(default)]
    pub row: usize,
    #[serde(default = "default_widget_col_span")]
    pub col_span: usize,
    #[serde(default = "default_widget_row_span")]
    pub row_span: usize,
}

impl Default for DashboardWidgetLayout {
    fn default() -> Self {
        Self {
            col: 0,
            row: 0,
            col_span: default_widget_col_span(),
            row_span: default_widget_row_span(),
        }
    }
}

impl DashboardWidgetLayout {
    /// Clamp the placement to a grid of `columns` columns. Rows and spans keep
    /// at least one cell.
    pub fn clamped(self, columns: usize) -> Self {
        let columns = columns.max(1);
        let col_span = self.col_span.clamp(1, columns);
        let row_span = self.row_span.max(1);
        let col = if self.col.saturating_add(col_span) > columns {
            columns - col_span
        } else {
            self.col
        };
        Self {
            col,
            row: self.row,
            col_span,
            row_span,
        }
    }
}

/// Stored dashboard configuration in `dashboards.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dashboard {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub dataset: String,
    #[serde(default = "default_columns")]
    pub columns: u8,
    #[serde(default)]
    pub filters: Vec<Filter>,
    #[serde(default)]
    pub widgets: Vec<DashboardWidget>,
}

impl Dashboard {
    pub fn effective_columns(&self) -> u8 {
        self.columns.clamp(1, 3)
    }

    pub fn details(&self) -> DashboardDetails {
        DashboardDetails {
            dashboard_id: self.id.clone(),
            title: self.title.clone(),
            dataset_id: self.dataset.clone(),
            columns: self.effective_columns(),
            filters: self.filters.clone(),
            widgets: self
                .widgets
                .iter()
                .map(|widget| DashboardWidgetDetails {
                    widget_id: widget.id.clone(),
                    kind: widget.kind,
                    title: widget.title.clone(),
                    view_id: widget.view.clone(),
                    analytics: widget.analytics.clone(),
                    measure: widget.measure.clone(),
                    sql: widget.sql.clone(),
                    column: widget.column.clone(),
                    label: widget.label.clone(),
                    value: widget.value.clone(),
                    chart: widget.chart.clone(),
                    layout: widget.layout,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardWidget {
    pub id: String,
    pub kind: DashboardWidgetKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub view: String,
    /// Executed definition including its own filters. Mutually exclusive with a saved view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analytics: Option<Box<AnalyticsQuery>>,
    #[serde(default)]
    pub measure: String,
    /// Arbitrary read-only SQL for this widget. Mutually exclusive with a view
    /// and a pinned analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
    /// Metric value column for a SQL widget.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub column: String,
    /// Chart label column for a SQL widget.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Chart value column for a SQL widget.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(default, skip_serializing_if = "DashboardChart::is_default")]
    pub chart: DashboardChart,
    /// Saved grid placement. Missing on old dashboards: the UI lays the cards
    /// out in their list order until the user arranges them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<DashboardWidgetLayout>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardWidgetKind {
    Metric,
    Chart,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardDetails {
    pub dashboard_id: String,
    pub title: String,
    pub dataset_id: String,
    pub columns: u8,
    pub filters: Vec<Filter>,
    pub widgets: Vec<DashboardWidgetDetails>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardWidgetDetails {
    pub widget_id: String,
    pub kind: DashboardWidgetKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub view_id: String,
    /// Executed definition including its own filters. Mutually exclusive with a saved view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analytics: Option<Box<AnalyticsQuery>>,
    #[serde(default)]
    pub measure: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub column: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub value: String,
    #[serde(default, skip_serializing_if = "DashboardChart::is_default")]
    pub chart: DashboardChart,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<DashboardWidgetLayout>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardSummary {
    pub dashboard_id: String,
    pub title: String,
    pub dataset_id: String,
    pub widget_count: usize,
    pub filter_count: usize,
    pub sources: Vec<String>,
    pub available: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardPage {
    pub dashboards: Vec<DashboardSummary>,
    pub total: usize,
    pub next_offset: Option<usize>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DashboardWidgetInput {
    #[serde(default)]
    pub widget_id: Option<String>,
    pub kind: DashboardWidgetKind,
    pub title: String,
    #[serde(default)]
    pub view_id: Option<String>,
    #[serde(default)]
    pub measure: Option<String>,
    #[serde(default)]
    pub analytics: Option<Box<AnalyticsQuery>>,
    #[serde(default)]
    pub sql: Option<String>,
    #[serde(default)]
    pub column: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub chart: DashboardChart,
    #[serde(default)]
    pub layout: Option<DashboardWidgetLayout>,
}

impl DashboardWidgetInput {
    pub fn into_widget(self, id: String) -> DashboardWidget {
        DashboardWidget {
            id,
            kind: self.kind,
            title: self.title,
            view: self.view_id.unwrap_or_default(),
            analytics: self.analytics,
            measure: self.measure.unwrap_or_default(),
            sql: self
                .sql
                .map(|sql| sql.trim().to_string())
                .filter(|sql| !sql.is_empty()),
            column: self.column.unwrap_or_default(),
            label: self.label.unwrap_or_default(),
            value: self.value.unwrap_or_default(),
            chart: self.chart,
            layout: self.layout,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateDashboardParams {
    pub title: String,
    #[serde(default)]
    pub dataset_id: Option<String>,
    #[serde(default)]
    pub columns: Option<u8>,
    #[serde(default)]
    pub filters: Vec<Filter>,
    #[serde(default)]
    pub widgets: Vec<DashboardWidgetInput>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateDashboardParams {
    pub dashboard_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub columns: Option<u8>,
    #[serde(default)]
    pub filters: Option<Vec<Filter>>,
    #[serde(default)]
    pub widgets: Option<Vec<DashboardWidgetInput>>,
    #[serde(default)]
    pub add_widgets: Vec<DashboardWidgetInput>,
    #[serde(default)]
    pub update_widgets: Vec<crate::dashboard_edit::WidgetPatch>,
    #[serde(default)]
    pub remove_widget_ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteDashboardParams {
    pub dashboard_id: String,
}

/// Configuration plus the resolved source views needed for one execution.
#[derive(Debug, Clone)]
pub struct DashboardExecution {
    pub dashboard: DashboardDetails,
    pub views: HashMap<String, SavedViewDetails>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardData {
    pub dashboard_id: String,
    pub title: String,
    pub dataset_id: String,
    pub filters: Vec<Filter>,
    pub refreshed_at_ms: u64,
    pub widgets: Vec<DashboardWidgetData>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DashboardWidgetData {
    Metric {
        widget_id: String,
        #[serde(flatten)]
        filters: WidgetFilters,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        view_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        measure: String,
        value: Option<String>,
        is_null: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<DashboardWidgetError>,
    },
    Chart {
        widget_id: String,
        #[serde(flatten)]
        filters: WidgetFilters,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        view_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        measure: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        points: Vec<DashboardPoint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<DashboardSeriesData>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stacked: Option<DashboardSeriesData>,
        shown: usize,
        truncated: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<DashboardWidgetError>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardPoint {
    /// Short label drawn on the band axis.
    pub label: String,
    /// Full grouping value used by the tooltip.
    pub full: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardSeriesData {
    pub series: Vec<String>,
    pub points: Vec<DashboardSeriesPoint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DashboardSeriesPoint {
    pub label: String,
    pub full: String,
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardWidgetError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WidgetFilters {
    #[serde(default)]
    pub applied_filters: Vec<Filter>,
    #[serde(default)]
    pub ignored_filters: Vec<Filter>,
}

impl WidgetFilters {
    fn resolve(filters: &[Filter], columns: &[ColumnSpec]) -> Self {
        let (applied_filters, ignored_filters) = filters.iter().cloned().partition(|filter| {
            filter.column.is_empty()
                || columns
                    .iter()
                    .any(|column| column.name.eq_ignore_ascii_case(&filter.column))
        });
        Self {
            applied_filters,
            ignored_filters,
        }
    }
}

impl DashboardWidgetData {
    pub fn filters(&self) -> &WidgetFilters {
        match self {
            Self::Metric { filters, .. } | Self::Chart { filters, .. } => filters,
        }
    }

    pub fn error(&self) -> Option<&DashboardWidgetError> {
        match self {
            Self::Metric { error, .. } | Self::Chart { error, .. } => error.as_ref(),
        }
    }

    pub fn widget_id(&self) -> &str {
        match self {
            Self::Metric { widget_id, .. } | Self::Chart { widget_id, .. } => widget_id,
        }
    }
}

impl QueryService {
    /// Runs every widget of a dashboard through the shared Query Service.
    ///
    /// The dataset is resolved once; a missing dataset is a top-level error.
    /// Missing or stale widgets become per-widget errors so the rest still
    /// produce data.
    pub async fn run_dashboard(
        &self,
        execution: &DashboardExecution,
    ) -> Result<DashboardData, ServiceError> {
        self.execute_dashboard(execution, false).await
    }

    pub(crate) async fn execute_dashboard(
        &self,
        execution: &DashboardExecution,
        validate: bool,
    ) -> Result<DashboardData, ServiceError> {
        let dashboard = &execution.dashboard;
        if dashboard.widgets.len() > MAX_DASHBOARD_WIDGETS {
            return Err(ServiceError::InvalidInput(format!(
                "at most {MAX_DASHBOARD_WIDGETS} widgets"
            )));
        }
        let dataset = self.resolve(&dashboard.dataset_id).await?;
        if validate {
            if !matches!(dataset, crate::query::DatasetRef::Saved { .. }) {
                return Err(ServiceError::InvalidInput(
                    "Choose a saved dataset from list_datasets".into(),
                ));
            }
            crate::dashboard_edit::check_filters(dashboard, dataset.columns())?;
        }
        let columns = dataset.columns().to_vec();
        let mut widgets = Vec::with_capacity(dashboard.widgets.len());
        for widget in &dashboard.widgets {
            widgets.push(self.run_dashboard_widget(&columns, execution, widget).await);
        }
        Ok(DashboardData {
            dashboard_id: dashboard.dashboard_id.clone(),
            title: dashboard.title.clone(),
            dataset_id: dashboard.dataset_id.clone(),
            filters: dashboard.filters.clone(),
            refreshed_at_ms: crate::results::now_ms(),
            widgets,
        })
    }

    /// Reads the columns of a widget SQL without keeping its result.
    pub async fn widget_sql_schema(&self, sql: &str) -> Result<Vec<ColumnSpec>, ServiceError> {
        let sql = normalize_widget_sql(sql)?;
        let wrapped = format!("SELECT * FROM ({sql}) AS csvx_widget_schema LIMIT 1");
        let table = self.engine().materialize_sql(wrapped, 1).await?;
        Ok(table.info.columns.clone())
    }

    async fn sql_widget_data(
        &self,
        dashboard: &DashboardDetails,
        widget: &DashboardWidgetDetails,
    ) -> Result<DashboardWidgetData, WidgetFailure> {
        let sql = widget
            .sql
            .as_deref()
            .ok_or_else(|| WidgetFailure::new("invalid_source", "The SQL widget has no query."))?;
        let sql = normalize_widget_sql(sql).map_err(WidgetFailure::from_service)?;
        let direct = !widget.column.trim().is_empty()
            || !widget.label.trim().is_empty()
            || !widget.value.trim().is_empty();
        if widget.analytics.is_some() || !widget.view_id.is_empty() || !direct {
            return Err(WidgetFailure::new(
                "invalid_source",
                "A SQL widget needs a column or label/value and cannot also use a view or analysis.",
            ));
        }
        let bounded =
            format!("SELECT * FROM ({sql}) AS csvx_widget_source LIMIT {MAX_WIDGET_SQL_ROWS}");
        let table = self
            .engine()
            .materialize_sql(bounded, MAX_WIDGET_SQL_ROWS)
            .await
            .map_err(|error| WidgetFailure::from_service(error.into()))?;
        let info = table.info.clone();
        let filters = WidgetFilters::resolve(&dashboard.filters, &info.columns);
        let source = GridQuery {
            filters: filters.applied_filters.clone(),
            ..GridQuery::default()
        };
        let missing = |name: &str| {
            WidgetFailure::new(
                "invalid_source",
                format!(
                    "SQL column {name} not found. Available columns: {}",
                    info.columns
                        .iter()
                        .map(|c| c.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        };
        let result = match widget.kind {
            DashboardWidgetKind::Metric => {
                let column = widget.column.trim();
                if column.is_empty() {
                    return Err(WidgetFailure::new(
                        "measure_not_found",
                        "The SQL metric has no column.",
                    ));
                }
                let index = info
                    .columns
                    .iter()
                    .position(|entry| entry.name.eq_ignore_ascii_case(column))
                    .ok_or_else(|| missing(column))?;
                let page = self
                    .engine()
                    .page_query(info.name.clone(), info.columns.clone(), source, 0, 1)
                    .await
                    .map_err(|error| WidgetFailure::from_service(error.into()))?;
                let value = page
                    .rows
                    .first()
                    .and_then(|row| row.get(index).cloned())
                    .flatten();
                let is_null = value.is_none();
                Ok(DashboardWidgetData::Metric {
                    widget_id: widget.widget_id.clone(),
                    filters,
                    title: widget.title.clone(),
                    view_id: String::new(),
                    measure: widget.measure.clone(),
                    value,
                    is_null,
                    error: None,
                })
            }
            DashboardWidgetKind::Chart => {
                let label = widget.label.trim();
                let value = widget.value.trim();
                if label.is_empty() || value.is_empty() {
                    return Err(WidgetFailure::new(
                        "measure_not_found",
                        "The SQL chart needs label and value columns.",
                    ));
                }
                let label_index = info
                    .columns
                    .iter()
                    .position(|entry| entry.name.eq_ignore_ascii_case(label))
                    .ok_or_else(|| missing(label))?;
                let values = widget
                    .chart
                    .series(value)
                    .map(|name| {
                        info.columns
                            .iter()
                            .position(|entry| entry.name.eq_ignore_ascii_case(name))
                            .ok_or_else(|| missing(name))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                check_chart_values(&info.columns, &values)?;
                let page = self
                    .engine()
                    .page_query(
                        info.name.clone(),
                        info.columns.clone(),
                        source,
                        0,
                        widget.chart.point_limit() + 1,
                    )
                    .await
                    .map_err(|error| WidgetFailure::from_service(error.into()))?;
                widget.chart_data(
                    &info.columns,
                    &page.rows,
                    label_index..label_index + 1,
                    &values,
                    filters,
                )
            }
        };
        drop(table);
        result
    }

    /// Runs one widget against a dataset schema already loaded by the caller.
    ///
    /// The UI uses this to paint cards as they finish. All failures, including
    /// a missing source view, are reported inside the returned widget.
    pub async fn run_dashboard_widget(
        &self,
        dataset_columns: &[ColumnSpec],
        execution: &DashboardExecution,
        widget: &DashboardWidgetDetails,
    ) -> DashboardWidgetData {
        let result = if widget
            .sql
            .as_deref()
            .is_some_and(|sql| !sql.trim().is_empty())
        {
            self.sql_widget_data(&execution.dashboard, widget).await
        } else {
            self.dashboard_widget_data(dataset_columns, execution, widget)
                .await
        };
        match result {
            Ok(data) => data,
            Err(failure) => error_widget(widget, failure),
        }
    }

    async fn dashboard_widget_data(
        &self,
        dataset_columns: &[ColumnSpec],
        execution: &DashboardExecution,
        widget: &DashboardWidgetDetails,
    ) -> Result<DashboardWidgetData, WidgetFailure> {
        let dashboard = &execution.dashboard;
        if widget
            .sql
            .as_deref()
            .is_some_and(|sql| !sql.trim().is_empty())
        {
            return Err(WidgetFailure::new(
                "invalid_source",
                "A SQL widget must be executed as SQL.",
            ));
        }
        let (mut source, effective) = if let Some(analysis) = widget.analytics.as_deref() {
            if !widget.view_id.is_empty() {
                return Err(WidgetFailure::new(
                    "invalid_source",
                    "Ambiguous widget source.",
                ));
            }
            // Never silently broaden a pinned analysis by dropping missing filters or groups.
            (analysis.source.clone(), Some(analysis.clone()))
        } else {
            let view = execution.views.get(&widget.view_id).ok_or_else(|| {
                WidgetFailure::new(
                    "view_not_found",
                    format!("Saved view {} is missing.", widget.view_id),
                )
            })?;
            let SavedViewDetails::Dataset {
                dataset_id,
                columns,
                query,
                analytics,
                ..
            } = view
            else {
                return Err(WidgetFailure::new(
                    "invalid_source",
                    "The dashboard widget source is not a dataset view.",
                ));
            };
            if !dataset_id.eq_ignore_ascii_case(&dashboard.dataset_id) {
                return Err(WidgetFailure::new(
                    "invalid_source",
                    "The source view belongs to another dataset.",
                ));
            }

            let selected = apply_columns(dataset_columns, columns);
            let effective = analytics
                .as_deref()
                .and_then(|a| prune_analytics(a, &selected));
            if analytics.is_some() && effective.is_none() {
                return Err(WidgetFailure::new(
                    "invalid_source",
                    "The saved analysis no longer has usable columns.",
                ));
            }
            (prune_query(query, &selected), effective)
        };
        let filters = WidgetFilters::resolve(&dashboard.filters, dataset_columns);
        source.filters.extend(filters.applied_filters.clone());
        match widget.kind {
            DashboardWidgetKind::Metric => {
                if widget.measure.trim().is_empty() {
                    if effective.is_some() {
                        return Err(WidgetFailure::new(
                            "measure_not_found",
                            "The metric has no selected measure.",
                        ));
                    }
                    let count = self
                        .count_query(
                            dashboard.dataset_id.clone(),
                            dataset_columns.to_vec(),
                            source,
                        )
                        .await
                        .map_err(WidgetFailure::from_service)?;
                    return Ok(DashboardWidgetData::Metric {
                        widget_id: widget.widget_id.clone(),
                        filters,
                        title: widget.title.clone(),
                        view_id: widget.view_id.clone(),
                        measure: String::new(),
                        value: Some(count.to_string()),
                        is_null: false,
                        error: None,
                    });
                }
                let Some(analytics) = effective else {
                    return Err(WidgetFailure::new(
                        "measure_not_found",
                        "The source view has no saved analysis for this measure.",
                    ));
                };
                if !analytics.group_by.is_empty() {
                    return Err(WidgetFailure::new(
                        "invalid_source",
                        "A metric needs a global aggregate without grouping.",
                    ));
                }
                let measure_index = measure_index(&analytics, &widget.measure)?;
                let mut analytics = analytics;
                analytics.source = analysis_source(&source);
                analytics.limit = Some(1);
                let (_columns, rows) = self
                    .materialize_rows(&dashboard.dataset_id, dataset_columns, &analytics, 1)
                    .await
                    .map_err(WidgetFailure::from_service)?;
                let value = rows
                    .first()
                    .and_then(|row| row.get(measure_index).cloned())
                    .flatten();
                let is_null = value.is_none();
                Ok(DashboardWidgetData::Metric {
                    widget_id: widget.widget_id.clone(),
                    filters,
                    title: widget.title.clone(),
                    view_id: widget.view_id.clone(),
                    measure: widget.measure.clone(),
                    value,
                    is_null,
                    error: None,
                })
            }
            DashboardWidgetKind::Chart => {
                let Some(analytics) = effective else {
                    return Err(WidgetFailure::new(
                        "invalid_source",
                        "The source view has no usable analysis for a chart.",
                    ));
                };
                if analytics.group_by.is_empty() {
                    return Err(WidgetFailure::new(
                        "invalid_source",
                        "A chart needs a grouped analysis.",
                    ));
                }
                if widget.measure.trim().is_empty() {
                    return Err(WidgetFailure::new(
                        "measure_not_found",
                        "The chart has no selected measure.",
                    ));
                }
                let group_count = analytics.group_by.len();
                let values = widget
                    .chart
                    .series(&widget.measure)
                    .map(|name| measure_index(&analytics, name).map(|index| group_count + index))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut analytics = analytics;
                analytics.source = analysis_source(&source);
                let limit = analytics.limit().min(widget.chart.point_limit() + 1);
                analytics.limit = Some(limit);
                let (columns, rows) = self
                    .materialize_rows(&dashboard.dataset_id, dataset_columns, &analytics, limit)
                    .await
                    .map_err(WidgetFailure::from_service)?;
                check_chart_values(&columns, &values)?;
                widget.chart_data(&columns, &rows, 0..group_count, &values, filters)
            }
        }
    }

    async fn materialize_rows(
        &self,
        dataset_id: &str,
        dataset_columns: &[ColumnSpec],
        analytics: &AnalyticsQuery,
        max_rows: u32,
    ) -> Result<(Vec<ColumnSpec>, Vec<Vec<Option<String>>>), ServiceError> {
        let sql = analytics_sql(dataset_id, dataset_columns, analytics)?;
        let table = self
            .engine()
            .materialize_sql(sql, u64::from(max_rows))
            .await?;
        let info = table.info.clone();
        let page = self
            .engine()
            .page_query(
                info.name.clone(),
                info.columns.clone(),
                GridQuery::default(),
                0,
                max_rows,
            )
            .await?;
        Ok((info.columns, page.rows))
    }
}

#[derive(Debug)]
struct WidgetFailure {
    code: &'static str,
    message: String,
}

impl WidgetFailure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn from_service(error: ServiceError) -> Self {
        let code = match &error {
            ServiceError::Engine(csvx_engine::EngineError::Cancelled) => "query_cancelled",
            _ => "query_failed",
        };
        Self {
            code,
            message: error.to_string(),
        }
    }
}

fn error_widget(widget: &DashboardWidgetDetails, failure: WidgetFailure) -> DashboardWidgetData {
    let error = Some(DashboardWidgetError {
        code: failure.code.to_string(),
        message: failure.message,
    });
    match widget.kind {
        DashboardWidgetKind::Metric => DashboardWidgetData::Metric {
            widget_id: widget.widget_id.clone(),
            filters: WidgetFilters::default(),
            title: widget.title.clone(),
            view_id: widget.view_id.clone(),
            measure: widget.measure.clone(),
            value: None,
            is_null: false,
            error,
        },
        DashboardWidgetKind::Chart => DashboardWidgetData::Chart {
            widget_id: widget.widget_id.clone(),
            filters: WidgetFilters::default(),
            title: widget.title.clone(),
            view_id: widget.view_id.clone(),
            measure: widget.measure.clone(),
            points: Vec::new(),
            line: None,
            stacked: None,
            shown: 0,
            truncated: false,
            error,
        },
    }
}

fn normalize_widget_sql(sql: &str) -> Result<String, ServiceError> {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        return Err(ServiceError::InvalidInput("widget SQL is empty".into()));
    }
    if !matches!(first_keyword(trimmed).as_deref(), Some("SELECT" | "WITH")) {
        return Err(ServiceError::InvalidInput(
            "widget SQL must be a SELECT or WITH statement".into(),
        ));
    }
    if has_multiple_statements(trimmed) {
        return Err(ServiceError::InvalidInput(
            "multiple SQL statements are not supported".into(),
        ));
    }
    Ok(trimmed.to_string())
}

fn check_chart_values(columns: &[ColumnSpec], indices: &[usize]) -> Result<(), WidgetFailure> {
    for &index in indices {
        if !columns
            .get(index)
            .is_some_and(|c| numeric_type(&c.duck_type))
        {
            return Err(WidgetFailure::new(
                "invalid_source",
                "Chart values must be numeric.",
            ));
        }
    }
    Ok(())
}

impl DashboardWidgetDetails {
    fn chart_data(
        &self,
        columns: &[ColumnSpec],
        rows: &[Vec<Option<String>>],
        labels: std::ops::Range<usize>,
        values: &[usize],
        filters: WidgetFilters,
    ) -> Result<DashboardWidgetData, WidgetFailure> {
        let limit = self.chart.point_limit() as usize;
        let categories = chart_rows(
            rows,
            labels,
            values,
            limit,
            self.chart.kind.supports_multiple_series(),
        );
        let mut points = primary_points(&categories);
        if self.chart.kind == DashboardChartKind::Pie {
            if points.iter().any(|point| point.value < 0.0) {
                return Err(WidgetFailure::new(
                    "pie_negative",
                    "Pie charts require non-negative values.",
                ));
            }
            points.retain(|point| point.value > 0.0);
        }
        if self.chart.kind == DashboardChartKind::StackedPercent
            && categories
                .iter()
                .flat_map(|point| point.values.iter().flatten())
                .any(|&value| value < 0.)
        {
            return Err(WidgetFailure::new(
                "stacked_negative",
                "100% stacked charts require non-negative values.",
            ));
        }
        let shown = if self.chart.kind.supports_multiple_series() {
            categories.len()
        } else {
            points.len()
        };
        let series = || DashboardSeriesData {
            series: values
                .iter()
                .map(|&index| columns[index].name.clone())
                .collect(),
            points: categories,
        };
        let (line, stacked) = match self.chart.kind {
            DashboardChartKind::Line => (Some(series()), None),
            DashboardChartKind::StackedPercent => (None, Some(series())),
            _ => (None, None),
        };
        Ok(DashboardWidgetData::Chart {
            widget_id: self.widget_id.clone(),
            filters,
            title: self.title.clone(),
            view_id: self.view_id.clone(),
            measure: self.measure.clone(),
            shown,
            points,
            line,
            stacked,
            truncated: rows.len() > limit,
            error: None,
        })
    }
}

fn chart_rows(
    rows: &[Vec<Option<String>>],
    labels: std::ops::Range<usize>,
    values: &[usize],
    limit: usize,
    keep_gaps: bool,
) -> Vec<DashboardSeriesPoint> {
    let mut seen = std::collections::HashSet::new();
    let mut points = Vec::new();
    let mut has_values = false;
    for row in rows.iter().take(limit) {
        let values = values
            .iter()
            .map(|&index| {
                row.get(index)?
                    .as_deref()?
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
            })
            .collect::<Vec<_>>();
        let has_value = values.iter().any(Option::is_some);
        has_values |= has_value;
        if !keep_gaps && !has_value {
            continue;
        }
        let full = labels
            .clone()
            .map(|index| row.get(index).and_then(Option::as_deref).unwrap_or("NULL"))
            .collect::<Vec<_>>()
            .join(" · ");
        let base = if full.chars().count() > 24 {
            format!("{}…", full.chars().take(23).collect::<String>())
        } else {
            full.clone()
        };
        let mut label = base.clone();
        let mut suffix = points.len() + 1;
        while !seen.insert(label.clone()) {
            label = format!("{base} #{suffix}");
            suffix += 1;
        }
        points.push(DashboardSeriesPoint {
            label,
            full,
            values,
        });
    }
    if !has_values {
        points.clear();
    }
    points
}

fn primary_points(rows: &[DashboardSeriesPoint]) -> Vec<DashboardPoint> {
    rows.iter()
        .filter_map(|row| {
            Some(DashboardPoint {
                label: row.label.clone(),
                full: row.full.clone(),
                value: row.values.first().copied().flatten()?,
            })
        })
        .collect()
}

fn measure_index(analytics: &AnalyticsQuery, measure: &str) -> Result<usize, WidgetFailure> {
    analytics
        .aggregates
        .iter()
        .position(|aggregate| aggregate.alias.eq_ignore_ascii_case(measure))
        .ok_or_else(|| {
            WidgetFailure::new(
                "measure_not_found",
                format!("Aggregate {measure} is not in the saved analysis."),
            )
        })
}

/// Builds bounded chart points from already materialized rows.
///
/// Labels are joined with `·`, `NULL` and empty text stay visible, long labels
/// are shortened and duplicate shortened labels get a suffix. Non-numeric
/// values are skipped. Any extra row only sets `truncated` in the caller.
pub fn chart_points(
    columns: &[ColumnSpec],
    rows: &[Vec<Option<String>>],
    group_count: usize,
    value_index: usize,
    max_points: usize,
) -> Vec<DashboardPoint> {
    if rows.is_empty() || group_count == 0 || value_index >= columns.len() {
        return Vec::new();
    }
    primary_points(&chart_rows(
        rows,
        0..group_count,
        &[value_index],
        max_points,
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use csvx_engine::analytics::{Aggregate, AggregateFn};

    fn column(name: &str, duck_type: &str) -> ColumnSpec {
        ColumnSpec {
            name: name.into(),
            duck_type: duck_type.into(),
        }
    }

    #[test]
    fn config_maps_to_details_and_clamps_columns() {
        let dashboard = Dashboard {
            id: "dash_1".into(),
            title: "Sales".into(),
            dataset: "ds_sales".into(),
            columns: 9,
            filters: vec![Filter {
                column: "amount".into(),
                op: csvx_engine::FilterOp::Gte,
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
                chart: DashboardChart::default(),
                layout: Some(DashboardWidgetLayout {
                    col: 1,
                    row: 2,
                    col_span: 2,
                    row_span: 3,
                }),
            }],
        };
        let details = dashboard.details();
        assert_eq!(details.columns, 3);
        assert_eq!(details.widgets[0].widget_id, "widget_1");
        assert_eq!(details.widgets[0].view_id, "view_1");
        assert_eq!(
            details.widgets[0].layout,
            Some(DashboardWidgetLayout {
                col: 1,
                row: 2,
                col_span: 2,
                row_span: 3,
            })
        );
        let text = serde_json::to_string(&dashboard).expect("json");
        let parsed: Dashboard = serde_json::from_str(&text).expect("parse");
        assert_eq!(parsed, dashboard);
    }

    #[test]
    fn chart_points_shorten_labels_keep_duplicates_and_skip_bad_values() {
        let columns = vec![column("name", "VARCHAR"), column("total", "DOUBLE")];
        let rows = vec![
            vec![
                Some("A very long category name here".into()),
                Some("2".into()),
            ],
            vec![
                Some("A very long category name here".into()),
                Some("3".into()),
            ],
            vec![None, Some("not a number".into())],
            vec![None, Some("4".into())],
        ];
        let points = chart_points(&columns, &rows, 1, 1, 12);
        assert_eq!(points.len(), 3);
        assert!(points[0].label.ends_with('…'));
        assert_eq!(points[0].full, "A very long category name here");
        assert_ne!(points[0].label, points[1].label);
        assert_eq!(points[2].full, "NULL");
        assert_eq!(points[2].value, 4.0);
    }

    #[test]
    fn measure_must_exist_in_the_saved_analysis() {
        let analytics = AnalyticsQuery {
            aggregates: vec![Aggregate {
                function: AggregateFn::Sum,
                column: "amount".into(),
                alias: "total".into(),
            }],
            ..AnalyticsQuery::default()
        };
        assert_eq!(measure_index(&analytics, "total").expect("measure"), 0);
        assert!(matches!(
            measure_index(&analytics, "missing")
                .expect_err("missing")
                .code,
            "measure_not_found"
        ));
    }
}
