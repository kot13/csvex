//! Dashboard library, tab and grid UI.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use csvx_engine::{ColumnSpec, Filter, FilterOp, GridQuery};
use csvx_service::{
    Dashboard, DashboardChart, DashboardChartKind, DashboardCommit, DashboardDetails,
    DashboardExecution, DashboardWidget, DashboardWidgetData, DashboardWidgetError,
    DashboardWidgetKind, DashboardWidgetLayout, MAX_DASHBOARD_CHART_POINTS,
    MAX_DASHBOARD_CHART_SERIES, MAX_DASHBOARD_WIDGETS, ServiceError,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::grid_layout::{
    GridArea, GridItem, GridLayoutEvent, GridLayoutState, grid_drag_handle,
    grid_layout as component_grid_layout,
};
use gpui_kit::component::input::{Editor, EditorState, Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IndexPath, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use super::{Screen, Workspace, dashboard_chart::render_chart, library::Destination};
use crate::dashboards::{
    WidgetOption, default_sql_widget_option, format_metric_value, new_dashboard_id, new_widget_id,
    pinned_options, row_count_option, sql_widget_options, unique_title, widget_layouts,
    widget_options, widget_source_sql,
};
use crate::virtual_table::VirtualTable;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

#[derive(Clone)]
pub(super) struct FilterChoice {
    pub key: String,
    pub label: String,
}

impl SearchableListItem for FilterChoice {
    type Value = String;

    fn title(&self) -> SharedString {
        self.label.clone().into()
    }

    fn value(&self) -> &String {
        &self.key
    }
}

#[derive(Default, Clone)]
pub(super) struct WidgetRun {
    pub data: Option<DashboardWidgetData>,
    pub updated_at_ms: Option<u64>,
    pub loading: bool,
}

pub(super) struct DashboardTab {
    pub dashboard: Dashboard,
    pub standalone: bool,
    embedded: bool,
    draft: bool,
    filters_open: bool,
    pub focus: FocusHandle,
    /// Grid placement of the cards; stays in sync with `dashboard.widgets`.
    pub layout: Entity<GridLayoutState>,
    _subscriptions: Vec<Subscription>,
    pub columns: Vec<ColumnSpec>,
    pub schema_loading: bool,
    pub schema_error: Option<String>,
    pub runs: HashMap<String, WidgetRun>,
    pub refreshing: bool,
    pub generation: u64,
    pub add_open: bool,
    pub presenting: bool,
    pub filter_column: Entity<SelectState<Vec<FilterChoice>>>,
    pub filter_op: Entity<SelectState<Vec<FilterChoice>>>,
    pub filter_value: Entity<InputState>,
    pub filter_error: Option<String>,
    pub filter_warning: Option<String>,
}

pub(super) struct RenameDashboardDialog {
    pub dashboard_id: String,
    pub title: Entity<InputState>,
    pub error: Option<String>,
}

pub(super) struct EditWidgetDialog {
    pub dashboard_id: String,
    pub widget_id: String,
    pub title: Entity<InputState>,
    pub options: Vec<WidgetOption>,
    pub option: WidgetOption,
    pub sql_available: bool,
    pub error: Option<String>,
}

pub(super) struct NewSqlWidgetDialog {
    pub dashboard_id: String,
    pub widget_id: Option<String>,
    pub title: Entity<InputState>,
    pub sql: Entity<EditorState>,
    pub columns: Option<Vec<ColumnSpec>>,
    pub checked_sql: Option<String>,
    /// Metric or chart chosen from the checked SQL result.
    pub option: Option<WidgetOption>,
    /// Binding of an existing SQL widget, restored when it still fits.
    pub preferred: Option<WidgetOption>,
    /// The widget kind a converted widget keeps when nothing fits exactly.
    pub preferred_kind: DashboardWidgetKind,
    pub checking: bool,
    /// The dialog is replacing the analysis or view of an existing widget.
    pub converting: bool,
    pub error: Option<String>,
}

pub(super) struct ChartSettingsDialog {
    dashboard_id: String,
    widget_id: String,
    chart: DashboardChart,
    limit: Entity<InputState>,
    candidates: Vec<FilterChoice>,
    loading: bool,
    source_error: bool,
    invalid_limit: bool,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or_default()
}

fn filter_column_choices(columns: &[ColumnSpec]) -> Vec<FilterChoice> {
    let mut choices = vec![FilterChoice {
        key: String::new(),
        label: t!("table.all_columns").to_string(),
    }];
    choices.extend(columns.iter().map(|column| FilterChoice {
        key: column.name.clone(),
        label: column.name.clone(),
    }));
    choices
}

fn filter_op_choices() -> Vec<FilterChoice> {
    [
        ("contains", "dashboards.op.contains"),
        ("eq", "dashboards.op.eq"),
        ("not_eq", "dashboards.op.not_eq"),
        ("gt", "dashboards.op.gt"),
        ("gte", "dashboards.op.gte"),
        ("lt", "dashboards.op.lt"),
        ("lte", "dashboards.op.lte"),
        ("starts_with", "dashboards.op.starts_with"),
        ("ends_with", "dashboards.op.ends_with"),
        ("is_null", "dashboards.op.is_null"),
        ("is_not_null", "dashboards.op.is_not_null"),
    ]
    .into_iter()
    .map(|(key, label)| FilterChoice {
        key: key.to_string(),
        label: t!(label).to_string(),
    })
    .collect()
}

fn filter_op(key: &str) -> FilterOp {
    match key {
        "eq" => FilterOp::Eq,
        "not_eq" => FilterOp::NotEq,
        "gt" => FilterOp::Gt,
        "gte" => FilterOp::Gte,
        "lt" => FilterOp::Lt,
        "lte" => FilterOp::Lte,
        "starts_with" => FilterOp::StartsWith,
        "ends_with" => FilterOp::EndsWith,
        "is_null" => FilterOp::IsNull,
        "is_not_null" => FilterOp::IsNotNull,
        _ => FilterOp::Contains,
    }
}

pub(super) fn filter_text(filter: &Filter) -> String {
    let column = filter.column.clone();
    match filter.op {
        FilterOp::IsNull => format!("{column} IS NULL"),
        FilterOp::IsNotNull => format!("{column} IS NOT NULL"),
        FilterOp::Contains if column.is_empty() => {
            t!("table.applied_search", value = filter.value).to_string()
        }
        FilterOp::Contains => t!(
            "table.applied_filter",
            column = column,
            value = filter.value
        )
        .to_string(),
        FilterOp::StartsWith => t!(
            "table.filter_starts_with",
            column = column,
            value = filter.value
        )
        .to_string(),
        FilterOp::EndsWith => t!(
            "table.filter_ends_with",
            column = column,
            value = filter.value
        )
        .to_string(),
        op => {
            let symbol = match op {
                FilterOp::Eq => "=",
                FilterOp::NotEq => "≠",
                FilterOp::Gt => ">",
                FilterOp::Gte => "≥",
                FilterOp::Lt => "<",
                FilterOp::Lte => "≤",
                FilterOp::Contains
                | FilterOp::StartsWith
                | FilterOp::EndsWith
                | FilterOp::IsNull
                | FilterOp::IsNotNull => unreachable!(),
            };
            format!("{column} {symbol} «{}»", filter.value)
        }
    }
}

fn updated_text(ms: Option<u64>) -> Option<String> {
    let date = Local.timestamp_millis_opt(ms? as i64).single()?;
    Some(date.format("%H:%M").to_string())
}

fn dashboard_areas(board: &Dashboard) -> Vec<GridArea> {
    board
        .widgets
        .iter()
        .zip(widget_layouts(board))
        .map(|(widget, layout)| {
            GridArea::new(widget.id.clone())
                .col(layout.col)
                .row(layout.row)
                .col_span(layout.col_span)
                .row_span(layout.row_span)
                .min_span(1, 1)
        })
        .collect()
}

fn apply_areas_to_dashboard(board: &mut Dashboard, areas: &[GridArea]) {
    for widget in &mut board.widgets {
        if let Some(area) = areas.iter().find(|area| area.id.as_ref() == widget.id) {
            widget.layout = Some(DashboardWidgetLayout {
                col: area.col,
                row: area.row,
                col_span: area.col_span,
                row_span: area.row_span,
            });
        }
    }
}

fn dashboard_has_saved_layout(board: &Dashboard) -> bool {
    board.widgets.iter().any(|widget| widget.layout.is_some())
}

fn widget_error_text(error: &DashboardWidgetError) -> String {
    let key = match error.code.as_str() {
        "view_not_found" => "dashboards.error.view_not_found",
        "invalid_source" => "dashboards.error.invalid_source",
        "measure_not_found" => "dashboards.error.measure_not_found",
        "query_cancelled" => "dashboards.error.query_cancelled",
        "pie_negative" => "dashboards.error.pie_negative",
        "stacked_negative" => "dashboards.error.stacked_negative",
        _ => "dashboards.error.query_failed",
    };
    let text = t!(key).to_string();
    if error.code == "query_failed" {
        format!("{text}: {}", error.message)
    } else {
        text
    }
}

impl Workspace {
    pub(super) fn embedded_dashboard(
        &self,
        grid: &Entity<VirtualTable>,
        cx: &App,
    ) -> Option<usize> {
        let grid = grid.read(cx);
        if !grid.showing_dashboard() {
            return None;
        }
        self.dashboard_tabs
            .iter()
            .position(|tab| tab.embedded && tab.dashboard.dataset == grid.database_name())
    }

    pub(super) fn active_dashboard(&self, cx: &App) -> Option<&DashboardTab> {
        let index = match self.screen {
            Screen::Dashboard(index) => index,
            Screen::Table(index) => self.embedded_dashboard(self.tables.get(index)?, cx)?,
            _ => return None,
        };
        self.dashboard_tabs.get(index)
    }

    pub(super) fn release_dataset_dashboards(&mut self, dataset: &str, cx: &App) {
        if self
            .tables
            .iter()
            .any(|grid| grid.read(cx).database_name() == dataset)
        {
            return;
        }
        for tab in &mut self.dashboard_tabs {
            if tab.dashboard.dataset == dataset {
                tab.embedded = false;
            }
        }
        self.release_unused_dashboards();
    }

    fn release_unused_dashboards(&mut self) {
        let mut removed_before_active = 0;
        for (index, tab) in self.dashboard_tabs.iter().enumerate() {
            if !tab.standalone
                && !tab.embedded
                && matches!(self.screen,Screen::Dashboard(active) if active > index)
            {
                removed_before_active += 1;
            }
        }
        self.dashboard_tabs
            .retain(|tab| tab.standalone || tab.embedded);
        if let Screen::Dashboard(index) = &mut self.screen {
            *index -= removed_before_active;
        }
    }

    pub(super) fn ensure_dataset_dashboard(
        &mut self,
        grid: &Entity<VirtualTable>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.embedded_dashboard(grid, cx).is_some() {
            return;
        }
        let dataset = grid.read(cx).database_name();
        let first = self.dashboards.for_dataset(dataset).next().cloned();
        self.select_dataset_dashboard(grid, first, window, cx);
    }

    /// The dataset section and a standalone tab share one runtime per dashboard id.
    pub(super) fn select_dataset_dashboard(
        &mut self,
        grid: &Entity<VirtualTable>,
        selected: Option<Dashboard>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let table = grid.read(cx);
        let dataset = table.database_name();
        if table.result_table.is_some()
            || selected
                .as_ref()
                .is_some_and(|board| board.dataset != dataset)
        {
            return;
        }
        let draft = selected.is_none();
        let dashboard = selected.unwrap_or_else(|| {
            let title = self
                .library
                .tables
                .iter()
                .find(|saved| saved.name == dataset)
                .map_or(table.title.as_str(), |saved| saved.title.as_str());
            let mut board = self.dashboards.draft(dataset, title);
            // Other dataset sections may have unsaved drafts created within this millisecond.
            while self
                .dashboard_tabs
                .iter()
                .any(|tab| tab.dashboard.id == board.id)
                || self.dashboards.get(&board.id).is_some()
            {
                board.id.push_str("_1");
            }
            board
        });
        for tab in &mut self.dashboard_tabs {
            if tab.dashboard.dataset == dataset {
                tab.embedded = tab.dashboard.id == dashboard.id;
            }
        }
        self.release_unused_dashboards();
        let index = self.ensure_dashboard_tab(dashboard, draft, window, cx);
        self.dashboard_tabs[index].embedded = true;
        self.dashboard_tabs[index].focus.focus(window, cx);
        self.pin_target = None;
        grid.update(cx, |table, cx| table.show_dashboard(window, cx));
        cx.notify();
    }

    pub(super) fn pin_analysis(
        &mut self,
        grid: &Entity<VirtualTable>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .dashboards
            .for_dataset(grid.read(cx).database_name())
            .next()
            .is_none()
        {
            self.pin_to(grid, None, window, cx);
        } else {
            self.pin_target =
                (self.pin_target != Some(grid.entity_id())).then_some(grid.entity_id());
            cx.notify();
        }
    }

    fn pin_to(
        &mut self,
        grid: &Entity<VirtualTable>,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(option) = grid.read(cx).dashboard_analysis() else {
            return;
        };
        let selected = match id {
            Some(id) => {
                let Some(board) = self.dashboards.get(id) else {
                    return;
                };
                Some(board.clone())
            }
            None => None,
        };
        self.select_dataset_dashboard(grid, selected, window, cx);
        if let Some(index) = self.embedded_dashboard(grid, cx) {
            let id = self.dashboard_tabs[index].dashboard.id.clone();
            self.add_dashboard_widget(&id, option, window, cx);
        }
    }

    pub(super) fn render_pin_target(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Screen::Table(index) = self.screen else {
            return None;
        };
        let grid = self.tables.get(index)?;
        if self.pin_target != Some(grid.entity_id()) {
            return None;
        }
        let option = grid.read(cx).dashboard_analysis()?;
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .text_sm()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(t!("dashboards.pin_target").to_string());
        for (i, board) in self
            .dashboards
            .for_dataset(grid.read(cx).database_name())
            .enumerate()
        {
            let grid = grid.clone();
            let id = board.id.clone();
            let pinned = option.already_pinned(board);
            let full = !pinned && board.widgets.len() >= MAX_DASHBOARD_WIDGETS;
            row = row.child(
                Button::new(("pin-dashboard", i))
                    .small()
                    .outline()
                    .label(if pinned {
                        format!("{} ✓", board.title)
                    } else {
                        board.title.clone()
                    })
                    .disabled(full)
                    .tooltip(if full {
                        t!("dashboards.widget_limit").to_string()
                    } else {
                        board.title.clone()
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pin_to(&grid, Some(&id), window, cx)
                    })),
            );
        }
        let grid = grid.clone();
        Some(
            row.child(
                Button::new("pin-new")
                    .small()
                    .icon(IconName::Plus)
                    .label(t!("dashboards.new").to_string())
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.pin_to(&grid, None, window, cx)
                        }),
                    ),
            )
            .child(
                Button::new("pin-close")
                    .small()
                    .ghost()
                    .icon(IconName::X)
                    .accessibility_label(t!("app.close").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pin_target = None;
                        cx.notify();
                    })),
            )
            .into_any_element(),
        )
    }

    pub(super) fn open_dashboard_by_id(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dashboard) = self.dashboards.get(dashboard_id).cloned() else {
            self.dashboard_notice = Some(t!("dashboards.not_found").to_string());
            cx.notify();
            return;
        };
        let index = self.ensure_dashboard_tab(dashboard, false, window, cx);
        self.dashboard_tabs[index].standalone = true;
        self.dashboard_tabs[index].focus.focus(window, cx);
        self.screen = Screen::Dashboard(index);
        cx.notify();
    }

    pub(super) fn dashboard_views_available(&self, board: &Dashboard) -> bool {
        board.widgets.iter().all(|w| w.view.is_empty() || matches!(self.views.details(&w.view),
            Some(csvx_service::SavedViewDetails::Dataset {dataset_id,..}) if dataset_id.eq_ignore_ascii_case(&board.dataset)))
    }

    pub(super) fn check_dashboard_title(
        &self,
        title: &str,
        except: Option<&str>,
        write: bool,
    ) -> Result<(), ServiceError> {
        if write && !self.settings.mcp_allow_write_dashboards {
            return Err(ServiceError::DashboardWriteNotAllowed);
        }
        if self.dashboards.title_taken(title, except) {
            return Err(ServiceError::InvalidInput(
                "Dashboard title already exists. Choose a unique title or use update_dashboard"
                    .into(),
            ));
        }
        Ok(())
    }

    pub(super) fn save_dashboard_edit(
        &mut self,
        edit: DashboardCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DashboardDetails, ServiceError> {
        let mut dashboard = edit.dashboard;
        self.check_dashboard_title(
            &dashboard.title,
            edit.previous.as_ref().map(|d| d.dashboard_id.as_str()),
            true,
        )?;
        if !self.dashboard_views_available(&dashboard) {
            return Err(ServiceError::InvalidInput(
                "A linked view is no longer available".into(),
            ));
        }
        let mut next = self.dashboards.clone();
        if let Some(previous) = edit.previous {
            if self.dashboards.details(&dashboard.id).as_ref() != Some(&previous) {
                return Err(ServiceError::InvalidInput(
                    "Dashboard changed during validation. Read get_dashboard and retry".into(),
                ));
            }
            let stored = next
                .get_mut(&dashboard.id)
                .ok_or_else(|| ServiceError::DashboardNotFound(dashboard.id.clone()))?;
            *stored = dashboard.clone();
        } else {
            dashboard.id = new_dashboard_id(&next.dashboards);
            while self
                .dashboard_tabs
                .iter()
                .any(|tab| tab.dashboard.id == dashboard.id)
                || next.get(&dashboard.id).is_some()
            {
                dashboard.id.push_str("_1");
            }
            next.insert(dashboard.clone());
        }
        next.save().map_err(ServiceError::InvalidInput)?;
        self.dashboards = next;
        if let Some(index) = self
            .dashboard_tabs
            .iter_mut()
            .position(|tab| tab.dashboard.id == dashboard.id)
        {
            let tab = &mut self.dashboard_tabs[index];
            tab.generation = tab.generation.wrapping_add(1);
            tab.refreshing = false;
            tab.dashboard = dashboard.clone();
            tab.runs.clear();
            self.sync_dashboard_layout(index, cx);
            self.load_dashboard_schema(index, window, cx);
        }
        Ok(dashboard.details())
    }

    pub(super) fn remove_saved_dashboard(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ServiceError> {
        let dashboard = self
            .dashboards
            .get(dashboard_id)
            .cloned()
            .ok_or_else(|| ServiceError::DashboardNotFound(dashboard_id.into()))?;
        let mut next = self.dashboards.clone();
        next.remove(dashboard_id);
        next.save().map_err(ServiceError::InvalidInput)?;
        self.dashboards = next;
        if let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard.id)
        {
            self.dashboard_tabs[index].embedded = false;
            self.close_dashboard_tab(index, cx);
            if let Some(grid) = self
                .tables
                .iter()
                .find(|grid| {
                    let table = grid.read(cx);
                    table.database_name() == dashboard.dataset && table.showing_dashboard()
                })
                .cloned()
            {
                self.ensure_dataset_dashboard(&grid, window, cx);
            }
        }

        Ok(())
    }

    fn ensure_dashboard_tab(
        &mut self,
        dashboard: Dashboard,
        draft: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard.id)
        {
            return index;
        }
        let mut tab = self.create_dashboard_tab(dashboard, window, cx);
        tab.draft = draft;
        self.dashboard_tabs.push(tab);
        let index = self.dashboard_tabs.len() - 1;
        self.load_dashboard_schema(index, window, cx);
        index
    }

    fn create_dashboard_tab(
        &mut self,
        dashboard: Dashboard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> DashboardTab {
        let filter_column = cx.new(|cx| {
            SelectState::new(
                filter_column_choices(&[]),
                Some(IndexPath::new(0)),
                window,
                cx,
            )
            .searchable(true)
        });
        let filter_op =
            cx.new(|cx| SelectState::new(filter_op_choices(), Some(IndexPath::new(0)), window, cx));
        let filter_value = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("dashboards.filter_hint").to_string())
        });
        let areas = dashboard_areas(&dashboard);
        let layout = cx.new(|cx| {
            GridLayoutState::new(cx)
                .cols(usize::from(dashboard.effective_columns()))
                .default_areas(areas)
        });
        let dashboard_id = dashboard.id.clone();
        let subscriptions = vec![
            cx.observe(&filter_op, |_, _, cx| cx.notify()),
            cx.observe(&filter_value, |_, _, cx| cx.notify()),
            cx.observe(&layout, |_, _, cx| cx.notify()),
            cx.subscribe(&layout, move |this, _, event: &GridLayoutEvent, cx| {
                if let GridLayoutEvent::Change(areas) = event {
                    this.apply_dashboard_layout(&dashboard_id, areas, cx);
                }
            }),
        ];
        DashboardTab {
            dashboard,
            standalone: false,
            embedded: false,
            draft: false,
            filters_open: false,
            focus: cx.focus_handle(),
            layout,
            _subscriptions: subscriptions,
            columns: Vec::new(),
            schema_loading: true,
            schema_error: None,
            runs: HashMap::new(),
            refreshing: false,
            generation: 0,
            add_open: false,
            presenting: false,
            filter_column,
            filter_op,
            filter_value,
            filter_error: None,
            filter_warning: None,
        }
    }

    fn load_dashboard_schema(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.dashboard_tabs.get_mut(index) else {
            return;
        };
        let dashboard_id = tab.dashboard.id.clone();
        let dataset = tab.dashboard.dataset.clone();
        tab.schema_loading = true;
        tab.schema_error = None;
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = engine
                .saved_table_info(dataset)
                .await
                .map(|info| info.columns)
                .map_err(|error| error.to_string());
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(index) = this
                    .dashboard_tabs
                    .iter()
                    .position(|tab| tab.dashboard.id == dashboard_id)
                else {
                    return;
                };
                let columns = match result {
                    Ok(columns) => {
                        this.dashboard_tabs[index].schema_error = None;
                        columns
                    }
                    Err(error) => {
                        this.dashboard_tabs[index].schema_error = Some(error);
                        Vec::new()
                    }
                };
                this.dashboard_tabs[index].schema_loading = false;
                if !columns.is_empty() {
                    this.dashboard_tabs[index].columns = columns.clone();
                    let missing = this.dashboard_tabs[index]
                        .dashboard
                        .filters
                        .iter()
                        .filter(|filter| {
                            !filter.column.is_empty()
                                && !columns
                                    .iter()
                                    .any(|column| column.name.eq_ignore_ascii_case(&filter.column))
                        })
                        .map(|filter| filter.column.clone())
                        .collect::<Vec<_>>();
                    this.dashboard_tabs[index].filter_warning = if missing.is_empty() {
                        None
                    } else {
                        Some(
                            t!(
                                "dashboards.filter_column_missing",
                                columns = missing.join(", ")
                            )
                            .to_string(),
                        )
                    };
                    let choices = filter_column_choices(&columns);
                    let select = this.dashboard_tabs[index].filter_column.clone();
                    select.update(cx, |state, cx| state.set_items(choices, window, cx));
                    this.request_dashboard_refresh(&dashboard_id, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn reload_dataset_dashboards(
        &mut self,
        dataset: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let indexes = self
            .dashboard_tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.dashboard.dataset == dataset)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        for index in indexes {
            self.load_dashboard_schema(index, window, cx);
        }
    }

    pub(super) fn request_dashboard_refresh(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        if self.dashboard_tabs[index].columns.is_empty() {
            return;
        }
        let dashboard = self.dashboard_tabs[index].dashboard.clone();
        let columns = self.dashboard_tabs[index].columns.clone();
        let mut views = HashMap::new();
        for widget in &dashboard.widgets {
            if widget.analytics.is_none()
                && let Some(view) = self.views.details(&widget.view)
            {
                views.insert(widget.view.clone(), view);
            }
        }
        let execution = DashboardExecution {
            dashboard: dashboard.details(),
            views,
        };
        let dashboard_id = dashboard.id.clone();
        let runtime = self.dashboard_tabs[index].filter_value.entity_id();
        let generation = {
            let tab = &mut self.dashboard_tabs[index];
            tab.generation = tab.generation.wrapping_add(1);
            tab.refreshing = true;
            tab.add_open = false;
            for run in tab.runs.values_mut() {
                run.loading = true;
            }
            tab.generation
        };
        let query = self.query.clone();
        cx.spawn_in(window, async move |this, cx| {
            for widget in &execution.dashboard.widgets {
                let data = query
                    .run_dashboard_widget(&columns, &execution, widget)
                    .await;
                let widget_id = widget.widget_id.clone();
                let applied = this.update(cx, |this, cx| {
                    if let Some(tab) = this
                        .dashboard_tabs
                        .iter_mut()
                        .find(|tab| tab.dashboard.id == dashboard_id)
                        && tab.generation == generation
                        && tab.filter_value.entity_id() == runtime
                    {
                        tab.runs.insert(
                            widget_id,
                            WidgetRun {
                                data: Some(data),
                                updated_at_ms: Some(now_ms()),
                                loading: false,
                            },
                        );
                        cx.notify();
                        return true;
                    }
                    false
                });
                if !matches!(applied, Ok(true)) {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this
                    .dashboard_tabs
                    .iter_mut()
                    .find(|tab| tab.dashboard.id == dashboard_id)
                    && tab.generation == generation
                    && tab.filter_value.entity_id() == runtime
                {
                    tab.refreshing = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel_dashboard_refresh(&mut self, dashboard_id: &str, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        if let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        {
            tab.generation = tab.generation.wrapping_add(1);
            tab.refreshing = false;
            for run in tab.runs.values_mut() {
                run.loading = false;
            }
            cx.notify();
        }
        engine.cancel();
    }

    pub(super) fn toggle_dashboard_add(&mut self, dashboard_id: &str, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        {
            tab.add_open = !tab.add_open;
            tab.filters_open = false;
            cx.notify();
        }
    }

    pub(super) fn toggle_dashboard_presentation(
        &mut self,
        dashboard_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        tab.presenting = !tab.presenting;
        let presenting = tab.presenting;
        let layout = tab.layout.clone();
        layout.update(cx, |state, cx| {
            state.set_draggable(!presenting, cx);
            state.set_resizable(!presenting, cx);
        });
        cx.notify();
    }

    fn sync_dashboard_layout(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.dashboard_tabs.get(index) else {
            return;
        };
        let areas = dashboard_areas(&tab.dashboard);
        let columns = usize::from(tab.dashboard.effective_columns()).max(1);
        let presenting = tab.presenting;
        let layout = tab.layout.clone();
        layout.update(cx, |state, cx| {
            state.set_cols(columns, cx);
            state.set_areas(areas, cx);
            state.set_draggable(!presenting, cx);
            state.set_resizable(!presenting, cx);
        });
    }

    fn persist_dashboard_layout_from_state(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.dashboard_tabs.get(index) else {
            return;
        };
        if !dashboard_has_saved_layout(&tab.dashboard) {
            return;
        }
        let areas = tab.layout.read(cx).areas().to_vec();
        apply_areas_to_dashboard(&mut self.dashboard_tabs[index].dashboard, &areas);
    }

    fn apply_dashboard_layout(
        &mut self,
        dashboard_id: &str,
        areas: &[GridArea],
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        apply_areas_to_dashboard(&mut self.dashboard_tabs[index].dashboard, areas);
        self.commit_dashboard(dashboard_id, cx);
    }

    pub(super) fn focus_dashboard_filter(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        {
            if tab.draft {
                return;
            }
            tab.filters_open = true;
            tab.add_open = false;
            let focus = tab.filter_value.focus_handle(cx);
            cx.notify();
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
    }

    pub(super) fn add_dashboard_widget(
        &mut self,
        dashboard_id: &str,
        option: WidgetOption,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        if option.already_pinned(&self.dashboard_tabs[index].dashboard) {
            self.dashboard_tabs[index].add_open = false;
            cx.notify();
            return;
        }
        if self.dashboard_tabs[index].dashboard.widgets.len() >= MAX_DASHBOARD_WIDGETS {
            self.dashboard_notice = Some(t!("dashboards.widget_limit").to_string());
            cx.notify();
            return;
        }
        let dashboard = &mut self.dashboard_tabs[index].dashboard;
        let id = new_widget_id(&dashboard.widgets);
        let title = unique_title(&option.title, |name| {
            dashboard
                .widgets
                .iter()
                .any(|w| w.title.to_lowercase() == name.to_lowercase())
        });
        dashboard.widgets.push(DashboardWidget {
            id,
            kind: option.kind,
            title,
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
        self.dashboard_tabs[index].add_open = false;
        self.sync_dashboard_layout(index, cx);
        self.commit_dashboard(dashboard_id, cx);
        self.request_dashboard_refresh(dashboard_id, window, cx);
    }

    pub(super) fn remove_dashboard_widget(
        &mut self,
        dashboard_id: &str,
        widget_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        self.dashboard_tabs[index]
            .dashboard
            .widgets
            .retain(|widget| widget.id != widget_id);
        self.dashboard_tabs[index].runs.remove(widget_id);
        self.sync_dashboard_layout(index, cx);
        self.persist_dashboard_layout_from_state(index, cx);
        self.commit_dashboard(dashboard_id, cx);
        self.request_dashboard_refresh(dashboard_id, window, cx);
    }

    pub(super) fn set_dashboard_columns(
        &mut self,
        dashboard_id: &str,
        columns: u8,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        self.dashboard_tabs[index].dashboard.columns = columns.clamp(1, 3);
        self.sync_dashboard_layout(index, cx);
        self.persist_dashboard_layout_from_state(index, cx);
        self.commit_dashboard(dashboard_id, cx);
    }

    fn commit_dashboard(&mut self, dashboard_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        if tab.draft {
            if tab.dashboard.widgets.is_empty() {
                return;
            }
            tab.dashboard.title = unique_title(&tab.dashboard.title, |name| {
                self.dashboards.title_taken(name, None)
            });
            self.dashboards.insert(tab.dashboard.clone());
            tab.draft = false;
        } else if let Some(stored) = self.dashboards.get_mut(dashboard_id) {
            *stored = tab.dashboard.clone();
        }
        if let Err(message) = self.dashboards.save() {
            self.dashboard_notice =
                Some(t!("dashboards.save_failed", message = message).to_string());
        }
        cx.notify();
    }

    pub(super) fn remove_dashboard_filter(
        &mut self,
        dashboard_id: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        if index < self.dashboard_tabs[tab_index].dashboard.filters.len() {
            self.dashboard_tabs[tab_index]
                .dashboard
                .filters
                .remove(index);
            self.commit_dashboard(dashboard_id, cx);
            self.request_dashboard_refresh(dashboard_id, window, cx);
        }
    }

    pub(super) fn clear_dashboard_filters(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        {
            tab.dashboard.filters.clear();
            self.commit_dashboard(dashboard_id, cx);
            self.request_dashboard_refresh(dashboard_id, window, cx);
        }
    }

    pub(super) fn open_dashboard_source(
        &mut self,
        dashboard_id: &str,
        view_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .dashboard_tabs
            .iter()
            .any(|tab| tab.dashboard.id == dashboard_id)
        {
            return;
        }
        if let Some(view) = self
            .views
            .views
            .iter()
            .find(|view| view.id == view_id)
            .cloned()
        {
            self.open_saved_view(view, window, cx);
        }
    }

    pub(super) fn open_rename_dashboard(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dashboard) = self.dashboards.get(dashboard_id) else {
            return;
        };
        let title = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("dashboards.name_hint").to_string())
        });
        title.update(cx, |input, cx| {
            input.set_value(dashboard.title.clone(), window, cx)
        });
        title.focus_handle(cx).focus(window, cx);
        self.rename_dashboard = Some(RenameDashboardDialog {
            dashboard_id: dashboard_id.to_string(),
            title,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn cancel_rename_dashboard(&mut self, cx: &mut Context<Self>) {
        self.rename_dashboard = None;
        cx.notify();
    }

    pub(super) fn open_new_sql_widget_dialog(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        tab.add_open = false;
        self.chart_settings = None;
        let title = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("dashboards.widget_name").to_string())
        });
        let sql = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .default_value("SELECT 'A' AS label, 1 AS value;")
        });
        title.focus_handle(cx).focus(window, cx);
        self.new_sql_widget = Some(NewSqlWidgetDialog {
            dashboard_id: dashboard_id.to_string(),
            widget_id: None,
            title,
            sql,
            columns: None,
            checked_sql: None,
            option: None,
            preferred: None,
            preferred_kind: DashboardWidgetKind::Metric,
            checking: false,
            converting: false,
            error: None,
        });
        self.dashboard_notice = None;
        cx.notify();
    }

    fn open_edit_sql_widget(
        &mut self,
        dashboard_id: &str,
        widget_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(widget) = self
            .dashboard_tabs
            .iter()
            .find(|tab| tab.dashboard.id == dashboard_id)
            .and_then(|tab| tab.dashboard.widgets.iter().find(|w| w.id == widget_id))
        else {
            return;
        };
        let widget_title = widget.title.clone();
        let widget_sql = widget.sql.clone().unwrap_or_default();
        let widget_kind = widget.kind;
        let preferred = WidgetOption {
            view_id: String::new(),
            title: String::new(),
            analytics: None,
            kind: widget.kind,
            measure: String::new(),
            column: widget.column.clone(),
            label_column: widget.label.clone(),
            value_column: widget.value.clone(),
            label: String::new(),
        };
        let title = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("dashboards.widget_name").to_string())
        });
        title.update(cx, |input, cx| {
            input.set_value(widget_title, window, cx);
        });
        let sql = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .default_value(widget_sql)
        });
        title.focus_handle(cx).focus(window, cx);
        self.new_sql_widget = Some(NewSqlWidgetDialog {
            dashboard_id: dashboard_id.to_string(),
            widget_id: Some(widget_id.to_string()),
            title,
            sql,
            columns: None,
            checked_sql: None,
            option: None,
            preferred: Some(preferred),
            preferred_kind: widget_kind,
            checking: false,
            converting: false,
            error: None,
        });
        self.dashboard_notice = None;
        cx.notify();
    }

    pub(super) fn cancel_new_sql_widget(&mut self, cx: &mut Context<Self>) {
        self.new_sql_widget = None;
        cx.notify();
    }

    fn check_sql_widget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.new_sql_widget.as_ref() else {
            return;
        };
        if dialog.checking {
            return;
        }
        let sql = dialog.sql.read(cx).value().trim().to_string();
        if sql.is_empty() {
            if let Some(dialog) = self.new_sql_widget.as_mut() {
                dialog.error = Some(t!("dashboards.sql_required").to_string());
            }
            cx.notify();
            return;
        }
        let dashboard_id = dialog.dashboard_id.clone();
        let widget_id = dialog.widget_id.clone();
        if let Some(dialog) = self.new_sql_widget.as_mut() {
            dialog.checking = true;
            dialog.error = None;
        }
        let query = self.query.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = query.widget_sql_schema(&sql).await;
            let _ = this.update_in(cx, |this, _, cx| {
                let Some(dialog) = this.new_sql_widget.as_mut() else {
                    return;
                };
                if dialog.dashboard_id != dashboard_id || dialog.widget_id != widget_id {
                    return;
                }
                dialog.checking = false;
                match result {
                    Ok(columns) => {
                        let options = sql_widget_options(&columns);
                        dialog.option = dialog
                            .option
                            .clone()
                            .filter(|option| options.contains(option))
                            .or_else(|| {
                                default_sql_widget_option(
                                    &options,
                                    dialog.preferred.as_ref(),
                                    dialog.preferred_kind,
                                )
                            });
                        dialog.columns = Some(columns);
                        dialog.checked_sql = Some(sql);
                        dialog.error = None;
                    }
                    Err(error) => {
                        dialog.columns = None;
                        dialog.checked_sql = None;
                        dialog.option = None;
                        dialog.error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_sql_widget_option(&mut self, option: WidgetOption, cx: &mut Context<Self>) {
        if let Some(dialog) = self.new_sql_widget.as_mut() {
            dialog.option = Some(option);
            dialog.error = None;
            cx.notify();
        }
    }

    fn confirm_sql_widget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.new_sql_widget.as_ref() else {
            return;
        };
        let sql = dialog.sql.read(cx).value().trim().to_string();
        let checked = !sql.is_empty() && dialog.checked_sql.as_deref() == Some(sql.as_str());
        let option = dialog.option.clone();
        let dashboard_id = dialog.dashboard_id.clone();
        let widget_id = dialog.widget_id.clone();
        let title = dialog.title.read(cx).value().trim().to_string();
        let columns = dialog.columns.clone();
        let mut error = if !checked {
            Some(t!("dashboards.sql_check_required").to_string())
        } else if option.is_none() {
            Some(t!("dashboards.sql_option_required").to_string())
        } else if title.chars().count() > 200 {
            Some(t!("dashboards.name_too_long").to_string())
        } else {
            None
        };
        if error.is_none()
            && let Some(widget_id) = widget_id.as_deref()
            && !title.is_empty()
            && self.dashboard_tabs.iter().any(|tab| {
                tab.dashboard.id == dashboard_id
                    && tab.dashboard.widgets.iter().any(|other| {
                        other.id != widget_id && other.title.eq_ignore_ascii_case(&title)
                    })
            })
        {
            error = Some(t!("dashboards.widget_name_taken").to_string());
        }
        if let Some(message) = error {
            if let Some(dialog) = self.new_sql_widget.as_mut() {
                dialog.error = Some(message);
            }
            cx.notify();
            return;
        }
        let Some(option) = option else {
            return;
        };
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            self.new_sql_widget = None;
            return;
        };
        if let Some(widget_id) = widget_id {
            let Some(widget) = self.dashboard_tabs[index]
                .dashboard
                .widgets
                .iter_mut()
                .find(|widget| widget.id == widget_id)
            else {
                self.new_sql_widget = None;
                return;
            };
            widget.kind = option.kind;
            if option.kind == DashboardWidgetKind::Metric {
                widget.chart = DashboardChart::default();
            } else if let Some(columns) = &columns {
                widget.chart.extra_series.retain(|name| {
                    !name.eq_ignore_ascii_case(&option.value_column)
                        && columns.iter().any(|column| {
                            column.name.eq_ignore_ascii_case(name)
                                && csvx_engine::sql::numeric_type(&column.duck_type)
                        })
                });
            }
            if !title.is_empty() {
                widget.title = title;
            }
            widget.sql = Some(sql);
            widget.view = String::new();
            widget.analytics = None;
            widget.measure = String::new();
            widget.column = option.column;
            widget.label = option.label_column;
            widget.value = option.value_column;
        } else {
            if self.dashboard_tabs[index].dashboard.widgets.len() >= MAX_DASHBOARD_WIDGETS {
                self.dashboard_notice = Some(t!("dashboards.widget_limit").to_string());
                cx.notify();
                return;
            }
            let dashboard = &mut self.dashboard_tabs[index].dashboard;
            let id = new_widget_id(&dashboard.widgets);
            let title = if title.is_empty() {
                option.title
            } else {
                title
            };
            let title = unique_title(&title, |name| {
                dashboard
                    .widgets
                    .iter()
                    .any(|widget| widget.title.to_lowercase() == name.to_lowercase())
            });
            dashboard.widgets.push(DashboardWidget {
                id,
                kind: option.kind,
                title,
                view: String::new(),
                analytics: None,
                measure: String::new(),
                sql: Some(sql),
                column: option.column,
                label: option.label_column,
                value: option.value_column,
                chart: Default::default(),
                layout: None,
            });
        }
        self.new_sql_widget = None;
        self.dashboard_notice = None;
        self.sync_dashboard_layout(index, cx);
        self.commit_dashboard(&dashboard_id, cx);
        self.request_dashboard_refresh(&dashboard_id, window, cx);
    }

    pub(super) fn render_new_sql_widget(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.new_sql_widget.as_ref()?;
        let border = cx.theme().border;
        let muted = cx.theme().muted;
        let danger = cx.theme().danger;
        let current_sql = dialog.sql.read(cx).value().trim().to_string();
        let checked = dialog.checked_sql.as_deref() == Some(current_sql.as_str());
        let columns = dialog.columns.clone().filter(|_| checked);
        let options = columns.as_ref().map(|columns| sql_widget_options(columns));
        let can_save = !dialog.checking
            && options.as_ref().is_some_and(|options| {
                dialog
                    .option
                    .as_ref()
                    .is_some_and(|option| options.contains(option))
            });
        let mut panel = div()
            .id("new-sql-widget")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().text_sm().font_weight(FontWeight::MEDIUM).child(
                            if dialog.converting {
                                t!("dashboards.edit_sql")
                            } else if dialog.widget_id.is_some() {
                                t!("dashboards.edit_sql_widget")
                            } else {
                                t!("dashboards.new_sql_widget")
                            }
                            .to_string(),
                        ),
                    )
                    .child(
                        div().w(px(260.)).child(
                            Input::new(&dialog.title)
                                .small()
                                .aria_label(t!("dashboards.widget_name").to_string()),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("sql-widget-check")
                            .small()
                            .outline()
                            .label(
                                if dialog.checking {
                                    t!("dashboards.checking")
                                } else {
                                    t!("dashboards.sql_check")
                                }
                                .to_string(),
                            )
                            .disabled(dialog.checking)
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.check_sql_widget(window, cx)
                                }),
                            ),
                    )
                    .child(
                        Button::new("sql-widget-save")
                            .small()
                            .primary()
                            .label(t!("dashboards.save").to_string())
                            .disabled(!can_save)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.confirm_sql_widget(window, cx)
                            })),
                    )
                    .child(
                        Button::new("sql-widget-cancel")
                            .small()
                            .ghost()
                            .label(t!("app.cancel").to_string())
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_new_sql_widget(cx))),
                    )
                    .when_some(dialog.error.clone(), |this, error| {
                        this.child(div().text_xs().text_color(danger).child(error))
                    }),
            )
            .child(
                div()
                    .h(px(150.))
                    .child(Editor::new(&dialog.sql).h(px(150.))),
            )
            .when(dialog.converting, |panel| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("dashboards.edit_sql_hint").to_string()),
                )
            });
        if let Some(options) = options {
            if options.is_empty() {
                panel = panel.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("dashboards.sql_widget_no_columns").to_string()),
                );
            } else {
                let mut row = div().flex().flex_wrap().gap_2();
                for (index, option) in options.into_iter().enumerate() {
                    let selected = dialog.option.as_ref().is_some_and(|chosen| {
                        chosen.kind == option.kind
                            && chosen.column.eq_ignore_ascii_case(&option.column)
                            && chosen
                                .label_column
                                .eq_ignore_ascii_case(&option.label_column)
                            && chosen
                                .value_column
                                .eq_ignore_ascii_case(&option.value_column)
                    });
                    let label = if option.kind == csvx_service::DashboardWidgetKind::Metric {
                        t!("dashboards.sql_metric", column = option.column.clone()).to_string()
                    } else {
                        t!(
                            "dashboards.sql_chart",
                            label = option.label_column.clone(),
                            value = option.value_column.clone()
                        )
                        .to_string()
                    };
                    let chosen = option.clone();
                    let button = Button::new(("sql-widget-option", index))
                        .small()
                        .label(label);
                    let button = if selected {
                        button.primary()
                    } else {
                        button.ghost()
                    };
                    row = row.child(button.on_click(cx.listener(move |this, _, _, cx| {
                        this.select_sql_widget_option(chosen.clone(), cx)
                    })));
                }
                panel = panel.child(row);
            }
        } else if !dialog.checking && dialog.error.is_none() {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("dashboards.sql_check_hint").to_string()),
            );
        }
        Some(panel.into_any_element())
    }

    pub(super) fn open_edit_widget(
        &mut self,
        dashboard_id: &str,
        widget_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.chart_settings = None;
        let Some(tab) = self
            .dashboard_tabs
            .iter()
            .find(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        let Some(widget) = tab
            .dashboard
            .widgets
            .iter()
            .find(|widget| widget.id == widget_id)
        else {
            return;
        };
        if widget.sql.is_some() {
            self.open_edit_sql_widget(dashboard_id, widget_id, window, cx);
            return;
        }
        let options = if let Some(analysis) = widget.analytics.as_deref() {
            pinned_options(analysis, &tab.columns).collect::<Vec<_>>()
        } else {
            widget_options(&self.views, &tab.dashboard.dataset, &tab.columns)
                .into_iter()
                .filter(|option| option.view_id == widget.view && option.kind == widget.kind)
                .collect()
        };
        if options.is_empty() {
            self.dashboard_notice = Some(t!("dashboards.no_sources").to_string());
            cx.notify();
            return;
        }
        let title = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("dashboards.name_hint").to_string())
        });
        title.update(cx, |input, cx| {
            input.set_value(widget.title.clone(), window, cx)
        });
        title.focus_handle(cx).focus(window, cx);
        let current = options
            .iter()
            .find(|option| {
                if widget.analytics.is_some() {
                    option.measure == widget.measure
                } else {
                    option.view_id == widget.view && option.measure == widget.measure
                }
            })
            .cloned()
            .unwrap_or_else(|| options[0].clone());
        let sql_available =
            widget_source_sql(&tab.dashboard, &tab.columns, widget, &self.views).is_some();
        self.edit_widget = Some(EditWidgetDialog {
            dashboard_id: dashboard_id.to_string(),
            widget_id: widget_id.to_string(),
            title,
            options,
            option: current,
            sql_available,
            error: None,
        });
        cx.notify();
    }

    fn open_edit_widget_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.edit_widget.as_ref() else {
            return;
        };
        let dashboard_id = dialog.dashboard_id.clone();
        let widget_id = dialog.widget_id.clone();
        let Some(tab) = self
            .dashboard_tabs
            .iter()
            .find(|tab| tab.dashboard.id == dashboard_id)
        else {
            self.edit_widget = None;
            cx.notify();
            return;
        };
        let Some(widget) = tab
            .dashboard
            .widgets
            .iter()
            .find(|widget| widget.id == widget_id)
        else {
            self.edit_widget = None;
            cx.notify();
            return;
        };
        let Some(sql_text) = widget_source_sql(&tab.dashboard, &tab.columns, widget, &self.views)
        else {
            self.dashboard_notice = Some(t!("dashboards.sql_unavailable").to_string());
            cx.notify();
            return;
        };
        let widget_title = widget.title.clone();
        let preferred_kind = widget.kind;
        let title = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("dashboards.name_hint").to_string())
        });
        title.update(cx, |input, cx| input.set_value(widget_title, window, cx));
        let sql = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("sql")
                .default_value(sql_text)
        });
        title.focus_handle(cx).focus(window, cx);
        self.edit_widget = None;
        self.chart_settings = None;
        self.new_sql_widget = Some(NewSqlWidgetDialog {
            dashboard_id,
            widget_id: Some(widget_id),
            title,
            sql,
            columns: None,
            checked_sql: None,
            option: None,
            preferred: None,
            preferred_kind,
            checking: false,
            converting: true,
            error: None,
        });
        self.dashboard_notice = None;
        cx.notify();
    }

    pub(super) fn cancel_edit_widget(&mut self, cx: &mut Context<Self>) {
        self.edit_widget = None;
        cx.notify();
    }

    fn open_chart_settings(
        &mut self,
        dashboard_id: &str,
        widget_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .dashboard_tabs
            .iter()
            .find(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        let Some(widget) = tab
            .dashboard
            .widgets
            .iter()
            .find(|widget| widget.id == widget_id && widget.kind == DashboardWidgetKind::Chart)
        else {
            return;
        };
        let sql = widget.sql.clone();
        let primary = widget.value.clone();
        let candidates = if let Some(analysis) = widget.analytics.as_deref() {
            pinned_options(analysis, &tab.columns).collect()
        } else if sql.is_none() {
            widget_options(&self.views, &tab.dashboard.dataset, &tab.columns)
                .into_iter()
                .filter(|option| option.view_id == widget.view)
                .collect()
        } else {
            Vec::new()
        };
        let candidates = candidates
            .into_iter()
            .filter(|option: &WidgetOption| {
                option.kind == DashboardWidgetKind::Chart
                    && !option.measure.eq_ignore_ascii_case(&widget.measure)
            })
            .map(|option| FilterChoice {
                key: option.measure,
                label: option.label,
            })
            .collect();
        let chart = widget.chart.clone();
        let limit = cx.new(|cx| InputState::new(window, cx));
        limit.update(cx, |input, cx| {
            input.set_value(chart.limit.to_string(), window, cx)
        });
        self.edit_widget = None;
        self.new_sql_widget = None;
        self.chart_settings = Some(ChartSettingsDialog {
            dashboard_id: dashboard_id.to_owned(),
            widget_id: widget_id.to_owned(),
            chart,
            limit: limit.clone(),
            candidates,
            loading: sql.is_some(),
            source_error: false,
            invalid_limit: false,
        });
        if let Some(sql) = sql {
            let query = self.query.clone();
            cx.spawn_in(window, async move |this, cx| {
                let columns = query.widget_sql_schema(&sql).await;
                let _ = this.update_in(cx, |this, _, cx| {
                    let Some(dialog) = this
                        .chart_settings
                        .as_mut()
                        .filter(|dialog| dialog.limit == limit)
                    else {
                        return;
                    };
                    dialog.loading = false;
                    match columns {
                        Ok(columns) => {
                            dialog.candidates = columns
                                .into_iter()
                                .filter(|column| {
                                    !column.name.eq_ignore_ascii_case(&primary)
                                        && csvx_engine::sql::numeric_type(&column.duck_type)
                                })
                                .map(|column| FilterChoice {
                                    label: column.name.clone(),
                                    key: column.name,
                                })
                                .collect();
                        }
                        Err(_) => dialog.source_error = true,
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn save_chart_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.chart_settings.as_mut() else {
            return;
        };
        let value = dialog.limit.read(cx).value();
        let Some(limit) = value
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|value| (1..=MAX_DASHBOARD_CHART_POINTS).contains(value))
        else {
            dialog.invalid_limit = true;
            cx.notify();
            return;
        };
        let dashboard_id = dialog.dashboard_id.clone();
        let widget_id = &dialog.widget_id;
        if let Some(widget) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
            .and_then(|tab| {
                tab.dashboard.widgets.iter_mut().find(|widget| {
                    &widget.id == widget_id && widget.kind == DashboardWidgetKind::Chart
                })
            })
        {
            let mut chart = dialog.chart.clone();
            chart.limit = limit;
            if !chart.kind.supports_multiple_series() {
                chart.extra_series.clear();
            }
            widget.chart = chart;
        }
        self.chart_settings = None;
        self.commit_dashboard(&dashboard_id, cx);
        self.request_dashboard_refresh(&dashboard_id, window, cx);
        cx.notify();
    }

    pub(super) fn render_chart_settings(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.chart_settings.as_ref()?;
        let tab = self.active_dashboard(cx)?;
        if tab.dashboard.id != dialog.dashboard_id {
            return None;
        }
        let widget = tab
            .dashboard
            .widgets
            .iter()
            .find(|widget| widget.id == dialog.widget_id)?;
        let muted = cx.theme().muted_foreground;
        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(t!("dashboards.chart_settings").to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(widget.title.clone()),
            );
        for (i, (kind, key)) in [
            (
                DashboardChartKind::HorizontalBar,
                "dashboards.chart_horizontal",
            ),
            (DashboardChartKind::VerticalBar, "dashboards.chart_vertical"),
            (
                DashboardChartKind::StackedPercent,
                "dashboards.chart_stacked_percent",
            ),
            (DashboardChartKind::Line, "dashboards.chart_line"),
            (DashboardChartKind::Pie, "dashboards.chart_pie"),
        ]
        .into_iter()
        .enumerate()
        {
            let button = Button::new(("chart-type", i))
                .xsmall()
                .label(t!(key).to_string());
            let button = if dialog.chart.kind == kind {
                button.primary()
            } else {
                button.outline()
            };
            controls = controls.child(button.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(dialog) = this.chart_settings.as_mut() {
                    dialog.chart.kind = kind;
                }
                cx.notify();
            })));
        }
        let limit_label = t!("dashboards.chart_limit").to_string();
        controls = controls
            .child(div().text_xs().text_color(muted).child(limit_label.clone()))
            .child(
                div()
                    .w(px(60.))
                    .child(Input::new(&dialog.limit).small().aria_label(limit_label)),
            )
            .child(
                Button::new("chart-settings-save")
                    .small()
                    .primary()
                    .label(t!("dashboards.save").to_string())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.save_chart_settings(window, cx)),
                    ),
            )
            .child(
                Button::new("chart-settings-cancel")
                    .small()
                    .ghost()
                    .label(t!("app.cancel").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chart_settings = None;
                        cx.notify();
                    })),
            );
        let mut panel = div()
            .id("chart-settings")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted.opacity(0.4))
            .child(controls);
        if dialog.invalid_limit {
            panel = panel.child(
                div().text_xs().text_color(cx.theme().danger).child(
                    t!(
                        "dashboards.chart_limit_invalid",
                        limit = MAX_DASHBOARD_CHART_POINTS
                    )
                    .to_string(),
                ),
            );
        }
        if dialog.chart.kind.supports_multiple_series() {
            let extra_series_key = match dialog.chart.kind {
                DashboardChartKind::Line => "dashboards.chart_extra_series",
                _ => "dashboards.chart_extra_segments",
            };
            let mut series = div().flex().flex_wrap().items_center().gap_2().child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!(extra_series_key).to_string()),
            );
            let mut candidates = dialog.candidates.clone();
            for name in &dialog.chart.extra_series {
                if !candidates
                    .iter()
                    .any(|choice| choice.key.eq_ignore_ascii_case(name))
                {
                    candidates.push(FilterChoice {
                        key: name.clone(),
                        label: name.clone(),
                    });
                }
            }
            for (i, choice) in candidates.into_iter().enumerate() {
                let selected = dialog
                    .chart
                    .extra_series
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(&choice.key));
                let button = Button::new(("chart-series", i))
                    .xsmall()
                    .label(choice.label);
                let button = if selected {
                    button.primary()
                } else {
                    button.outline()
                };
                series = series.child(
                    button
                        .disabled(
                            !selected
                                && dialog.chart.extra_series.len()
                                    >= MAX_DASHBOARD_CHART_SERIES - 1,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(dialog) = this.chart_settings.as_mut() {
                                let selected = &mut dialog.chart.extra_series;
                                if selected
                                    .iter()
                                    .any(|name| name.eq_ignore_ascii_case(&choice.key))
                                {
                                    selected.retain(|name| !name.eq_ignore_ascii_case(&choice.key));
                                } else if selected.len() < MAX_DASHBOARD_CHART_SERIES - 1 {
                                    selected.push(choice.key.clone());
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            let status = if dialog.loading {
                Some("dashboards.loading_widget")
            } else if dialog.source_error {
                Some("dashboards.chart_series_unavailable")
            } else if dialog.candidates.is_empty() {
                Some("dashboards.chart_series_none")
            } else {
                None
            };
            panel = panel.child(series.when_some(status, |row, key| {
                row.child(div().text_xs().text_color(muted).child(t!(key).to_string()))
            }));
        }
        Some(panel.into_any_element())
    }

    pub(super) fn confirm_edit_widget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.edit_widget.as_ref() else {
            return;
        };
        let title = dialog.title.read(cx).value().trim().to_string();
        let dashboard_id = dialog.dashboard_id.clone();
        let widget_id = dialog.widget_id.clone();
        let option = dialog.option.clone();
        let mut error = None;
        if title.is_empty() {
            error = Some(t!("dashboards.name_required").to_string());
        } else if title.chars().count() > 200 {
            error = Some(t!("dashboards.name_too_long").to_string());
        } else if self
            .dashboard_tabs
            .iter()
            .find(|tab| tab.dashboard.id == dashboard_id)
            .is_some_and(|tab| {
                tab.dashboard.widgets.iter().any(|widget| {
                    widget.id != widget_id && widget.title.eq_ignore_ascii_case(&title)
                })
            })
        {
            error = Some(t!("dashboards.widget_name_taken").to_string());
        } else if !dialog.options.contains(&option) {
            error = Some(t!("dashboards.measure_required").to_string());
        }
        if let Some(message) = error {
            if let Some(dialog) = self.edit_widget.as_mut() {
                dialog.error = Some(message);
            }
            cx.notify();
            return;
        }
        if let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
            && let Some(widget) = tab
                .dashboard
                .widgets
                .iter_mut()
                .find(|widget| widget.id == widget_id)
        {
            widget.title = title;
            widget.view = option.view_id;
            widget.analytics = option.analytics;
            widget.measure = option.measure;
            widget
                .chart
                .extra_series
                .retain(|name| !name.eq_ignore_ascii_case(&widget.measure));
            widget.column = option.column;
            widget.label = option.label_column;
            widget.value = option.value_column;
        }
        self.commit_dashboard(&dashboard_id, cx);
        self.edit_widget = None;
        self.request_dashboard_refresh(&dashboard_id, window, cx);
        cx.notify();
    }

    pub(super) fn confirm_rename_dashboard(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.rename_dashboard.as_ref() else {
            return;
        };
        let title = dialog.title.read(cx).value().trim().to_string();
        let dashboard_id = dialog.dashboard_id.clone();
        let mut error = None;
        if title.is_empty() {
            error = Some(t!("dashboards.name_required").to_string());
        } else if title.chars().count() > 200 {
            error = Some(t!("dashboards.name_too_long").to_string());
        } else if self.dashboards.title_taken(&title, Some(&dashboard_id)) {
            error = Some(t!("dashboards.name_taken").to_string());
        }
        if let Some(message) = error {
            if let Some(dialog) = self.rename_dashboard.as_mut() {
                dialog.error = Some(message);
            }
            cx.notify();
            return;
        }
        if let Some(dashboard) = self.dashboards.get_mut(&dashboard_id) {
            dashboard.title = title.clone();
        }
        if let Some(tab) = self
            .dashboard_tabs
            .iter_mut()
            .find(|tab| tab.dashboard.id == dashboard_id)
        {
            tab.dashboard.title = title;
        }
        if let Err(message) = self.dashboards.save() {
            self.dashboard_notice =
                Some(t!("dashboards.save_failed", message = message).to_string());
        }
        self.rename_dashboard = None;
        cx.notify();
    }

    pub(super) fn delete_dashboard(
        &mut self,
        dashboard: Dashboard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmation = window.prompt(
            PromptLevel::Warning,
            &t!("dashboards.confirm_delete", title = dashboard.title),
            Some(&t!("dashboards.delete_detail")),
            &[
                PromptButton::cancel(t!("app.cancel").to_string()),
                PromptButton::new(t!("dashboards.delete").to_string()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = matches!(confirmation.await, Ok(1));
            let _ = this.update_in(cx, |this, window, cx| {
                if !confirmed {
                    return;
                }
                if let Err(message) = this.remove_saved_dashboard(&dashboard.id, window, cx) {
                    this.dashboard_notice = Some(
                        t!("dashboards.save_failed", message = message.to_string()).to_string(),
                    );
                    cx.notify();
                    return;
                }
                this.dashboard_notice =
                    Some(t!("dashboards.deleted", title = dashboard.title).to_string());
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn close_dashboard_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.dashboard_tabs.get_mut(index) else {
            return;
        };
        if self
            .chart_settings
            .as_ref()
            .is_some_and(|dialog| dialog.dashboard_id == tab.dashboard.id)
        {
            self.chart_settings = None;
        }
        tab.standalone = false;
        if matches!(self.screen,Screen::Dashboard(current) if current==index) {
            self.screen = self
                .dashboard_tabs
                .iter()
                .rposition(|tab| tab.standalone)
                .map_or(Screen::Library, Screen::Dashboard);
        }
        self.release_unused_dashboards();
        self.save_session(cx);
        cx.notify();
    }

    pub(super) fn render_rename_dashboard(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.rename_dashboard.as_ref()?;
        let border = cx.theme().border;
        let muted = cx.theme().muted;
        let danger = cx.theme().danger;
        Some(
            div()
                .id("rename-dashboard-bar")
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(border)
                .bg(muted.opacity(0.4))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t!("dashboards.rename").to_string()),
                )
                .child(
                    div().w(px(300.)).child(
                        Input::new(&dialog.title)
                            .small()
                            .aria_label(t!("dashboards.name").to_string()),
                    ),
                )
                .child(div().flex_1())
                .child(
                    Button::new("rename-dashboard-confirm")
                        .small()
                        .primary()
                        .label(t!("dashboards.save").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_rename_dashboard(cx))),
                )
                .child(
                    Button::new("rename-dashboard-cancel")
                        .small()
                        .ghost()
                        .label(t!("app.cancel").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_rename_dashboard(cx))),
                )
                .when_some(dialog.error.clone(), |this, error| {
                    this.child(div().text_xs().text_color(danger).child(error))
                })
                .into_any_element(),
        )
    }

    pub(super) fn render_edit_widget(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.edit_widget.as_ref()?;
        let border = cx.theme().border;
        let muted = cx.theme().muted;
        let danger = cx.theme().danger;
        let mut bar = div()
            .id("edit-widget-bar")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.4))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(t!("dashboards.edit_widget").to_string()),
            )
            .child(
                div().w(px(220.)).child(
                    Input::new(&dialog.title)
                        .small()
                        .aria_label(t!("dashboards.name").to_string()),
                ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("dashboards.measure").to_string()),
            );
        for (index, option) in dialog.options.iter().enumerate() {
            let picked = option.clone();
            let selected = dialog.option == *option;
            let button = Button::new(("edit-widget-measure", index))
                .xsmall()
                .label(option.label.clone());
            let button = if selected {
                button.primary()
            } else {
                button.outline()
            };
            bar = bar.child(button.on_click(cx.listener(move |this, _, _, cx| {
                if let Some(dialog) = this.edit_widget.as_mut() {
                    dialog.option = picked.clone();
                }
                cx.notify();
            })));
        }
        let sql_available = dialog.sql_available;
        bar =
            bar.child(div().flex_1())
                .when(sql_available, |bar| {
                    bar.child(
                        Button::new("edit-widget-sql")
                            .small()
                            .outline()
                            .label(t!("dashboards.edit_sql").to_string())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_edit_widget_sql(window, cx)
                            })),
                    )
                })
                .child(
                    Button::new("edit-widget-save")
                        .small()
                        .primary()
                        .label(t!("dashboards.save").to_string())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.confirm_edit_widget(window, cx)),
                        ),
                )
                .child(
                    Button::new("edit-widget-cancel")
                        .small()
                        .ghost()
                        .label(t!("app.cancel").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_edit_widget(cx))),
                )
                .when_some(dialog.error.clone(), |this, error| {
                    this.child(div().text_xs().text_color(danger).child(error))
                });
        Some(bar.into_any_element())
    }

    pub(super) fn render_dashboard_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.dashboard_notice.clone()?;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_1()
                .bg(cx.theme().primary.opacity(0.12))
                .text_xs()
                .child(div().flex_1().child(notice))
                .child(
                    Button::new("dashboard-notice-close")
                        .xsmall()
                        .ghost()
                        .icon(IconName::X)
                        .accessibility_label(t!("app.close").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dashboard_notice = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn dashboard_heading(&self, tab: &DashboardTab, cx: &mut Context<Self>) -> AnyElement {
        let title = tab.dashboard.title.clone();
        let dataset = &tab.dashboard.dataset;
        let boards = self
            .dashboards
            .for_dataset(dataset)
            .map(|board| (board.id.clone(), board.title.clone()))
            .collect::<Vec<_>>();
        if tab.presenting
            || !matches!(self.screen, Screen::Table(_))
            || (tab.draft && boards.is_empty())
        {
            return div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .max_w(px(280.))
                .truncate()
                .child(title)
                .into_any_element();
        }
        let current = tab.dashboard.id.clone();
        let workspace = cx.weak_entity();
        Button::new("dashboard-switch")
            .small()
            .ghost()
            .max_w(px(280.))
            .label(format!("{title}  ▾"))
            .dropdown_menu(move |mut menu, _, _| {
                for (id, title) in &boards {
                    let workspace = workspace.clone();
                    let id = id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(title.clone())
                            .checked(id == current)
                            .on_click(move |_, window, cx| {
                                let _ = workspace.update(cx, |this, cx| {
                                    if let Screen::Table(i) = this.screen
                                        && let Some(grid) = this.tables.get(i).cloned()
                                        && let Some(board) = this.dashboards.get(&id).cloned()
                                    {
                                        this.select_dataset_dashboard(
                                            &grid,
                                            Some(board),
                                            window,
                                            cx,
                                        );
                                    }
                                });
                            }),
                    );
                }
                let workspace = workspace.clone();
                menu.separator().item(
                    PopupMenuItem::new(t!("dashboards.new").to_string()).on_click(
                        move |_, window, cx| {
                            let _ = workspace.update(cx, |this, cx| {
                                if let Screen::Table(i) = this.screen
                                    && let Some(grid) = this.tables.get(i).cloned()
                                {
                                    this.select_dataset_dashboard(&grid, None, window, cx);
                                }
                            });
                        },
                    ),
                )
            })
            .into_any_element()
    }

    fn dashboard_menu(&self, dashboard: &Dashboard, cx: &mut Context<Self>) -> AnyElement {
        let id = dashboard.id.clone();
        let columns = dashboard.effective_columns();
        let workspace = cx.weak_entity();
        Button::new("dashboard-menu")
            .small()
            .ghost()
            .label("⋯")
            .accessibility_label(t!("dashboards.more").to_string())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let target = workspace.clone();
                let rename = id.clone();
                let mut menu = menu
                    .item(
                        PopupMenuItem::new(t!("dashboards.rename").to_string()).on_click(
                            move |_, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    this.open_rename_dashboard(&rename, window, cx)
                                });
                            },
                        ),
                    )
                    .separator()
                    .label(t!("dashboards.columns").to_string());
                for n in 1..=3 {
                    let target = workspace.clone();
                    let id = id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(n.to_string())
                            .checked(columns == n)
                            .on_click(move |_, _, cx| {
                                let _ = target
                                    .update(cx, |this, cx| this.set_dashboard_columns(&id, n, cx));
                            }),
                    );
                }
                let target = workspace.clone();
                let delete = id.clone();
                menu.separator().item(
                    PopupMenuItem::new(t!("dashboards.delete").to_string()).on_click(
                        move |_, window, cx| {
                            let _ = target.update(cx, |this, cx| {
                                if let Some(board) = this.dashboards.get(&delete).cloned() {
                                    this.delete_dashboard(board, window, cx);
                                }
                            });
                        },
                    ),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_dashboard(
        &self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tab) = self.dashboard_tabs.get(index) else {
            return div().into_any_element();
        };
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().warning;
        let background = cx.theme().background;
        let dashboard_id = tab.dashboard.id.clone();
        let refresh_id = dashboard_id.clone();
        let add_id = dashboard_id.clone();
        let filter_id = dashboard_id.clone();
        let present_id = dashboard_id.clone();
        let exit_id = dashboard_id.clone();
        let retry_id = dashboard_id.clone();
        let narrow = window.viewport_size().width < px(760.);
        let dataset_title = self
            .library
            .tables
            .iter()
            .find(|table| table.name == tab.dashboard.dataset)
            .map(|table| table.title.clone())
            .unwrap_or_else(|| tab.dashboard.dataset.clone());

        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .child(self.dashboard_heading(tab, cx))
            .when(matches!(self.screen, Screen::Dashboard(_)), |row| {
                row.child(div().text_xs().text_color(muted).child(dataset_title))
            })
            .child(div().flex_1());

        if !tab.draft {
            header = header
                .child(
                    Button::new("dashboard-filters")
                        .small()
                        .ghost()
                        .icon(IconName::ListFilter)
                        .label(t!("dashboards.filters").to_string())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(tab) = this
                                .dashboard_tabs
                                .iter_mut()
                                .find(|tab| tab.dashboard.id == filter_id)
                            {
                                tab.filters_open = !tab.filters_open;
                                tab.add_open = false;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("dashboard-refresh")
                        .small()
                        .ghost()
                        .icon(IconName::RefreshCw)
                        .tooltip(t!("dashboards.refresh").to_string())
                        .accessibility_label(t!("dashboards.refresh").to_string())
                        .disabled(tab.schema_loading || tab.columns.is_empty())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.request_dashboard_refresh(&refresh_id, window, cx)
                        })),
                )
                .when(tab.refreshing, |this| {
                    let id = tab.dashboard.id.clone();
                    this.child(
                        Button::new("dashboard-cancel")
                            .small()
                            .ghost()
                            .label(t!("app.cancel").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.cancel_dashboard_refresh(&id, cx)
                            })),
                    )
                })
                .when(!tab.presenting, |this| {
                    this.when(!tab.dashboard.widgets.is_empty(), |row| {
                        row.child(
                            Button::new("dashboard-add-widget")
                                .small()
                                .primary()
                                .icon(IconName::Plus)
                                .label(t!("dashboards.add_widget").to_string())
                                .disabled(tab.dashboard.widgets.len() >= MAX_DASHBOARD_WIDGETS)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_dashboard_add(&add_id, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("dashboard-present")
                            .small()
                            .ghost()
                            .icon(IconName::Maximize2)
                            .tooltip(t!("dashboards.present").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_dashboard_presentation(&present_id, cx)
                            })),
                    )
                    .child(self.dashboard_menu(&tab.dashboard, cx))
                })
                .when(tab.presenting, |this| {
                    this.child(
                        Button::new("dashboard-exit-present")
                            .small()
                            .outline()
                            .icon(IconName::Minimize2)
                            .label(t!("dashboards.exit_present").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_dashboard_presentation(&exit_id, cx)
                            })),
                    )
                });
        }
        let filter_bar = (tab.filters_open || !tab.dashboard.filters.is_empty())
            .then(|| self.render_dashboard_filters(index, cx));
        let add_panel = if tab.add_open && !tab.presenting && !tab.dashboard.widgets.is_empty() {
            Some(self.render_dashboard_add_panel(index, cx))
        } else {
            None
        };
        let body = if let Some(error) = &tab.schema_error {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .large()
                        .text_color(warning),
                )
                .child(div().text_sm().child(error.clone()))
                .child(
                    Button::new("dashboard-retry-schema")
                        .small()
                        .outline()
                        .label(t!("dashboards.retry").to_string())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(index) = this
                                .dashboard_tabs
                                .iter()
                                .position(|tab| tab.dashboard.id == retry_id)
                            {
                                this.load_dashboard_schema(index, window, cx);
                            }
                        })),
                )
                .into_any_element()
        } else if tab.schema_loading || tab.columns.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(t!("dashboards.loading").to_string())
                .into_any_element()
        } else if tab.dashboard.widgets.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(Icon::new(IconName::ChartColumn).large().text_color(muted))
                .child(div().text_sm().child(t!("dashboards.empty").to_string()))
                .when(!tab.presenting, |body| {
                    body.child(self.render_dashboard_add_panel(index, cx))
                })
                .into_any_element()
        } else {
            let mut layout = component_grid_layout("dashboard-grid-layout", &tab.layout, cx)
                .row_height(rems(8.))
                .accessibility_label(t!("dashboards.grid").to_string())
                .when(narrow, |layout| layout.reflow(1));
            for (position, widget) in tab.dashboard.widgets.iter().enumerate() {
                layout = layout.item(
                    GridItem::new(widget.id.clone())
                        .accessibility_label(widget.title.clone())
                        .drag_handle_only(true)
                        .rounded_md()
                        .child(self.render_dashboard_card(index, position, widget, window, cx)),
                );
            }
            div()
                .id("dashboard-grid")
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p_4()
                .child(layout)
                .into_any_element()
        };

        let mut root = div()
            .id("dashboard-screen")
            .track_focus(&tab.focus)
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(background)
            .child(header)
            .when_some(filter_bar, |root, bar| root.child(bar))
            .when_some(add_panel, |this, panel| this.child(panel))
            .child(body);
        if tab.presenting {
            let id = tab.dashboard.id.clone();
            root = root.capture_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.toggle_dashboard_presentation(&id, cx);
                    cx.stop_propagation();
                }
            }));
        }
        root.into_any_element()
    }

    fn render_dashboard_filters(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(tab) = self.dashboard_tabs.get(index) else {
            return div().into_any_element();
        };
        let border = cx.theme().border;
        let muted = cx.theme().muted;
        let muted_foreground = cx.theme().muted_foreground;
        let background = cx.theme().background;
        let danger = cx.theme().danger;
        let warning_color = cx.theme().warning;
        let dashboard_id = tab.dashboard.id.clone();
        let add_id = dashboard_id.clone();
        let selected_op = tab
            .filter_op
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or_default();
        let needs_value = !matches!(selected_op.as_str(), "is_null" | "is_not_null");
        let has_value = !tab.filter_value.read(cx).value().trim().is_empty();
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .bg(muted.opacity(0.18))
            .when(tab.filters_open, |row| {
                row.child(
                    Icon::new(IconName::ListFilter)
                        .small()
                        .text_color(muted_foreground),
                )
                .child(
                    div().w(px(170.)).child(
                        Select::new(&tab.filter_column)
                            .id("dashboard-filter-column")
                            .small()
                            .menu_width(px(240.))
                            .search_placeholder(t!("table.find_column").to_string())
                            .accessibility_label(t!("dashboards.filter_column").to_string()),
                    ),
                )
                .child(
                    div().w(px(150.)).child(
                        Select::new(&tab.filter_op)
                            .id("dashboard-filter-op")
                            .small()
                            .menu_width(px(220.))
                            .accessibility_label(t!("dashboards.filter_op").to_string()),
                    ),
                )
                .child(
                    div().w(px(220.)).child(
                        Input::new(&tab.filter_value)
                            .small()
                            .aria_label(t!("dashboards.filter_value").to_string()),
                    ),
                )
                .child(
                    Button::new("dashboard-filter-add")
                        .small()
                        .primary()
                        .label(t!("dashboards.filter_add").to_string())
                        .disabled(needs_value && !has_value)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_dashboard_filter_with_window(&add_id, window, cx)
                        })),
                )
            })
            .when(!tab.dashboard.filters.is_empty(), |this| {
                let id = tab.dashboard.id.clone();
                this.child(
                    Button::new("dashboard-filter-clear")
                        .small()
                        .ghost()
                        .label(t!("dashboards.filter_clear").to_string())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.clear_dashboard_filters(&id, window, cx)
                        })),
                )
            });
        for (filter_index, filter) in tab.dashboard.filters.iter().enumerate() {
            let id = tab.dashboard.id.clone();
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .bg(background)
                    .text_xs()
                    .child(filter_text(filter))
                    .child(
                        Button::new(("dashboard-filter-remove", filter_index))
                            .xsmall()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(
                                t!("dashboards.filter_remove", filter = filter_text(filter))
                                    .to_string(),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_dashboard_filter(&id, filter_index, window, cx)
                            })),
                    ),
            );
        }
        if tab.filters_open
            && let Some(error) = &tab.filter_error
        {
            bar = bar.child(div().text_xs().text_color(danger).child(error.clone()));
        }
        if let Some(warning) = &tab.filter_warning {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(warning_color)
                    .child(warning.clone()),
            );
        }
        bar.into_any_element()
    }

    fn render_dashboard_add_panel(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let tab = &self.dashboard_tabs[index];
        let dataset = &tab.dashboard.dataset;
        let grid = match self.screen {
            Screen::Table(i) => self.tables.get(i),
            _ => self
                .tables
                .iter()
                .find(|table| table.read(cx).database_name() == dataset),
        };
        let empty = tab.dashboard.widgets.is_empty();
        let mut row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .when(empty, |row| row.justify_center())
            .when(!empty, |row| {
                row.border_b_1().border_color(cx.theme().border)
            });
        if let Some(option) = grid.and_then(|grid| grid.read(cx).dashboard_analysis())
            && !option.already_pinned(&tab.dashboard)
        {
            let id = tab.dashboard.id.clone();
            row = row.child(
                Button::new("dashboard-current")
                    .small()
                    .primary()
                    .icon(IconName::Plus)
                    .label(t!("dashboards.current").to_string())
                    .tooltip(option.title.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.add_dashboard_widget(&id, option.clone(), window, cx)
                    })),
            );
        }
        let count = if matches!(self.screen, Screen::Table(_)) {
            grid.map(|grid| grid.read(cx).dashboard_count())
        } else {
            None
        }
        .unwrap_or_else(|| row_count_option(GridQuery::default()));
        let id = tab.dashboard.id.clone();
        let dataset = dataset.clone();
        row = row
            .when(!count.already_pinned(&tab.dashboard), |row| {
                row.child(
                    Button::new("dashboard-count")
                        .small()
                        .outline()
                        .label(count.label.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add_dashboard_widget(&id, count.clone(), window, cx)
                        })),
                )
            })
            .child(
                Button::new("dashboard-analyze")
                    .small()
                    .outline()
                    .icon(IconName::ChartColumn)
                    .label(t!("dashboards.create_chart").to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Screen::Table(i) = this.screen
                            && let Some(grid) = this.tables.get(i)
                        {
                            grid.update(cx, |grid, cx| grid.show_analysis(window, cx));
                        } else if let Some(table) = this
                            .library
                            .tables
                            .iter()
                            .find(|table| table.name == dataset)
                            .cloned()
                        {
                            this.open_saved_table(table, Destination::Analysis, window, cx);
                        }
                    })),
            );
        let id = tab.dashboard.id.clone();
        row = row.child(
            Button::new("dashboard-from-sql")
                .small()
                .ghost()
                .label(t!("dashboards.from_sql").to_string())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_new_sql_widget_dialog(&id, window, cx)
                })),
        );
        let options = widget_options(&self.views, &tab.dashboard.dataset, &tab.columns);
        if !options.is_empty() {
            let target = cx.weak_entity();
            let id = tab.dashboard.id.clone();
            row = row.child(
                Button::new("dashboard-from-view")
                    .small()
                    .ghost()
                    .label(t!("dashboards.from_view").to_string())
                    .dropdown_menu(move |mut menu, _, _| {
                        for option in &options {
                            let option = option.clone();
                            let target = target.clone();
                            let id = id.clone();
                            menu = menu.item(PopupMenuItem::new(option.label.clone()).on_click(
                                move |_, window, cx| {
                                    let _ = target.update(cx, |this, cx| {
                                        this.add_dashboard_widget(&id, option.clone(), window, cx)
                                    });
                                },
                            ));
                        }
                        menu
                    }),
            );
        }
        if !empty {
            let id = tab.dashboard.id.clone();
            row = row.child(div().flex_1()).child(
                Button::new("dashboard-add-close")
                    .small()
                    .ghost()
                    .icon(IconName::X)
                    .accessibility_label(t!("app.close").to_string())
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_dashboard_add(&id, cx)),
                    ),
            );
        }
        row.into_any_element()
    }

    fn render_dashboard_card(
        &self,
        tab_index: usize,
        position: usize,
        widget: &DashboardWidget,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &self.dashboard_tabs[tab_index];
        let columns = if window.viewport_size().width < px(760.) {
            1
        } else {
            usize::from(tab.dashboard.effective_columns()).max(1)
        };
        let layout = widget_layouts(&tab.dashboard)
            .get(position)
            .copied()
            .unwrap_or_default()
            .clamped(columns);
        let gap = cx.theme().spacing_tokens().md.as_f32();
        let grid_width = (window.viewport_size().width.as_f32() - 32.).max(1.);
        let column_width =
            ((grid_width - gap * columns.saturating_sub(1) as f32) / columns as f32).max(1.);
        let card_width =
            column_width * layout.col_span as f32 + gap * layout.col_span.saturating_sub(1) as f32;
        let chart_width = (card_width - 2. - 16. - 32.).max(40.);
        let border = cx.theme().border;
        let background = cx.theme().background;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let dashboard_id = tab.dashboard.id.clone();
        let run = tab.runs.get(&widget.id);
        let loading = run.is_none_or(|run| run.loading);
        let updated = updated_text(run.and_then(|run| run.updated_at_ms));
        let widget_id = widget.id.clone();
        let view_id = widget.view.clone();
        let measure = if !widget.column.is_empty() {
            widget.column.clone()
        } else if !widget.label.is_empty() || !widget.value.is_empty() {
            format!("{} → {}", widget.label, widget.value)
        } else if widget.measure.is_empty() {
            t!("dashboards.rows").to_string()
        } else if let Some(aggregate) = widget
            .analytics
            .as_ref()
            .and_then(|query| query.aggregates.iter().find(|a| a.alias == widget.measure))
        {
            crate::dashboards::aggregate_expression(aggregate)
        } else {
            widget.measure.clone()
        };
        let mut card = div()
            .size_full()
            .flex()
            .flex_col()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(background)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        grid_drag_handle(&tab.layout, widget.id.clone())
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(widget.title.clone()),
                            )
                            .when(!widget.title.starts_with(&measure), |col| {
                                col.child(
                                    div().text_xs().text_color(muted).truncate().child(measure),
                                )
                            }),
                    )
                    .when(!tab.presenting, |this| {
                        let edit_dashboard = dashboard_id.clone();
                        let edit_widget = widget_id.clone();
                        let chart_dashboard = dashboard_id.clone();
                        let chart_widget = widget_id.clone();
                        let open_dashboard = dashboard_id.clone();
                        let open_view = view_id.clone();
                        let copy_widget = widget_id.clone();
                        let remove_dashboard = dashboard_id.clone();
                        let remove_widget = widget_id.clone();
                        this.child(
                            Button::new(("dashboard-widget-edit", position))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Pencil)
                                .tooltip(t!("dashboards.edit_widget").to_string())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_edit_widget(&edit_dashboard, &edit_widget, window, cx)
                                })),
                        )
                        .when(widget.kind == DashboardWidgetKind::Chart, |row| {
                            row.child(
                                Button::new(("dashboard-chart-settings", position))
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::ChartColumn)
                                    .tooltip(t!("dashboards.chart_settings").to_string())
                                    .accessibility_label(
                                        t!("dashboards.chart_settings").to_string(),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_chart_settings(
                                            &chart_dashboard,
                                            &chart_widget,
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                        })
                        .when(
                            widget.analytics.is_none() && !widget.view.is_empty(),
                            |row| {
                                row.child(
                                    Button::new(("dashboard-widget-open", position))
                                        .xsmall()
                                        .ghost()
                                        .label("↗".to_string())
                                        .tooltip(t!("dashboards.open_source").to_string())
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_dashboard_source(
                                                &open_dashboard,
                                                &open_view,
                                                window,
                                                cx,
                                            )
                                        })),
                                )
                            },
                        )
                        .child(
                            Button::new(("dashboard-widget-copy", position))
                                .xsmall()
                                .ghost()
                                .icon(IconName::Copy)
                                .tooltip(t!("dashboards.copy_widget_id").to_string())
                                .accessibility_label(t!("dashboards.copy_widget_id").to_string())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_widget.clone(),
                                    ));
                                    this.dashboard_notice = Some(
                                        t!("dashboards.widget_id_copied", id = copy_widget.clone())
                                            .to_string(),
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("dashboard-widget-remove", position))
                                .xsmall()
                                .ghost()
                                .icon(IconName::X)
                                .tooltip(t!("dashboards.remove_widget").to_string())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.remove_dashboard_widget(
                                        &remove_dashboard,
                                        &remove_widget,
                                        window,
                                        cx,
                                    )
                                })),
                        )
                    }),
            );

        let body = if loading && run.is_none() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(muted)
                .child(t!("dashboards.loading_widget").to_string())
                .into_any_element()
        } else if let Some(run) = run {
            if let Some(data) = &run.data {
                match data {
                    DashboardWidgetData::Metric {
                        value,
                        is_null,
                        error,
                        ..
                    } => {
                        if let Some(error) = error {
                            widget_error_body(error, danger)
                        } else {
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_3()
                                .child(
                                    div()
                                        .text_size(px(34.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format_metric_value(value.as_deref(), *is_null)),
                                )
                                .into_any_element()
                        }
                    }
                    DashboardWidgetData::Chart {
                        points,
                        line,
                        stacked,
                        error,
                        truncated,
                        ..
                    } => {
                        if let Some(error) = error {
                            widget_error_body(error, danger)
                        } else if points.is_empty()
                            && line
                                .as_ref()
                                .or(stacked.as_ref())
                                .is_none_or(|data| data.points.is_empty())
                            && !truncated
                        {
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(muted)
                                .child(t!("dashboards.no_data").to_string())
                                .into_any_element()
                        } else {
                            let chart = render_chart(
                                format!("dashboard-chart-{tab_index}-{position}"),
                                widget,
                                points,
                                match widget.chart.kind {
                                    DashboardChartKind::StackedPercent => stacked.as_ref(),
                                    _ => line.as_ref(),
                                },
                                chart_width,
                                cx,
                            );
                            div()
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .p_2()
                                .child(div().flex_1().min_h_0().child(chart))
                                .when(*truncated, |this| {
                                    this.child(
                                        div().text_xs().text_color(muted).child(
                                            t!(
                                                "dashboards.chart_truncated",
                                                limit = widget
                                                    .chart
                                                    .limit
                                                    .clamp(1, MAX_DASHBOARD_CHART_POINTS)
                                            )
                                            .to_string(),
                                        ),
                                    )
                                })
                                .into_any_element()
                        }
                    }
                }
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("dashboards.loading_widget").to_string())
                    .into_any_element()
            }
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(muted)
                .child(t!("dashboards.loading_widget").to_string())
                .into_any_element()
        };

        if let Some(data) = run.and_then(|r| r.data.as_ref())
            && !data.filters().ignored_filters.is_empty()
        {
            let ignored = data
                .filters()
                .ignored_filters
                .iter()
                .map(filter_text)
                .collect::<Vec<_>>()
                .join(", ");
            card = card.child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(t!("dashboards.filters_ignored", filters = ignored).to_string()),
            );
        }
        card = card.child(body).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(match updated {
                    Some(time) => t!("dashboards.updated_at", time = time).to_string(),
                    None => t!("dashboards.not_updated").to_string(),
                })
                .when(loading && run.is_some(), |this| {
                    this.child(t!("dashboards.refreshing").to_string())
                }),
        );
        card.into_any_element()
    }
}

fn widget_error_body(error: &DashboardWidgetError, danger: Hsla) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .p_3()
        .text_xs()
        .text_color(danger)
        .child(widget_error_text(error))
        .into_any_element()
}

// The filter helper is split so the render path can pass the window while the
// public button listener stays simple.
impl Workspace {
    pub(super) fn apply_dashboard_filter_with_window(
        &mut self,
        dashboard_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .dashboard_tabs
            .iter()
            .position(|tab| tab.dashboard.id == dashboard_id)
        else {
            return;
        };
        let tab = &self.dashboard_tabs[index];
        let column = tab
            .filter_column
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or_default();
        let op_key = tab
            .filter_op
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or_default();
        let op = filter_op(&op_key);
        let value = tab.filter_value.read(cx).value().trim().to_string();
        let mut error = None;
        if column.is_empty() && op != FilterOp::Contains {
            error = Some(t!("dashboards.filter_all_contains").to_string());
        } else if !matches!(op, FilterOp::IsNull | FilterOp::IsNotNull) && value.is_empty() {
            error = Some(t!("dashboards.filter_value_required").to_string());
        }
        if let Some(message) = error {
            self.dashboard_tabs[index].filter_error = Some(message);
            cx.notify();
            return;
        }
        let filter = Filter { column, op, value };
        if !self.dashboard_tabs[index]
            .dashboard
            .filters
            .contains(&filter)
        {
            self.dashboard_tabs[index].dashboard.filters.push(filter);
        }
        self.dashboard_tabs[index].filter_error = None;
        self.dashboard_tabs[index].filters_open = false;
        let input = self.dashboard_tabs[index].filter_value.clone();
        input.update(cx, |input, cx| input.set_value("", window, cx));
        self.commit_dashboard(dashboard_id, cx);
        self.request_dashboard_refresh(dashboard_id, window, cx);
    }
}
