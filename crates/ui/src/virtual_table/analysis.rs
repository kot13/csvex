//! Dataset analysis: grouping and aggregates without writing SQL.

use std::sync::Arc;

use csvx_engine::analytics::{Aggregate, AggregateFn, AnalyticsSort, default_alias};
use csvx_engine::{ColumnSpec, GridQuery, ResultTable};
use csvx_service::ServiceError;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::chart::BarChart;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use super::{
    DatasetSection, GridData, TableChanged, VirtualTable, fit_column_widths, format_filter,
};
use crate::session::{DEFAULT_ANALYSIS_CHART_WIDTH, SessionTab};

/// Cap on rows fetched for the embedded result preview and the chart.
const ANALYSIS_LIMIT: u32 = 1_000;
/// Horizontal bars stay readable up to about this many categories; longer
/// group labels would turn the band axis into a wall of text.
const MAX_CHART_BARS: usize = 12;
/// Axis labels are shortened because a single grouping value can be a UUID.
/// The full value stays available in the tooltip.
const MAX_CHART_LABEL_CHARS: usize = 24;
pub(super) const MIN_CHART_WIDTH: f32 = 220.0;
pub(super) const MAX_CHART_WIDTH: f32 = 900.0;

pub(super) fn clamp_chart_width(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(MIN_CHART_WIDTH, MAX_CHART_WIDTH)
    } else {
        DEFAULT_ANALYSIS_CHART_WIDTH
    }
}

#[derive(Clone)]
pub(super) struct Choice {
    pub key: String,
    pub label: String,
}

impl SearchableListItem for Choice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone().into()
    }

    fn value(&self) -> &String {
        &self.key
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChartPoint {
    /// Short label drawn on the band axis.
    pub label: String,
    /// Full grouping value used by the tooltip.
    pub full: String,
    pub value: f64,
}

pub(super) struct AnalysisResult {
    pub table: Arc<ResultTable>,
    pub title: String,
    pub grid: Entity<VirtualTable>,
    pub chart: Vec<ChartPoint>,
    pub chart_value: String,
    pub chart_group: String,
    pub sql: String,
    pub rows: u64,
    pub elapsed_ms: u128,
    pub query: csvx_engine::AnalyticsQuery,
}

pub(super) struct AnalysisState {
    pub group_select: Entity<SelectState<Vec<Choice>>>,
    pub function_select: Entity<SelectState<Vec<Choice>>>,
    pub column_select: Entity<SelectState<Vec<Choice>>>,
    pub sort_select: Entity<SelectState<Vec<Choice>>>,
    pub group_by: Vec<String>,
    pub aggregates: Vec<Aggregate>,
    pub sort_column: Option<String>,
    pub sort_descending: bool,
    pub running: bool,
    pub error: Option<String>,
    pub result: Option<AnalysisResult>,
    pub show_sql: bool,
    /// State of the resizable result grid and chart sidebar.
    pub result_panels: Entity<ResizableState>,
    pub chart_width: f32,
}

pub(super) fn column_choices(columns: &[ColumnSpec]) -> Vec<Choice> {
    columns
        .iter()
        .map(|column| Choice {
            key: column.name.clone(),
            label: column.name.clone(),
        })
        .collect()
}

fn function_choices() -> Vec<Choice> {
    [
        (AggregateFn::Count, "COUNT(*)"),
        (AggregateFn::CountDistinct, "COUNT(DISTINCT)"),
        (AggregateFn::Sum, "SUM"),
        (AggregateFn::Avg, "AVG"),
        (AggregateFn::Min, "MIN"),
        (AggregateFn::Max, "MAX"),
    ]
    .into_iter()
    .map(|(function, label)| Choice {
        key: function.key().to_string(),
        label: label.to_string(),
    })
    .collect()
}

pub(super) fn sort_choices(group_by: &[String], aggregates: &[Aggregate]) -> Vec<Choice> {
    let mut choices = vec![Choice {
        key: String::new(),
        label: t!("analysis.sort_none").to_string(),
    }];
    choices.extend(group_by.iter().map(|name| Choice {
        key: name.clone(),
        label: name.clone(),
    }));
    choices.extend(aggregates.iter().map(|aggregate| Choice {
        key: aggregate.alias.clone(),
        label: format!("{} ({})", aggregate.alias, expression(aggregate)),
    }));
    choices
}

pub(super) fn expression(aggregate: &Aggregate) -> String {
    match aggregate.function {
        AggregateFn::Count => "COUNT(*)".to_string(),
        AggregateFn::CountDistinct => format!("COUNT(DISTINCT {})", aggregate.column),
        other => format!("{}({})", other.key().to_ascii_uppercase(), aggregate.column),
    }
}

/// A derived alias that does not collide with existing aggregates or groups.
pub(super) fn next_alias(
    function: AggregateFn,
    column: &str,
    aggregates: &[Aggregate],
    group_by: &[String],
) -> String {
    let base = default_alias(function, column);
    let taken = |candidate: &str| {
        aggregates
            .iter()
            .any(|aggregate| aggregate.alias.eq_ignore_ascii_case(candidate))
            || group_by
                .iter()
                .any(|name| name.eq_ignore_ascii_case(candidate))
    };
    if !taken(&base) {
        return base;
    }
    for suffix in 2..10_000 {
        let candidate = format!("{base}_{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{base}_x")
}

/// Chart data from the first aggregate over the grouping columns.
///
/// Labels are joined with `·`, `NULL` and empty text stay visible, and
/// unparsable or non-numeric aggregate values are skipped.
pub(super) fn chart_points(
    columns: &[ColumnSpec],
    rows: &[Vec<Option<String>>],
    group_count: usize,
) -> Vec<ChartPoint> {
    if rows.is_empty() || group_count == 0 || group_count >= columns.len() {
        return Vec::new();
    }
    let Some(value_index) = (group_count..columns.len())
        .find(|index| csvx_engine::sql::numeric_type(&columns[*index].duck_type))
    else {
        return Vec::new();
    };
    let mut points = rows
        .iter()
        .filter_map(|row| {
            let value = row.get(value_index)?.as_deref()?.parse::<f64>().ok()?;
            if !value.is_finite() {
                return None;
            }
            let full = (0..group_count)
                .map(|index| match row.get(index).and_then(Option::as_deref) {
                    Some("") => t!("table.empty_text").to_string(),
                    Some(value) => value.to_string(),
                    None => "NULL".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" · ");
            let label = if full.chars().count() > MAX_CHART_LABEL_CHARS {
                format!(
                    "{}…",
                    full.chars()
                        .take(MAX_CHART_LABEL_CHARS - 1)
                        .collect::<String>()
                )
            } else {
                full.clone()
            };
            Some(ChartPoint { label, full, value })
        })
        .take(MAX_CHART_BARS)
        .collect::<Vec<_>>();
    // Band values key the axis: two long labels that truncate to the same
    // prefix must still get their own bar.
    let mut seen = std::collections::HashSet::new();
    for (index, point) in points.iter_mut().enumerate() {
        if !seen.insert(point.label.clone()) {
            point.label = format!("{} #{}", point.label, index + 1);
        }
    }
    points
}

pub(super) fn new_state(
    columns: &[ColumnSpec],
    window: &mut Window,
    cx: &mut Context<VirtualTable>,
) -> AnalysisState {
    let columns = column_choices(columns);
    let groups = cx.new(|cx| SelectState::new(columns.clone(), None, window, cx).searchable(true));
    let functions =
        cx.new(|cx| SelectState::new(function_choices(), Some(IndexPath::new(0)), window, cx));
    let aggregate_columns =
        cx.new(|cx| SelectState::new(columns.clone(), None, window, cx).searchable(true));
    let sort =
        cx.new(|cx| SelectState::new(sort_choices(&[], &[]), Some(IndexPath::new(0)), window, cx));

    let result_panels = cx.new(|_| ResizableState::default());

    AnalysisState {
        group_select: groups,
        function_select: functions,
        column_select: aggregate_columns,
        sort_select: sort,
        group_by: Vec::new(),
        aggregates: Vec::new(),
        sort_column: None,
        sort_descending: true,
        running: false,
        error: None,
        result: None,
        show_sql: false,
        result_panels,
        chart_width: DEFAULT_ANALYSIS_CHART_WIDTH,
    }
}

impl VirtualTable {
    pub(super) fn selection(&self, cx: &App) -> Option<String> {
        self.analysis
            .group_select
            .read(cx)
            .selected_value()
            .cloned()
            .filter(|value| !value.is_empty())
    }

    fn add_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(column) = self.selection(cx) else {
            return;
        };
        if self
            .analysis
            .group_by
            .iter()
            .any(|name| name.eq_ignore_ascii_case(&column))
        {
            return;
        }
        if self.analysis.group_by.len() >= csvx_engine::analytics::MAX_GROUPS {
            return;
        }
        self.analysis.group_by.push(column);
        self.analysis.error = None;
        self.sync_analysis_sort(window, cx);
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    fn remove_group(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.analysis.group_by.len() {
            return;
        }
        self.analysis.group_by.remove(index);
        self.sync_analysis_sort(window, cx);
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    fn add_aggregate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(function) = self
            .analysis
            .function_select
            .read(cx)
            .selected_value()
            .and_then(|key| AggregateFn::from_key(key))
        else {
            return;
        };
        let column = self
            .analysis
            .column_select
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or_default();
        if function.requires_column() && column.trim().is_empty() {
            self.analysis.error = Some(t!("analysis.column_required").to_string());
            cx.notify();
            return;
        }
        if self.analysis.aggregates.len() >= csvx_engine::analytics::MAX_AGGREGATES {
            return;
        }
        let alias = next_alias(
            function,
            if function.requires_column() {
                &column
            } else {
                ""
            },
            &self.analysis.aggregates,
            &self.analysis.group_by,
        );
        self.analysis.aggregates.push(Aggregate {
            function,
            column: if function.requires_column() {
                column
            } else {
                String::new()
            },
            alias,
        });
        self.analysis.error = None;
        self.sync_analysis_sort(window, cx);
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    fn remove_aggregate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.analysis.aggregates.len() {
            return;
        }
        self.analysis.aggregates.remove(index);
        self.sync_analysis_sort(window, cx);
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    pub(super) fn set_analysis_sort(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        self.analysis.sort_column = key.filter(|key| !key.is_empty());
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    pub(super) fn sync_analysis_sort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let group_by = self.analysis.group_by.clone();
        let aggregates = self.analysis.aggregates.clone();
        let choices = sort_choices(&group_by, &aggregates);
        let mut current = self.analysis.sort_column.clone();
        if let Some(column) = &current
            && !choices
                .iter()
                .any(|choice| !choice.key.is_empty() && choice.key.eq_ignore_ascii_case(column))
        {
            current = None;
        }
        self.analysis.sort_column = current.clone();
        let select = self.analysis.sort_select.clone();
        select.update(cx, |state, cx| {
            state.set_items(choices, window, cx);
            match &current {
                Some(value) => state.set_selected_value(value, window, cx),
                None => state.set_selected_index(None, window, cx),
            }
            cx.notify();
        });
    }

    fn run_analysis(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.analysis.running {
            return;
        }
        if self.analysis.group_by.is_empty() && self.analysis.aggregates.is_empty() {
            self.analysis.error = Some(t!("analysis.empty_query").to_string());
            cx.notify();
            return;
        }
        let query = csvx_engine::analytics::AnalyticsQuery {
            group_by: self.analysis.group_by.clone(),
            aggregates: self.analysis.aggregates.clone(),
            source: self.shared.lock().expect("grid state").query.clone(),
            sort: self
                .analysis
                .sort_column
                .as_ref()
                .map(|column| AnalyticsSort {
                    column: column.clone(),
                    descending: self.analysis.sort_descending,
                }),
            limit: Some(ANALYSIS_LIMIT),
        };
        let group_count = query.group_by.len();
        let service = self.service.clone();
        let table_name = self.table_name.clone();
        let title = t!("analysis.result_title", title = self.title).to_string();
        self.analysis.running = true;
        self.analysis.error = None;
        self.analysis.result = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let outcome = service.run_analytics(&table_name, &query, &title).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.analysis.running = false;
                match outcome {
                    Ok(outcome) => {
                        let Some(result_id) = outcome.result_id.clone() else {
                            this.analysis.error = Some(t!("analysis.no_result").to_string());
                            cx.notify();
                            return;
                        };
                        let Some((table, result_title)) = service.result_for_tab(&result_id) else {
                            this.analysis.error = Some(t!("analysis.no_result").to_string());
                            cx.notify();
                            return;
                        };
                        let points = chart_points(
                            &outcome.columns,
                            outcome
                                .sample
                                .as_ref()
                                .map_or(&[][..], |sample| sample.rows.as_slice()),
                            group_count,
                        );
                        let chart_value = query
                            .aggregates
                            .iter()
                            .find(|a| crate::dashboards::aggregate_is_numeric(a, &this.columns))
                            .map(expression)
                            .unwrap_or_default();
                        let chart_group = query.group_by.join(" · ");
                        let tab = SessionTab {
                            title: result_title.clone(),
                            table: table.info.name.clone(),
                            all_columns: table.info.columns.clone(),
                            columns: table.info.columns.clone(),
                            query: GridQuery::default(),
                            filter_column: String::new(),
                            filter_value: String::new(),
                            widths: fit_column_widths(window, &table.info.columns, &[]),
                            chart_width: 340.0,
                            analytics: None,
                        };
                        let grid = cx.new(|cx| {
                            VirtualTable::new(
                                service.clone(),
                                tab,
                                GridData::AnalysisResult(table.clone()),
                                window,
                                cx,
                            )
                        });
                        this.analysis.result = Some(AnalysisResult {
                            table,
                            title: result_title,
                            grid,
                            chart: points,
                            chart_value,
                            chart_group,
                            sql: outcome.sql,
                            rows: outcome.row_count,
                            elapsed_ms: outcome.elapsed_ms,
                            query,
                        });
                    }
                    Err(ServiceError::Engine(csvx_engine::EngineError::Cancelled)) => {
                        this.analysis.error = Some(t!("analysis.cancelled").to_string());
                    }
                    Err(error) => this.analysis.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The analysis definition shown in this tab, if any.
    pub(super) fn current_analytics(&self) -> Option<csvx_engine::analytics::AnalyticsQuery> {
        if self.analysis.group_by.is_empty() && self.analysis.aggregates.is_empty() {
            return None;
        }
        Some(csvx_engine::analytics::AnalyticsQuery {
            group_by: self.analysis.group_by.clone(),
            aggregates: self.analysis.aggregates.clone(),
            source: GridQuery::default(),
            sort: self
                .analysis
                .sort_column
                .as_ref()
                .map(|column| AnalyticsSort {
                    column: column.clone(),
                    descending: self.analysis.sort_descending,
                }),
            limit: Some(ANALYSIS_LIMIT),
        })
    }

    /// Removes grouping, aggregates and sorting that use hidden columns.
    pub(super) fn prune_analysis_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let names: std::collections::HashSet<String> = self
            .columns
            .iter()
            .map(|column| column.name.to_ascii_lowercase())
            .collect();
        self.analysis
            .group_by
            .retain(|name| names.contains(&name.to_ascii_lowercase()));
        self.analysis.aggregates.retain(|aggregate| {
            aggregate.column.is_empty() || names.contains(&aggregate.column.to_ascii_lowercase())
        });
        self.analysis.result = None;
        self.analysis.error = None;
        self.sync_analysis_sort(window, cx);
    }

    /// Restores a saved or session-persisted analysis without running it.
    pub(super) fn restore_analytics(
        &mut self,
        analytics: &csvx_engine::analytics::AnalyticsQuery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if analytics.group_by.is_empty() && analytics.aggregates.is_empty() {
            return;
        }
        if !self.embedded {
            self.section = DatasetSection::Analysis;
        }
        self.analysis.group_by = analytics.group_by.clone();
        self.analysis.aggregates = analytics.aggregates.clone();
        self.analysis.sort_column = analytics.sort.as_ref().map(|sort| sort.column.clone());
        self.analysis.sort_descending = analytics.sort.as_ref().is_none_or(|sort| sort.descending);
        self.sync_analysis_sort(window, cx);
    }

    /// Pin exactly what was executed, even if the draft controls have since changed.
    pub(crate) fn dashboard_analysis(&self) -> Option<crate::dashboards::WidgetOption> {
        let result = self.analysis.result.as_ref()?;
        if self.result_table.is_some()
            || self.embedded
            || analysis_filters_changed(
                &result.query.source,
                &self.shared.lock().expect("grid state").query,
            )
        {
            return None;
        }
        crate::dashboards::pinned_options(&result.query, &self.columns).next()
    }

    pub fn analysis_result(&self) -> Option<(Arc<ResultTable>, String)> {
        self.analysis
            .result
            .as_ref()
            .map(|result| (result.table.clone(), result.title.clone()))
    }

    pub(super) fn render_analysis(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let mut groups = div().flex().flex_wrap().items_center().gap_2();
        for (index, group) in self.analysis.group_by.iter().enumerate() {
            groups = groups.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .rounded_md()
                    .bg(theme.table_active)
                    .text_xs()
                    .child(div().truncate().child(group.clone()))
                    .child(
                        Button::new(("analysis-remove-group", index))
                            .xsmall()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(t!("analysis.remove", item = group).to_string())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_group(index, window, cx)
                            })),
                    ),
            );
        }
        let mut aggregates = div().flex().flex_wrap().items_center().gap_2();
        for (index, aggregate) in self.analysis.aggregates.iter().enumerate() {
            let label = format!("{} · {}", expression(aggregate), aggregate.alias);
            aggregates = aggregates.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .rounded_md()
                    .bg(theme.table_active)
                    .text_xs()
                    .child(div().truncate().child(label))
                    .child(
                        Button::new(("analysis-remove-aggregate", index))
                            .xsmall()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(
                                t!("analysis.remove", item = expression(aggregate)).to_string(),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_aggregate(index, window, cx)
                            })),
                    ),
            );
        }
        let descending = self.analysis.sort_descending;
        let result = self.analysis.result.as_ref();
        let disabled = self.analysis.running;
        let current_source = self.shared.lock().expect("grid state").query.clone();
        let source_label =
            if current_source.filters.is_empty() && current_source.search.is_empty() {
                t!("profile.scope").to_string()
            } else {
                let filters = current_source
                    .filters
                    .iter()
                    .map(format_filter)
                    .chain((!current_source.search.is_empty()).then(|| {
                        t!("table.applied_search", value = current_source.search).to_string()
                    }))
                    .collect::<Vec<_>>()
                    .join(" · ");
                t!("analysis.filtered_source", filters = filters).to_string()
            };

        let controls = div()
            .id("analysis-controls")
            .flex()
            .flex_col()
            .gap_2()
            .flex_shrink_0()
            .h_auto()
            .max_h(window.viewport_size().height * 0.42)
            .overflow_y_scrollbar()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(source_label),
                    )
                    .when(self.analysis.running, |this| {
                        let service = self.service.clone();
                        this.child(
                            Button::new("analysis-cancel")
                                .small()
                                .outline()
                                .label(t!("app.cancel").to_string())
                                .on_click(move |_, _, _| service.engine().cancel()),
                        )
                    })
                    .child(
                        Button::new("analysis-run")
                            .small()
                            .primary()
                            .label(
                                if self.analysis.running {
                                    t!("analysis.running")
                                } else {
                                    t!("analysis.run")
                                }
                                .to_string(),
                            )
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.run_analysis(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(96.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("analysis.group").to_string()),
                    )
                    .child(
                        div().w(px(200.)).child(
                            Select::new(&self.analysis.group_select)
                                .id("analysis-group")
                                .small()
                                .placeholder(t!("analysis.group_hint").to_string())
                                .menu_width(px(260.))
                                .search_placeholder(t!("table.find_column").to_string())
                                .accessibility_label(t!("analysis.group").to_string()),
                        ),
                    )
                    .child(
                        Button::new("analysis-add-group")
                            .small()
                            .outline()
                            .label(t!("analysis.add").to_string())
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_group(window, cx)),
                            ),
                    )
                    .child(groups),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(96.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("analysis.aggregate").to_string()),
                    )
                    .child(
                        div().w(px(170.)).child(
                            Select::new(&self.analysis.function_select)
                                .id("analysis-function")
                                .small()
                                .menu_width(px(220.))
                                .accessibility_label(t!("analysis.aggregate").to_string()),
                        ),
                    )
                    .child(
                        div().w(px(190.)).child(
                            Select::new(&self.analysis.column_select)
                                .id("analysis-column")
                                .small()
                                .placeholder(t!("analysis.column_hint").to_string())
                                .menu_width(px(260.))
                                .search_placeholder(t!("table.find_column").to_string())
                                .accessibility_label(t!("analysis.aggregate_column").to_string()),
                        ),
                    )
                    .child(
                        Button::new("analysis-add-aggregate")
                            .small()
                            .outline()
                            .label(t!("analysis.add").to_string())
                            .disabled(disabled)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.add_aggregate(window, cx)),
                            ),
                    )
                    .child(aggregates),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(96.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("analysis.sort").to_string()),
                    )
                    .child(
                        div().w(px(230.)).child(
                            Select::new(&self.analysis.sort_select)
                                .id("analysis-sort")
                                .small()
                                .menu_width(px(280.))
                                .accessibility_label(t!("analysis.sort").to_string()),
                        ),
                    )
                    .child(
                        Button::new("analysis-sort-direction")
                            .small()
                            .ghost()
                            .label(if descending { "↓" } else { "↑" }.to_string())
                            .tooltip(
                                if descending {
                                    t!("analysis.sort_descending")
                                } else {
                                    t!("analysis.sort_ascending")
                                }
                                .to_string(),
                            )
                            .disabled(self.analysis.sort_column.is_none() || disabled)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.analysis.sort_descending = !this.analysis.sort_descending;
                                cx.emit(TableChanged::Query);
                                cx.notify();
                            })),
                    ),
            )
            .when_some(self.analysis.error.clone(), |this, error| {
                this.child(div().text_xs().text_color(theme.danger).child(error))
            })
            .when(
                self.analysis.result.is_none() && !self.analysis.running,
                |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t!("analysis.hint").to_string()),
                    )
                },
            );

        let mut panel = div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .child(controls);
        if let Some(result) = result {
            let narrow = window.viewport_size().width < px(760.);
            let chart_panel = (!result.chart.is_empty()).then(|| {
                let caption = t!(
                    "analysis.chart_caption",
                    value = result.chart_value,
                    group = result.chart_group
                )
                .to_string();
                let chart = BarChart::new(result.chart.clone())
                    .id("analysis-chart")
                    .alignment(gpui_kit::component::plot::shape::BarAlignment::Left)
                    .band(|point: &ChartPoint| point.label.clone())
                    .value(|point: &ChartPoint| point.value)
                    .value_axis(true)
                    .value_tick_count(3)
                    .grid(true)
                    .tooltip_title(|point: &ChartPoint| point.full.clone().into())
                    .tooltip_value(|_, value| format_number_float(value).into());
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(caption),
                    )
                    .child(div().flex_1().min_h_0().child(chart))
            });
            let grid = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(result.grid.clone());
            let result_row: AnyElement = if narrow {
                let mut row = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .gap_3()
                    .child(grid);
                if let Some(panel) = chart_panel {
                    row = row.child(
                        div()
                            .w_full()
                            .h(relative(0.36))
                            .flex_shrink_0()
                            .child(panel),
                    );
                }
                row.into_any_element()
            } else if let Some(panel) = chart_panel {
                let width = clamp_chart_width(self.analysis.chart_width);
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .w_full()
                    .child(
                        h_resizable("analysis-result-panels")
                            .with_state(&self.analysis.result_panels)
                            .child(resizable_panel().child(grid))
                            .child(
                                resizable_panel()
                                    .size(px(width))
                                    .size_range(px(MIN_CHART_WIDTH)..px(MAX_CHART_WIDTH))
                                    .flex_none()
                                    .fixed()
                                    .child(panel),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(grid)
                    .into_any_element()
            };
            panel = panel
                .when(
                    analysis_filters_changed(&result.query.source, &current_source),
                    |this| {
                        this.child(
                            div()
                                .rounded_md()
                                .bg(theme.warning.opacity(0.14))
                                .px_2()
                                .py_1()
                                .text_sm()
                                .child(t!("analysis.stale_filters").to_string()),
                        )
                    },
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(
                            t!(
                                "analysis.result_info",
                                rows = format_number(result.rows),
                                time = result.elapsed_ms
                            )
                            .to_string(),
                        )
                        .child(div().flex_1())
                        .when(self.result_table.is_none() && !self.embedded, |row| {
                            let available =
                                result.query.aggregates.iter().any(|a| {
                                    crate::dashboards::aggregate_is_numeric(a, &self.columns)
                                });
                            let stale =
                                analysis_filters_changed(&result.query.source, &current_source);
                            row.child(
                                Button::new("analysis-pin")
                                    .small()
                                    .primary()
                                    .icon(IconName::Plus)
                                    .label(t!("dashboards.pin").to_string())
                                    .disabled(stale || !available)
                                    .tooltip(
                                        if stale {
                                            t!("analysis.stale_filters")
                                        } else if available {
                                            t!("dashboards.pin_hint")
                                        } else {
                                            t!("dashboards.numeric_required")
                                        }
                                        .to_string(),
                                    )
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(TableChanged::PinAnalysis)
                                    })),
                            )
                        })
                        .child(
                            Button::new("analysis-toggle-sql")
                                .xsmall()
                                .ghost()
                                .label(
                                    if self.analysis.show_sql {
                                        t!("analysis.hide_sql")
                                    } else {
                                        t!("analysis.show_sql")
                                    }
                                    .to_string(),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.analysis.show_sql = !this.analysis.show_sql;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("analysis-open-tab")
                                .xsmall()
                                .outline()
                                .icon(IconName::ExternalLink)
                                .label(t!("analysis.open_result").to_string())
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(TableChanged::OpenAnalysis)),
                                ),
                        ),
                )
                .when(self.analysis.show_sql, |this| {
                    this.child(
                        div()
                            .id("analysis-sql")
                            .h_auto()
                            .max_h(px(120.))
                            .overflow_y_scrollbar()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .p_2()
                            .text_xs()
                            .font_family("Menlo")
                            .child(result.sql.clone()),
                    )
                })
                .child(result_row);
        }

        panel
    }
}

fn analysis_filters_changed(previous: &GridQuery, current: &GridQuery) -> bool {
    previous.filters != current.filters || previous.search != current.search
}

fn format_number_float(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value:.2}")
    }
}

fn format_number(value: u64) -> String {
    let text = value.to_string();
    let mut out = String::new();
    for (index, ch) in text.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use csvx_engine::analytics::{Aggregate, AggregateFn};
    use csvx_engine::{ColumnSpec, Filter, GridQuery, SortKey};

    use super::{
        ChartPoint, MAX_CHART_BARS, analysis_filters_changed, chart_points, next_alias,
        sort_choices,
    };

    fn column(name: &str, duck_type: &str) -> ColumnSpec {
        ColumnSpec {
            name: name.into(),
            duck_type: duck_type.into(),
        }
    }

    #[test]
    fn chart_uses_first_aggregate_and_joined_group_labels() {
        let columns = vec![
            column("region", "VARCHAR"),
            column("channel", "VARCHAR"),
            column("total", "DECIMAL(10,2)"),
            column("orders", "BIGINT"),
        ];
        let rows = vec![
            vec![
                Some("north".into()),
                Some("web".into()),
                Some("12.5".into()),
                Some("3".into()),
            ],
            vec![
                Some("south".into()),
                None,
                Some("7".into()),
                Some("1".into()),
            ],
            vec![
                Some("west".into()),
                Some("store".into()),
                Some("oops".into()),
                Some("0".into()),
            ],
        ];
        let points = chart_points(&columns, &rows, 2);
        assert_eq!(
            points,
            vec![
                ChartPoint {
                    label: "north · web".into(),
                    full: "north · web".into(),
                    value: 12.5
                },
                ChartPoint {
                    label: "south · NULL".into(),
                    full: "south · NULL".into(),
                    value: 7.0
                },
            ]
        );
    }

    #[test]
    fn long_labels_are_shortened_but_keep_the_full_value() {
        let uuid = "18725934-e769-44a2-8acf-472e41b9a84e";
        let columns = vec![column("id", "VARCHAR"), column("count", "BIGINT")];
        let rows = vec![vec![Some(uuid.into()), Some("9".into())]];
        let points = chart_points(&columns, &rows, 1);
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].full, uuid);
        assert_eq!(
            points[0].label, "18725934-e769-44a2-8acf…",
            "24 characters including the ellipsis"
        );
        assert!(points[0].label.chars().count() <= 24);
    }

    #[test]
    fn truncated_labels_stay_unique_bars() {
        let columns = vec![column("id", "VARCHAR"), column("count", "BIGINT")];
        let shared = "18725934-e769-44a2-8acf-472e41b9a84e";
        let other = "18725934-e769-44a2-8acf-472e41b9a84f";
        let rows = vec![
            vec![Some(shared.into()), Some("1".into())],
            vec![Some(other.into()), Some("2".into())],
        ];
        let points = chart_points(&columns, &rows, 1);
        assert_eq!(points.len(), 2);
        assert_ne!(points[0].label, points[1].label);
        assert_eq!(points[0].full, shared);
        assert_eq!(points[1].full, other);
    }

    #[test]
    fn chart_is_capped_at_twelve_bars() {
        let columns = vec![column("id", "VARCHAR"), column("count", "BIGINT")];
        let rows = (0..30)
            .map(|index| vec![Some(format!("g{index}")), Some("1".into())])
            .collect::<Vec<_>>();
        assert_eq!(chart_points(&columns, &rows, 1).len(), MAX_CHART_BARS);
    }

    #[test]
    fn chart_requires_groups_and_a_numeric_aggregate() {
        let columns = vec![column("region", "VARCHAR")];
        let rows = vec![vec![Some("north".into())]];
        assert!(chart_points(&columns, &rows, 1).is_empty());

        let columns = vec![column("n", "BIGINT")];
        let rows = vec![vec![Some("4".into())]];
        assert!(chart_points(&columns, &rows, 0).is_empty());
    }

    #[test]
    fn result_becomes_stale_only_when_source_filters_or_search_change() {
        let previous = GridQuery {
            filters: vec![Filter::all_columns("north".into())],
            ..GridQuery::default()
        };
        let sorted = GridQuery {
            sort: Some(SortKey {
                column: "region".into(),
                descending: true,
            }),
            ..previous.clone()
        };
        assert!(!analysis_filters_changed(&previous, &sorted));
        assert!(analysis_filters_changed(&previous, &GridQuery::default()));
        assert!(analysis_filters_changed(
            &previous,
            &GridQuery {
                search: "west".into(),
                ..previous.clone()
            }
        ));
    }

    #[test]
    fn aliases_avoid_groups_and_other_aggregates() {
        let existing = vec![Aggregate {
            function: AggregateFn::Sum,
            column: "amount".into(),
            alias: "sum_amount".into(),
        }];
        assert_eq!(
            next_alias(AggregateFn::Sum, "amount", &existing, &[]),
            "sum_amount_2"
        );
        assert_eq!(
            next_alias(AggregateFn::Sum, "amount", &[], &["sum_amount".into()]),
            "sum_amount_2"
        );
        assert_eq!(next_alias(AggregateFn::Count, "", &[], &[]), "count");
    }

    #[test]
    fn sort_choices_start_with_default_order() {
        let choices = sort_choices(&["region".into()], &[]);
        assert_eq!(choices[0].key, "");
        assert_eq!(choices[1].label, "region");
    }
}
