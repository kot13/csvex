//! Prepare an entire edit on the IPC thread. The UI only commits a validated
//! snapshot, and rejects it if the dashboard changed while DuckDB was busy.
use std::collections::{HashMap, HashSet};

use csvx_engine::analytics::{Aggregate, AggregateFn, default_alias};
use csvx_engine::sql::numeric_type;
use csvx_engine::{AnalyticsQuery, ColumnSpec, FilterOp};
use serde::Deserialize;

use crate::{
    CreateDashboardParams, Dashboard, DashboardChart, DashboardData, DashboardDetails,
    DashboardExecution, DashboardWidget, DashboardWidgetInput, DashboardWidgetKind,
    DashboardWidgetLayout, MAX_DASHBOARD_CHART_POINTS, MAX_DASHBOARD_CHART_SERIES,
    MAX_DASHBOARD_WIDGETS, QueryService, ServiceError, TabHost, UpdateDashboardParams,
};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WidgetPatch {
    pub widget_id: String,
    pub title: Option<String>,
    pub kind: Option<DashboardWidgetKind>,
    pub view_id: Option<String>,
    pub analytics: Option<Box<AnalyticsQuery>>,
    pub sql: Option<String>,
    pub measure: Option<String>,
    pub column: Option<String>,
    pub label: Option<String>,
    pub value: Option<String>,
    pub chart: Option<DashboardChart>,
    pub layout: Option<DashboardWidgetLayout>,
}

#[derive(Debug)]
pub struct DashboardCommit {
    pub previous: Option<DashboardDetails>,
    pub dashboard: Dashboard,
}

fn invalid(message: impl Into<String>) -> ServiceError {
    ServiceError::InvalidInput(message.into())
}

fn aggregate_is_numeric(aggregate: &Aggregate, columns: &[ColumnSpec]) -> bool {
    match aggregate.function {
        AggregateFn::Count | AggregateFn::CountDistinct => true,
        AggregateFn::Sum | AggregateFn::Avg | AggregateFn::Min | AggregateFn::Max => columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(aggregate.column.trim()))
            .is_some_and(|column| numeric_type(&column.duck_type)),
    }
}

/// Fills derived aggregate aliases the same way the engine does, so a widget
/// can store a stable measure alias. Explicit aliases and their collisions are
/// left untouched for validation to report.
fn normalize_aggregate_aliases(analytics: &mut AnalyticsQuery) {
    let mut used = analytics
        .group_by
        .iter()
        .map(|name| name.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    for aggregate in &mut analytics.aggregates {
        let explicit = aggregate.alias.trim().to_string();
        let alias = if explicit.is_empty() {
            let base = default_alias(aggregate.function, aggregate.column.trim());
            let mut candidate = base.clone();
            let mut suffix = 2;
            while used
                .iter()
                .any(|name| name == &candidate.to_ascii_lowercase())
            {
                candidate = format!("{base}_{suffix}");
                suffix += 1;
            }
            aggregate.alias = candidate.clone();
            candidate
        } else {
            aggregate.alias = explicit.clone();
            explicit
        };
        used.push(alias.to_ascii_lowercase());
    }
}

fn default_measure(analytics: &AnalyticsQuery, columns: &[ColumnSpec]) -> Option<String> {
    analytics
        .aggregates
        .iter()
        .find(|aggregate| aggregate_is_numeric(aggregate, columns))
        .map(|aggregate| aggregate.alias.trim().to_string())
        .filter(|alias| !alias.is_empty())
}

pub fn new_widget_id(existing: &[DashboardWidget]) -> String {
    let stamp = crate::results::now_ms();
    let mut id = format!("widget_{stamp}");
    let mut i = 0;
    while existing.iter().any(|w| w.id == id) {
        i += 1;
        id = format!("widget_{stamp}_{i}");
    }
    id
}

impl WidgetPatch {
    fn apply(self, w: &mut DashboardWidget) -> Result<(), ServiceError> {
        if let Some(title) = self.title {
            w.title = title;
        }
        if let Some(kind) = self.kind {
            if w.kind != kind {
                w.column.clear();
                w.label.clear();
                w.value.clear();
                w.chart = DashboardChart::default();
            }
            w.kind = kind;
        }
        let sources = [
            self.sql.is_some(),
            self.view_id.is_some(),
            self.analytics.is_some(),
        ];
        if sources.into_iter().filter(|v| *v).count() > 1 {
            return Err(invalid("Specify only one of sql, view_id, analytics"));
        }
        if sources.contains(&true) {
            if w.sql.is_some() != self.sql.is_some() {
                w.column.clear();
                w.label.clear();
                w.value.clear();
                w.measure.clear();
                w.chart.extra_series.clear();
            }
            w.sql = self.sql;
            w.view = self.view_id.unwrap_or_default();
            w.analytics = self.analytics;
        }
        if let Some(v) = self.measure {
            w.measure = v;
        }
        if let Some(v) = self.column {
            w.column = v;
        }
        if let Some(v) = self.label {
            w.label = v;
        }
        if let Some(v) = self.value {
            w.value = v;
        }
        if let Some(chart) = self.chart {
            w.chart = chart;
        }
        if let Some(layout) = self.layout {
            w.layout = Some(layout);
        }
        Ok(())
    }
}

fn append(widgets: &mut Vec<DashboardWidget>, inputs: Vec<DashboardWidgetInput>) {
    // Keep one extra entry for the size check without generating unbounded IDs.
    for input in inputs.into_iter().take(MAX_DASHBOARD_WIDGETS + 1) {
        let id = input
            .widget_id
            .clone()
            .unwrap_or_else(|| new_widget_id(widgets));
        widgets.push(input.into_widget(id));
    }
}

impl DashboardCommit {
    pub(crate) fn new(params: CreateDashboardParams) -> Self {
        let mut widgets = vec![];
        append(&mut widgets, params.widgets);
        Self {
            previous: None,
            dashboard: Dashboard {
                id: String::new(),
                title: params.title,
                dataset: params.dataset_id.unwrap_or_default(),
                columns: params.columns.unwrap_or(2),
                filters: params.filters,
                widgets,
            },
        }
    }

    pub(crate) fn edit(
        old: DashboardDetails,
        params: UpdateDashboardParams,
    ) -> Result<Self, ServiceError> {
        let mut widgets = old
            .widgets
            .iter()
            .map(|w| DashboardWidget {
                id: w.widget_id.clone(),
                title: w.title.clone(),
                kind: w.kind,
                view: w.view_id.clone(),
                analytics: w.analytics.clone(),
                measure: w.measure.clone(),
                sql: w.sql.clone(),
                column: w.column.clone(),
                label: w.label.clone(),
                value: w.value.clone(),
                chart: w.chart.clone(),
                layout: w.layout,
            })
            .collect::<Vec<_>>();
        if let Some(replacement) = params.widgets {
            if !params.add_widgets.is_empty()
                || !params.update_widgets.is_empty()
                || !params.remove_widget_ids.is_empty()
            {
                return Err(invalid(
                    "widgets replaces the entire list. Use either widgets or incremental operations",
                ));
            }
            widgets.clear();
            append(&mut widgets, replacement);
        } else {
            let mut touched = HashSet::new();
            for id in params
                .remove_widget_ids
                .iter()
                .chain(params.update_widgets.iter().map(|p| &p.widget_id))
            {
                if !touched.insert(id) || !widgets.iter().any(|w| &w.id == id) {
                    return Err(invalid(format!(
                        "Unknown or repeated widget_id {id}. Read get_dashboard first"
                    )));
                }
            }
            widgets.retain(|w| !params.remove_widget_ids.contains(&w.id));
            for patch in params.update_widgets {
                if let Some(w) = widgets.iter_mut().find(|w| w.id == patch.widget_id) {
                    patch.apply(w)?;
                }
            }
            append(&mut widgets, params.add_widgets);
        }
        let dashboard = Dashboard {
            id: old.dashboard_id.clone(),
            title: params.title.unwrap_or_else(|| old.title.clone()),
            dataset: old.dataset_id.clone(),
            columns: params.columns.unwrap_or(old.columns),
            filters: params.filters.unwrap_or_else(|| old.filters.clone()),
            widgets,
        };
        Ok(Self {
            previous: Some(old),
            dashboard,
        })
    }

    fn normalize(&mut self) -> Result<(), ServiceError> {
        let board = &mut self.dashboard;
        board.title = board.title.trim().to_owned();
        board.dataset = board.dataset.trim().to_owned();
        if board.title.is_empty() || board.title.chars().count() > 200 {
            return Err(invalid("Use a dashboard title of 1–200 characters"));
        }
        if !(1..=3).contains(&board.columns) {
            return Err(invalid("columns must be 1, 2 or 3"));
        }
        let columns = usize::from(board.columns);
        if board.widgets.len() > MAX_DASHBOARD_WIDGETS {
            return Err(invalid(format!("At most {MAX_DASHBOARD_WIDGETS} widgets")));
        }
        let mut ids = HashSet::new();
        let mut titles = HashSet::new();
        for (i, w) in board.widgets.iter_mut().enumerate() {
            w.title = w.title.trim().to_owned();
            if let Some(layout) = w.layout {
                w.layout = Some(layout.clamped(columns));
            }
            if w.title.is_empty()
                || w.title.chars().count() > 200
                || !titles.insert(w.title.to_lowercase())
            {
                return Err(invalid(format!(
                    "widgets[{i}].title must be unique and 1–200 characters"
                )));
            }
            if w.id.trim().is_empty() || !ids.insert(&w.id) {
                return Err(invalid(format!(
                    "widgets[{i}].widget_id must be unique and nonempty"
                )));
            }
            if usize::from(w.sql.is_some())
                + usize::from(w.analytics.is_some())
                + usize::from(!w.view.trim().is_empty())
                != 1
            {
                return Err(invalid(format!(
                    "widgets[{i}] needs exactly one of analytics, view_id or sql"
                )));
            }
            let metric = !w.column.trim().is_empty();
            let label = !w.label.trim().is_empty();
            let value = !w.value.trim().is_empty();
            if w.sql.is_some() {
                let valid = match w.kind {
                    DashboardWidgetKind::Metric => metric && !label && !value,
                    DashboardWidgetKind::Chart => !metric && label && value,
                };
                if !valid || !w.measure.is_empty() {
                    return Err(invalid(format!(
                        "widgets[{i}] SQL needs column for metrics or label and value for charts. Omit measure"
                    )));
                }
            } else if metric || label || value {
                return Err(invalid(format!(
                    "widgets[{i}] column, label and value require sql"
                )));
            }
            if w.kind == DashboardWidgetKind::Chart {
                let chart = &w.chart;
                if !(1..=MAX_DASHBOARD_CHART_POINTS).contains(&chart.limit) {
                    return Err(invalid(format!(
                        "widgets[{i}].chart.limit must be 1–{MAX_DASHBOARD_CHART_POINTS}"
                    )));
                }
                let mut series = HashSet::from([if w.sql.is_some() {
                    &w.value
                } else {
                    &w.measure
                }
                .trim()
                .to_ascii_lowercase()]);
                if (!chart.kind.supports_multiple_series() && !chart.extra_series.is_empty())
                    || chart.extra_series.len() >= MAX_DASHBOARD_CHART_SERIES
                    || chart.extra_series.iter().any(|name| {
                        name.trim().is_empty() || !series.insert(name.to_ascii_lowercase())
                    })
                {
                    return Err(invalid(format!(
                        "widgets[{i}].chart.extra_series requires a line or 100% stacked chart with at most {MAX_DASHBOARD_CHART_SERIES} distinct numeric series including the primary value"
                    )));
                }
            } else if w.chart != DashboardChart::default() {
                return Err(invalid(format!(
                    "widgets[{i}].chart requires a chart widget"
                )));
            }
        }
        Ok(())
    }

    /// Selects the same default measure the dashboard UI uses when a widget
    /// pins an analysis without naming one. Local models and MCP clients often
    /// omit `measure` for a single-aggregate analysis.
    async fn fill_widget_defaults(&mut self, query: &QueryService) -> Result<(), ServiceError> {
        for widget in &mut self.dashboard.widgets {
            if let Some(analytics) = widget.analytics.as_deref_mut() {
                normalize_aggregate_aliases(analytics);
            }
        }
        let needs_measure = self.dashboard.widgets.iter().any(|widget| {
            widget.sql.is_none() && widget.measure.trim().is_empty() && widget.analytics.is_some()
        });
        if !needs_measure {
            return Ok(());
        }
        let columns = query.schema_columns(&self.dashboard.dataset).await?;
        for (index, widget) in self.dashboard.widgets.iter_mut().enumerate() {
            if widget.sql.is_some() || !widget.measure.trim().is_empty() {
                continue;
            }
            let Some(analytics) = widget.analytics.as_deref() else {
                continue;
            };
            widget.measure = default_measure(analytics, &columns).ok_or_else(|| {
                invalid(format!(
                    "widgets[{index}] has no numeric aggregate for measure; add a numeric aggregate or set measure to an aggregate alias"
                ))
            })?;
        }
        Ok(())
    }

    pub(crate) async fn validate(
        &mut self,
        query: &QueryService,
        host: &dyn TabHost,
        write: bool,
    ) -> Result<DashboardData, ServiceError> {
        self.normalize()?;
        host.check_dashboard(
            &self.dashboard.title,
            self.previous.as_ref().map(|d| d.dashboard_id.as_str()),
            write,
        )?;
        self.fill_widget_defaults(query).await?;
        let board = &self.dashboard;
        let mut views = HashMap::new();
        for w in &board.widgets {
            if !w.view.is_empty() && !views.contains_key(&w.view) {
                views.insert(w.view.clone(), host.get_saved_view(&w.view)?);
            }
        }
        let execution = DashboardExecution {
            dashboard: board.details(),
            views,
        };
        let data = query.execute_dashboard(&execution, true).await?;
        for (index, w) in data.widgets.iter().enumerate() {
            if let Some(error) = w.error() {
                return Err(invalid(format!(
                    "widgets[{index}] ({}): {}",
                    board.widgets[index].title, error.message
                )));
            }
        }
        Ok(data)
    }
}

pub(crate) fn check_filters(
    board: &DashboardDetails,
    columns: &[csvx_engine::ColumnSpec],
) -> Result<(), ServiceError> {
    for (i, f) in board.filters.iter().enumerate() {
        if f.column.is_empty() {
            if f.op != FilterOp::Contains {
                return Err(invalid(format!(
                    "filters[{i}] needs a column unless op is contains"
                )));
            }
        } else if !columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&f.column))
        {
            return Err(invalid(format!(
                "filters[{i}] unknown column {}. Available columns: {}",
                f.column,
                columns
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }
    Ok(())
}
