mod analysis;
mod profile;

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex};

use csvx_engine::sql::numeric_type;
use csvx_engine::{ColumnSpec, Filter, FilterOp, GridQuery, Page, ResultTable, SortKey, Stats};
use csvx_service::{ActiveDatasetContext, DatasetKind, QueryService};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::resizable::ResizablePanelEvent;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::table::{
    Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState,
};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IndexPath, Selectable as _, Sizable as _, Size,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use crate::sql_console::{SqlConsole, SqlConsoleEvent};
use crate::{delimited, session::SessionTab, settings::Density, views::prune_query};
use analysis::{AnalysisState, Choice, clamp_chart_width};

pub(crate) use csvx_service::analysis_source;
use profile::{ProfileState, new_state as new_profile_state};

const PAGE_SIZE: usize = 500;
const MAX_CLIPBOARD_CELLS: usize = 100_000;
const MAX_CLIPBOARD_BYTES: usize = 32 * 1024 * 1024;
static TABULAR_FIGURES: LazyLock<FontFeatures> =
    LazyLock::new(|| FontFeatures(Arc::new(vec![("tnum".into(), 1)])));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellRange {
    anchor: (usize, usize),
    end: (usize, usize),
}

impl CellRange {
    fn rows(self) -> std::ops::RangeInclusive<usize> {
        self.anchor.0.min(self.end.0)..=self.anchor.0.max(self.end.0)
    }

    fn columns(self) -> std::ops::RangeInclusive<usize> {
        let first = self.anchor.1.min(self.end.1);
        let last = self.anchor.1.max(self.end.1);
        // Copy data columns when the range overlaps the row numbers.
        first.max(usize::from(last > 0))..=last
    }

    fn is_single(self) -> bool {
        self.anchor == self.end
    }

    fn cells(self) -> usize {
        self.rows().count().saturating_mul(self.columns().count())
    }
}

#[derive(Clone)]
struct FilterColumn(String);

impl SearchableListItem for FilterColumn {
    type Value = String;

    fn title(&self) -> SharedString {
        if self.0.is_empty() {
            t!("table.all_columns").to_string().into()
        } else {
            self.0.clone().into()
        }
    }

    fn value(&self) -> &String {
        &self.0
    }
}

fn column_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Places the visible columns first in their display order, followed by the
/// remaining schema columns. Used when a persisted view stores only the
/// visible subset.
pub(crate) fn columns_in_display_order(
    all: &[ColumnSpec],
    visible: &[ColumnSpec],
) -> Vec<ColumnSpec> {
    let mut ordered = Vec::with_capacity(all.len());
    let mut seen = HashSet::new();
    for shown in visible {
        if let Some(column) = all
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(&shown.name))
            && seen.insert(column_key(&column.name))
        {
            ordered.push(column.clone());
        }
    }
    for column in all {
        if seen.insert(column_key(&column.name)) {
            ordered.push(column.clone());
        }
    }
    ordered
}

/// All dataset columns in display order, including the hidden ones.
///
/// Hidden columns stay in the list so they can be shown again without losing
/// their configured order. The grid's visible columns are always
/// [`Self::visible`] in this same order.
#[derive(Clone, Debug)]
struct ColumnSelection {
    all: Vec<ColumnSpec>,
    hidden: HashSet<String>,
}

impl ColumnSelection {
    fn new(mut all: Vec<ColumnSpec>, visible: &[ColumnSpec]) -> Self {
        if all.is_empty() {
            all = visible.to_vec();
        }
        let visible_keys: HashSet<String> = visible
            .iter()
            .map(|column| column_key(&column.name))
            .collect();
        let has_visible_match = all
            .iter()
            .any(|column| visible_keys.contains(&column_key(&column.name)));
        let hidden = if all.is_empty() {
            HashSet::new()
        } else if visible.is_empty() {
            all.iter().map(|column| column_key(&column.name)).collect()
        } else if has_visible_match {
            all.iter()
                .filter(|column| !visible_keys.contains(&column_key(&column.name)))
                .map(|column| column_key(&column.name))
                .collect()
        } else {
            HashSet::new()
        };
        Self { all, hidden }
    }

    fn visible(&self) -> Vec<ColumnSpec> {
        self.all
            .iter()
            .filter(|column| !self.hidden.contains(&column_key(&column.name)))
            .cloned()
            .collect()
    }

    fn visible_count(&self) -> usize {
        self.all
            .iter()
            .filter(|column| !self.hidden.contains(&column_key(&column.name)))
            .count()
    }

    fn is_visible(&self, name: &str) -> bool {
        let key = column_key(name);
        self.all
            .iter()
            .any(|column| column_key(&column.name) == key)
            && !self.hidden.contains(&key)
    }

    /// Returns whether the selection changed.
    fn set_visible(&mut self, name: &str, visible: bool) -> bool {
        let key = column_key(name);
        if !self
            .all
            .iter()
            .any(|column| column_key(&column.name) == key)
            || self.is_visible(name) == visible
        {
            return false;
        }
        if visible {
            self.hidden.remove(&key);
        } else {
            self.hidden.insert(key);
        }
        true
    }

    fn hide_all(&mut self) -> bool {
        if self.all.is_empty() || self.hidden.len() == self.all.len() {
            return false;
        }
        self.hidden = self
            .all
            .iter()
            .map(|column| column_key(&column.name))
            .collect();
        true
    }

    fn show_all(&mut self) -> bool {
        if self.hidden.is_empty() {
            false
        } else {
            self.hidden.clear();
            true
        }
    }

    fn move_column(&mut self, from: usize, to: usize) -> bool {
        if from >= self.all.len() || to >= self.all.len() || from == to {
            return false;
        }
        let column = self.all.remove(from);
        self.all.insert(to, column);
        true
    }

    /// Reconciles a replaced dataset schema while keeping the configured
    /// order for columns that still exist. Added columns are visible.
    fn replace(&mut self, fresh: &[ColumnSpec]) {
        let mut ordered = Vec::with_capacity(fresh.len());
        let mut used = vec![false; fresh.len()];
        for old in &self.all {
            if let Some(index) = fresh
                .iter()
                .position(|column| column.name.eq_ignore_ascii_case(&old.name))
                && !used[index]
            {
                ordered.push(fresh[index].clone());
                used[index] = true;
            }
        }
        for (index, column) in fresh.iter().enumerate() {
            if !used[index] {
                ordered.push(column.clone());
            }
        }
        let present: HashSet<String> = ordered
            .iter()
            .map(|column| column_key(&column.name))
            .collect();
        self.hidden.retain(|key| present.contains(key));
        self.all = ordered;
        if self.visible_count() == 0 {
            self.hidden.clear();
        }
    }
}

#[derive(Clone)]
struct ColumnDrag {
    index: usize,
    name: String,
    shown: bool,
}

struct ColumnDragPreview {
    index: usize,
    name: String,
    shown: bool,
    width: Pixels,
}

impl Render for ColumnDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(self.width)
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(IconName::GripVertical).small())
                    .child(
                        div()
                            .w(px(24.))
                            .text_xs()
                            .child(format!("{}.", self.index + 1)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .size(px(16.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if self.shown {
                        cx.theme().primary
                    } else {
                        cx.theme().muted_foreground.opacity(0.7)
                    })
                    .when(self.shown, |this| {
                        this.bg(cx.theme().primary).child(
                            Icon::new(IconName::Check)
                                .small()
                                .text_color(cx.theme().primary_foreground),
                        )
                    })
                    .when(!self.shown, |this| this.bg(cx.theme().input_background())),
            )
            .child(self.name.clone())
    }
}

fn format_filter(filter: &Filter) -> String {
    let column = &filter.column;
    let value = &filter.value;
    let comparison = match filter.op {
        FilterOp::Contains if column.is_empty() => {
            return t!("table.applied_search", value = value).to_string();
        }
        FilterOp::Contains => {
            return t!("table.applied_filter", column = column, value = value).to_string();
        }
        FilterOp::StartsWith => {
            return t!("table.filter_starts_with", column = column, value = value).to_string();
        }
        FilterOp::EndsWith => {
            return t!("table.filter_ends_with", column = column, value = value).to_string();
        }
        FilterOp::IsNull => return format!("{column} IS NULL"),
        FilterOp::IsNotNull => return format!("{column} IS NOT NULL"),
        FilterOp::Eq => "=",
        FilterOp::NotEq => "≠",
        FilterOp::Gt => ">",
        FilterOp::Gte => "≥",
        FilterOp::Lt => "<",
        FilterOp::Lte => "≤",
    };
    format!("{column} {comparison} {value}")
}

#[derive(Clone)]
pub enum TableChanged {
    Query,
    OpenTab,
    /// Open the analysis preview result in a full tab.
    OpenAnalysis,
    PinAnalysis,
    Section,
    /// Save the current filters, sorting, columns and analysis as a named view.
    SaveView,
    /// Choose a replacement CSV file for this saved dataset.
    UpdateFile,
    /// Save the SQL editor contents as a named query.
    SaveSql {
        sql: String,
        title: String,
    },
    /// Open a SQL result snapshot in a new workspace tab.
    OpenResultTab {
        table: Arc<ResultTable>,
        title: String,
    },
}

#[derive(Default)]
struct Shared {
    query: GridQuery,
    total_rows: u64,
    filtered_rows: u64,
    stats: Stats,
    pages: HashMap<usize, Arc<Page>>,
    page_order: VecDeque<usize>,
    pending: HashSet<(u64, usize)>,
    wanted: Vec<usize>,
    generation: u64,
    stats_pending: bool,
    summaries_requested: bool,
    error: Option<String>,
    selection: Option<CellRange>,
    drag_anchor: Option<(usize, usize)>,
    drag_active: bool,
    drag_moved: bool,
    suppress_select: bool,
}

impl Shared {
    fn cell(&self, row: usize, column: usize) -> Option<&Option<String>> {
        self.pages
            .get(&(row / PAGE_SIZE))?
            .rows
            .get(row % PAGE_SIZE)?
            .get(column.checked_sub(1)?)
    }

    fn row_number(&self, row: usize) -> Option<u64> {
        self.pages
            .get(&(row / PAGE_SIZE))?
            .row_numbers
            .get(row % PAGE_SIZE)
            .copied()
    }

    fn drag_end(row: usize, column: usize, data_columns: usize) -> (usize, usize) {
        if column == 0 {
            (row, data_columns)
        } else {
            (row, column)
        }
    }

    fn begin_drag(&mut self, row: usize, column: usize, extend: bool, data_columns: usize) {
        let end = Self::drag_end(row, column, data_columns);
        let anchor = if extend {
            self.selection.map_or(end, |range| range.anchor)
        } else if column == 0 {
            (row, 0)
        } else {
            end
        };
        self.selection = Some(CellRange { anchor, end });
        self.drag_anchor = Some(anchor);
        self.drag_active = true;
        self.drag_moved = false;
        self.suppress_select = false;
    }

    fn extend_drag(&mut self, row: usize, column: usize, data_columns: usize) {
        let Some(anchor) = self.drag_anchor else {
            return;
        };
        self.selection = Some(CellRange {
            anchor,
            end: Self::drag_end(row, column, data_columns),
        });
        self.drag_moved = true;
    }

    fn finish_drag(&mut self) {
        if self.drag_active && self.drag_moved {
            self.suppress_select = true;
        }
        self.drag_active = false;
        self.drag_anchor = None;
        self.drag_moved = false;
    }
}

pub struct GridDelegate {
    service: Arc<QueryService>,
    table_name: String,
    columns: Vec<ColumnSpec>,
    widths: Vec<f32>,
    preview: bool,
    shared: Arc<Mutex<Shared>>,
    view: WeakEntity<VirtualTable>,
}

impl GridDelegate {
    fn fetch_next(&mut self, cx: &mut Context<TableState<Self>>) {
        let next = {
            let shared = self.shared.lock().expect("grid state");
            if !shared.pending.is_empty() || shared.error.is_some() {
                return;
            }
            shared
                .wanted
                .iter()
                .find(|page| !shared.pages.contains_key(page))
                .copied()
        };
        if let Some(page) = next {
            self.fetch_page(page, cx);
        }
    }

    fn column_sort(&self, column: &str) -> ColumnSort {
        self.shared
            .lock()
            .expect("grid state")
            .query
            .sort
            .as_ref()
            .filter(|sort| sort.column == column)
            .map_or(ColumnSort::Default, |sort| {
                if sort.descending {
                    ColumnSort::Descending
                } else {
                    ColumnSort::Ascending
                }
            })
    }

    fn fetch_page(&mut self, page: usize, cx: &mut Context<TableState<Self>>) {
        let (generation, query) = {
            let mut shared = self.shared.lock().expect("grid state");
            let generation = shared.generation;
            if shared.pages.contains_key(&page) || shared.pending.contains(&(generation, page)) {
                return;
            }
            shared.pending.insert((generation, page));
            (generation, shared.query.clone())
        };

        let service = self.service.clone();
        let table_name = self.table_name.clone();
        let columns = self.columns.clone();
        let shared = self.shared.clone();
        let view = self.view.clone();
        let offset = (page * PAGE_SIZE) as u64;

        cx.spawn(async move |table, cx| {
            let result = service
                .page_query(table_name, columns, query, offset, PAGE_SIZE as u32)
                .await;

            let mut error = None;
            {
                let mut state = shared.lock().expect("grid state");
                state.pending.remove(&(generation, page));
                if state.generation == generation {
                    match result {
                        Ok(page_data) => {
                            state.pages.insert(page, Arc::new(page_data));
                            state.page_order.retain(|cached| *cached != page);
                            state.page_order.push_back(page);
                            while state.page_order.len() > 32 {
                                if let Some(old) = state.page_order.pop_front() {
                                    state.pages.remove(&old);
                                }
                            }
                            if std::env::var_os("CSVX_DEBUG_GRID").is_some() {
                                eprintln!("grid page {page} fetched");
                            }
                        }
                        Err(fetch_error) => {
                            error = Some(fetch_error.to_string());
                            state.error = error.clone();
                        }
                    }
                }
            }

            let _ = table.update(cx, |table, cx| {
                table.delegate_mut().fetch_next(cx);
                cx.notify();
            });
            let _ = view.update(cx, |_, cx| cx.notify());
            if let Some(error) = error {
                tracing::warn!("grid page fetch failed: {error}");
            }
        })
        .detach();
    }

    fn fetch_stats(&mut self, summaries: bool, cx: &mut Context<TableState<Self>>) {
        let (generation, query) = {
            let mut shared = self.shared.lock().expect("grid state");
            if summaries && shared.summaries_requested {
                return;
            }
            if !summaries && (shared.stats_pending || shared.query.filters.is_empty()) {
                return;
            }
            if summaries {
                shared.summaries_requested = true;
            } else {
                shared.stats_pending = true;
            }
            (shared.generation, shared.query.clone())
        };

        let service = self.service.clone();
        let table_name = self.table_name.clone();
        let columns = self.columns.clone();
        let shared = self.shared.clone();
        let view = self.view.clone();

        cx.spawn(async move |table, cx| {
            let result = if summaries {
                service.stats(table_name, columns, query).await
            } else {
                service
                    .count_query(table_name, columns, query)
                    .await
                    .map(|rows| Stats {
                        rows,
                        ..Stats::default()
                    })
            };
            {
                let mut state = shared.lock().expect("grid state");
                if state.generation == generation {
                    if !summaries {
                        state.stats_pending = false;
                    }
                    match result {
                        Ok(stats) => {
                            state.filtered_rows = stats.rows;
                            if summaries {
                                state.stats = stats;
                            }
                        }
                        Err(error) if summaries => {
                            tracing::warn!("could not load column summaries: {error}")
                        }
                        Err(error) => state.error = Some(error.to_string()),
                    }
                }
            }
            let _ = table.update(cx, |_, cx| cx.notify());
            let _ = view.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn restart(&mut self, cx: &mut Context<TableState<Self>>) {
        {
            let mut shared = self.shared.lock().expect("grid state");
            shared.generation = shared.generation.wrapping_add(1);
            shared.pages.clear();
            shared.page_order.clear();
            shared.pending.clear();
            shared.wanted = vec![0];
            shared.stats_pending = false;
            shared.summaries_requested = false;
            shared.error = None;
            shared.selection = None;
            shared.drag_active = false;
            shared.drag_anchor = None;
            shared.drag_moved = false;
            shared.suppress_select = false;
            shared.stats = Stats::default();
            shared.filtered_rows =
                if shared.query.filters.is_empty() && shared.query.search.is_empty() {
                    shared.total_rows
                } else {
                    0
                };
        }
        self.fetch_next(cx);
        self.fetch_stats(false, cx);
    }
}

impl TableDelegate for GridDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len() + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.shared
            .lock()
            .expect("grid state")
            .filtered_rows
            .min(usize::MAX as u64) as usize
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        if col_ix == 0 {
            return Column::new("", "#")
                .width(64.)
                .sort(self.column_sort(""))
                .fixed_left()
                .text_right()
                .resizable(false)
                .movable(false);
        }
        let column = &self.columns[col_ix - 1];
        let sort = self.column_sort(&column.name);
        let width = self.widths.get(col_ix - 1).copied().unwrap_or(160.);
        let mut result = Column::new(column.name.clone(), column.name.clone())
            .width(width)
            .sort(sort);
        if numeric_type(&column.duck_type) {
            result = result.text_right();
        }
        result
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        window: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let column = if col_ix == 0 {
            String::new()
        } else {
            self.columns[col_ix - 1].name.clone()
        };
        {
            let mut shared = self.shared.lock().expect("grid state");
            shared.query.sort = match sort {
                ColumnSort::Default => None,
                ColumnSort::Ascending => Some(SortKey {
                    column,
                    descending: false,
                }),
                ColumnSort::Descending => Some(SortKey {
                    column,
                    descending: true,
                }),
            };
        }
        self.restart(cx);
        cx.defer_in(window, |state, _, cx| {
            state.clear_selection(cx);
            state.scroll_to_row(0, cx);
        });
        cx.notify();
        let _ = self.view.update(cx, |_, cx| cx.emit(TableChanged::Query));
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let header = div().min_w_0().flex_1().font_weight(FontWeight::MEDIUM);
        if col_ix == 0 {
            return header.child("#");
        }
        let col = &self.columns[col_ix - 1];
        header
            .flex()
            .flex_col()
            .child(div().truncate().child(col.name.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .font_weight(FontWeight::NORMAL)
                    .truncate()
                    .child(col.duck_type.clone()),
            )
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let (cell, number, selected) = {
            let shared = self.shared.lock().expect("grid state");
            (
                shared.cell(row_ix, col_ix).cloned(),
                shared.row_number(row_ix),
                shared.selection.is_some_and(|range| {
                    !range.is_single()
                        && range.rows().contains(&row_ix)
                        && range.columns().contains(&col_ix)
                }),
            )
        };

        let (label, muted) = match (col_ix, cell) {
            (0, _) => (number.map_or_else(|| "…".into(), format_number), true),
            (_, Some(Some(value))) if value.contains(['\n', '\r']) => {
                (value.replace(['\n', '\r'], " "), false)
            }
            (_, Some(Some(value))) => (value, false),
            (_, Some(None)) => ("NULL".into(), true),
            (_, None) => ("…".into(), true),
        };
        let data_columns = self.columns.len();
        let padding = match cx.global::<Density>() {
            Density::Compact => Size::XSmall,
            Density::Comfortable => Size::Medium,
        }
        .table_cell_padding();
        let view = self.view.clone();
        let view_move = self.view.clone();
        let view_up = self.view.clone();
        div()
            .relative()
            .w_full()
            .h_full()
            .font_features(TABULAR_FIGURES.clone())
            .when(muted, |this| this.text_color(cx.theme().muted_foreground))
            .when(selected, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(-padding.top)
                        .bottom(-padding.bottom)
                        .left(-padding.left)
                        .right(-padding.right)
                        .bg(cx.theme().tokens.table_active)
                        .border_1()
                        .border_color(cx.theme().table_active_border),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |state, event: &MouseDownEvent, window, cx| {
                    state.focus_handle(cx).focus(window, cx);
                    let mut shared = state.delegate().shared.lock().expect("grid state");
                    shared.begin_drag(row_ix, col_ix, event.modifiers.shift, data_columns);
                    drop(shared);
                    state.set_selected_cell(row_ix, col_ix, cx);
                    let _ = view.update(cx, |_, cx| cx.notify());
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |state, event: &MouseMoveEvent, _, cx| {
                let changed = {
                    let mut shared = state.delegate().shared.lock().expect("grid state");
                    if event.dragging() && shared.drag_active {
                        let before = shared.selection;
                        shared.extend_drag(row_ix, col_ix, data_columns);
                        before != shared.selection
                    } else {
                        if shared.drag_active && !event.dragging() {
                            shared.drag_active = false;
                            shared.drag_anchor = None;
                            shared.drag_moved = false;
                        }
                        false
                    }
                };
                if changed {
                    let _ = view_move.update(cx, |_, cx| cx.notify());
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |state, _: &MouseUpEvent, _, cx| {
                    let active = {
                        let mut shared = state.delegate().shared.lock().expect("grid state");
                        let active = shared.drag_active;
                        shared.finish_drag();
                        active
                    };
                    if active {
                        let _ = view_up.update(cx, |_, cx| cx.notify());
                        cx.notify();
                    }
                }),
            )
            .child(div().relative().w_full().truncate().child(label))
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        if col_ix == 0 {
            return self
                .shared
                .lock()
                .expect("grid state")
                .row_number(row_ix)
                .map(|number| format_number(number).into());
        }
        self.shared
            .lock()
            .expect("grid state")
            .cell(row_ix, col_ix)
            .map(|cell| cell.as_deref().unwrap_or("NULL").to_string().into())
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let shared = self.shared.lock().expect("grid state");
        let label = if shared.stats_pending {
            t!("table.loading")
        } else if shared.error.is_some() {
            t!("table.load_failed")
        } else if shared.query.filters.is_empty() && shared.query.search.is_empty() {
            t!("table.empty")
        } else {
            t!("table.no_matches")
        };
        div()
            .flex_1()
            .flex()
            .justify_center()
            .items_center()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(label.to_string())
    }

    fn visible_rows_changed(
        &mut self,
        visible_range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if self.preview || visible_range.is_empty() {
            return;
        }
        let first = visible_range.start / PAGE_SIZE;
        let last = visible_range.end.saturating_sub(1) / PAGE_SIZE;
        {
            let mut shared = self.shared.lock().expect("grid state");
            let last_page = (shared.filtered_rows.saturating_sub(1) / PAGE_SIZE as u64) as usize;
            shared.wanted = (first..=last.min(last_page))
                .chain(last.saturating_add(1)..=last.saturating_add(2).min(last_page))
                .chain(first.checked_sub(1))
                .collect();
        }
        self.fetch_next(cx);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DatasetSection {
    #[default]
    Table,
    Sql,
    Details,
    Analysis,
    Dashboard,
}

impl DatasetSection {
    const ALL: [Self; 5] = [
        Self::Table,
        Self::Sql,
        Self::Details,
        Self::Analysis,
        Self::Dashboard,
    ];

    fn available(saved: bool) -> &'static [Self] {
        if saved { &Self::ALL } else { &Self::ALL[..4] }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Table => "table.section_table",
            Self::Sql => "table.section_sql",
            Self::Details => "table.details",
            Self::Analysis => "analysis.title",
            Self::Dashboard => "dashboards.section",
        }
    }
}

pub struct VirtualTable {
    pub title: String,
    table_name: String,
    column_selection: ColumnSelection,
    /// Visible columns in display order.
    columns: Vec<ColumnSpec>,
    service: Arc<QueryService>,
    pub result_table: Option<Arc<ResultTable>>,
    embedded: bool,
    preview: bool,
    analysis_preview: bool,
    section: DatasetSection,
    shared: Arc<Mutex<Shared>>,
    table: Entity<TableState<GridDelegate>>,
    filter_input: Entity<InputState>,
    filter_column: Entity<SelectState<Vec<FilterColumn>>>,
    column_picker_open: bool,
    details_open: bool,
    copying: bool,
    exporting: bool,
    notice: Option<(String, bool)>,
    sql_console: Option<Entity<SqlConsole>>,
    analysis: AnalysisState,
    profile: ProfileState,
}

pub enum GridData {
    Table {
        rows: u64,
        snapshot: Option<Arc<ResultTable>>,
    },
    QueryResult(Arc<ResultTable>),
    AnalysisResult(Arc<ResultTable>),
    Preview(Vec<Vec<Option<String>>>),
}

impl VirtualTable {
    pub fn new(
        service: Arc<QueryService>,
        tab: SessionTab,
        data: GridData,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let SessionTab {
            title,
            table: table_name,
            columns,
            all_columns,
            mut query,
            filter_column,
            widths,
            analytics,
            chart_width,
            ..
        } = tab;
        let all_columns = if all_columns.is_empty() {
            columns.clone()
        } else {
            all_columns
        };
        let column_selection = ColumnSelection::new(all_columns, &columns);
        let columns = column_selection.visible();
        let preview = matches!(data, GridData::Preview(_));
        let embedded = !matches!(data, GridData::Table { .. });
        let analysis_preview = matches!(data, GridData::AnalysisResult(_));
        let (rows, result_table, pages) = match data {
            GridData::Table { rows, snapshot } => (rows, snapshot, HashMap::new()),
            GridData::QueryResult(result) | GridData::AnalysisResult(result) => {
                (result.info.rows, Some(result), HashMap::new())
            }
            GridData::Preview(sample) => {
                let count = sample.len() as u64;
                let mut pages = HashMap::new();
                let mut values = sample.into_iter();
                for page in 0..(count as usize).div_ceil(PAGE_SIZE) {
                    let offset = (page * PAGE_SIZE) as u64;
                    let rows: Vec<_> = values.by_ref().take(PAGE_SIZE).collect();
                    let row_numbers = (offset + 1..=offset + rows.len() as u64).collect();
                    pages.insert(
                        page,
                        Arc::new(Page {
                            offset,
                            rows,
                            row_numbers,
                        }),
                    );
                }
                (count, None, pages)
            }
        };
        if !query.search.is_empty() {
            query
                .filters
                .insert(0, Filter::all_columns(std::mem::take(&mut query.search)));
        }
        let sql_console = (!embedded).then(|| {
            let source_table = table_name.clone();
            cx.new(|cx| SqlConsole::new(service.clone(), Some(source_table), false, window, cx))
        });
        let choices = std::iter::once(FilterColumn(String::new()))
            .chain(
                columns
                    .iter()
                    .map(|column| FilterColumn(column.name.clone())),
            )
            .collect::<Vec<_>>();
        let selected = choices
            .iter()
            .position(|choice| choice.0 == filter_column)
            .unwrap_or(0);
        let filter_column = cx.new(|cx| {
            SelectState::new(choices, Some(IndexPath::new(selected)), window, cx).searchable(true)
        });
        let shared = Arc::new(Mutex::new(Shared {
            total_rows: rows,
            filtered_rows: rows,
            query,
            pages,
            ..Shared::default()
        }));
        let mut analysis = analysis::new_state(&columns, window, cx);
        analysis.chart_width = clamp_chart_width(chart_width);
        let view = cx.entity().downgrade();

        let delegate = GridDelegate {
            service: service.clone(),
            table_name: table_name.clone(),
            columns: columns.clone(),
            widths,
            preview,
            shared: shared.clone(),
            view,
        };
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .sortable(!preview)
                .row_selectable(false)
                .col_selectable(false)
                .col_movable(false)
                .cell_selectable(true)
                .row_header(false)
                .loop_selection(false)
        });
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("table.filter_placeholder").to_string())
        });
        cx.subscribe_in(
            &filter_input,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.apply_filter(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        )
        .detach();
        cx.subscribe_in(
            &filter_column,
            window,
            |this, _, event: &SelectEvent<Vec<FilterColumn>>, window, cx| {
                if matches!(event, SelectEvent::Confirm(Some(_))) {
                    this.filter_focus_handle(cx).focus(window, cx);
                }
                cx.notify();
            },
        )
        .detach();
        cx.subscribe_in(&table, window, Self::table_event).detach();
        cx.subscribe_in(
            &analysis.sort_select,
            window,
            |this, _, event: &SelectEvent<Vec<Choice>>, _, cx| {
                let SelectEvent::Confirm(value) = event;
                this.set_analysis_sort(value.clone(), cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &analysis.result_panels,
            window,
            |this, panels, event, _, cx| {
                if matches!(event, ResizablePanelEvent::Resized)
                    && let Some(width) = panels.read(cx).sizes().get(1)
                {
                    let width = clamp_chart_width(width.as_f32());
                    if (this.analysis.chart_width - width).abs() > 0.5 {
                        this.analysis.chart_width = width;
                        cx.emit(TableChanged::Query);
                    }
                }
                cx.notify();
            },
        )
        .detach();

        let profile = new_profile_state(window, cx);
        cx.subscribe_in(
            &profile.dataset_note,
            window,
            |this, _, _: &InputEvent, _, cx| {
                this.profile.dataset_saved = false;
                cx.notify();
            },
        )
        .detach();
        cx.subscribe_in(
            &profile.column_note,
            window,
            |this, _, _: &InputEvent, _, cx| {
                this.profile.column_saved = false;
                cx.notify();
            },
        )
        .detach();

        if !preview {
            table.update(cx, |state, cx| {
                state.delegate_mut().restart(cx);
            });
        }
        if !preview
            && let Ok(row) = std::env::var("CSVX_SCROLL_TO")
            && let Ok(row) = row.parse::<usize>()
        {
            let table = table.clone();
            window.on_next_frame(move |_window, cx| {
                table.update(cx, |state, cx| state.scroll_to_row(row, cx));
            });
        }

        let mut virtual_table = Self {
            title,
            table_name,
            column_selection,
            columns,
            service,
            result_table,
            embedded,
            preview,
            analysis_preview,
            section: DatasetSection::default(),
            shared,
            table,
            filter_input,
            filter_column,
            column_picker_open: false,
            details_open: false,
            copying: false,
            exporting: false,
            notice: None,
            sql_console,
            analysis,
            profile,
        };
        if let Some(console) = virtual_table.sql_console.clone() {
            cx.subscribe_in(&console, window, Self::sql_console_event)
                .detach();
        }
        if let Some(analytics) = analytics {
            virtual_table.restore_analytics(&analytics, window, cx);
        }
        virtual_table
    }

    fn sql_console_event(
        &mut self,
        _: &Entity<SqlConsole>,
        event: &SqlConsoleEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SqlConsoleEvent::SaveQuery { sql } => cx.emit(TableChanged::SaveSql {
                sql: sql.clone(),
                title: self.title.clone(),
            }),
            SqlConsoleEvent::OpenResultTab { table, title } => {
                cx.emit(TableChanged::OpenResultTab {
                    table: table.clone(),
                    title: title.clone(),
                })
            }
        }
    }

    pub fn total_rows(&self) -> u64 {
        self.shared.lock().expect("grid state").total_rows
    }

    pub(crate) fn sql_busy(&self, cx: &App) -> bool {
        self.sql_console
            .as_ref()
            .is_some_and(|console| console.read(cx).busy())
    }

    pub fn active_dataset_context(&self) -> ActiveDatasetContext {
        let shared = self.shared.lock().expect("grid state");
        let source = analysis_source(&shared.query);
        let search = source.search.clone();
        let analytics = self.current_analytics().map(|mut analytics| {
            analytics.source = source;
            analytics
        });
        ActiveDatasetContext {
            dataset_id: self.table_name.clone(),
            kind: if self.result_table.is_some() {
                DatasetKind::Result
            } else {
                DatasetKind::Saved
            },
            title: self.title.clone(),
            columns: self.columns.clone(),
            row_count: shared.total_rows,
            filtered_rows: shared.filtered_rows,
            filters: shared.query.filters.clone(),
            search,
            sort: shared.query.sort.clone(),
            analytics,
            view_sql: csvx_engine::sql::view_sql(&self.table_name, &self.columns, &shared.query)
                .ok(),
        }
    }

    pub fn database_name(&self) -> &str {
        &self.table_name
    }

    fn set_column_visible(
        &mut self,
        name: &str,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.column_selection.set_visible(name, visible) {
            self.column_selection_changed(window, cx);
            cx.emit(TableChanged::Query);
        }
    }

    fn show_all_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.column_selection.show_all() {
            self.column_selection_changed(window, cx);
            cx.emit(TableChanged::Query);
        }
    }

    fn clear_all_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.column_selection.hide_all() {
            self.column_selection_changed(window, cx);
            cx.emit(TableChanged::Query);
        }
    }

    fn move_column(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.column_selection.move_column(from, to) {
            self.column_selection_changed(window, cx);
            cx.emit(TableChanged::Query);
        }
    }

    fn column_selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let columns = self.column_selection.visible();
        if columns != self.columns {
            self.apply_column_layout(columns, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Applies the visible column list to the grid and every dependent
    /// picker, filter, sort and stored tab state.
    fn apply_column_layout(
        &mut self,
        columns: Vec<ColumnSpec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous_names: HashSet<String> = self
            .columns
            .iter()
            .map(|column| column_key(&column.name))
            .collect();
        let next_names: HashSet<String> = columns
            .iter()
            .map(|column| column_key(&column.name))
            .collect();
        let visibility_changed = previous_names != next_names;

        let old_columns = self.columns.clone();
        let old_widths = self.table.read(cx).delegate().widths.clone();
        let default_widths = fit_column_widths(window, &columns, &[]);
        let widths = columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                old_columns
                    .iter()
                    .position(|old| old.name == column.name)
                    .and_then(|old_index| old_widths.get(old_index).copied())
                    .unwrap_or(default_widths[index])
            })
            .collect::<Vec<_>>();
        self.columns = columns.clone();

        let mut dropped_references = false;
        if visibility_changed {
            {
                let mut shared = self.shared.lock().expect("grid state");
                let before = shared.query.clone();
                let pruned = prune_query(&before, &columns);
                dropped_references = pruned != before;
                shared.query = pruned;
            }
            let analytics_before = self.current_analytics();
            self.prune_analysis_columns(window, cx);
            dropped_references |= analytics_before != self.current_analytics();
            self.reset_profile_state();
        }

        self.notice = if dropped_references {
            Some((t!("table.columns_pruned").to_string(), false))
        } else {
            None
        };

        let filter_choices = std::iter::once(FilterColumn(String::new()))
            .chain(
                columns
                    .iter()
                    .map(|column| FilterColumn(column.name.clone())),
            )
            .collect::<Vec<_>>();
        self.filter_column.update(cx, |state, cx| {
            state.set_items(filter_choices, window, cx);
            if state.selected_value().is_none() {
                state.set_selected_index(Some(IndexPath::new(0)), window, cx);
            }
        });

        let column_choices = analysis::column_choices(&columns);
        self.analysis.group_select.update(cx, |state, cx| {
            state.set_items(column_choices.clone(), window, cx)
        });
        self.analysis
            .column_select
            .update(cx, |state, cx| state.set_items(column_choices, window, cx));

        self.table.update(cx, |state, cx| {
            {
                let delegate = state.delegate_mut();
                delegate.columns = columns;
                delegate.widths = widths;
            }
            // TableState caches header cells and column bounds from the
            // delegate. Without this refresh, the next frame still renders
            // the old columns after the visible column list shrinks.
            state.refresh(cx);
            state.delegate_mut().restart(cx);
            state.clear_selection(cx);
            state.scroll_to_row(0, cx);
            state.scroll_to_col(0, cx);
        });
        cx.notify();
    }

    fn reset_profile_state(&mut self) {
        self.profile.profile = None;
        self.profile.detail = None;
        self.profile.selected = None;
        self.profile.error = None;
        self.profile.detail_error = None;
        self.profile.loading = false;
        self.profile.detail_loading = false;
    }

    /// Reloads the tab after its dataset was replaced from a new CSV file.
    pub fn refresh_dataset(
        &mut self,
        columns: Vec<ColumnSpec>,
        rows: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.result_table.is_some() {
            return;
        }
        self.column_selection.replace(&columns);
        let visible = self.column_selection.visible();
        {
            let mut shared = self.shared.lock().expect("grid state");
            shared.total_rows = rows;
        }
        self.apply_column_layout(visible, window, cx);
        self.analysis.result = None;
        self.analysis.error = None;
        self.reset_profile_state();
        if self.section == DatasetSection::Details {
            self.load_profile(window, cx);
        }
        self.notice = None;
        cx.notify();
    }

    pub fn column_widths(&self, cx: &App) -> Vec<f32> {
        self.table.read(cx).delegate().widths.clone()
    }

    fn export_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let service = self.service.clone();
        let table = self.table_name.clone();
        let columns = self.columns.clone();
        let query = self.shared.lock().expect("grid state").query.clone();
        let name = std::path::Path::new(&self.title)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        let name = format!("{name}-export.csv");
        self.exporting = true;
        self.notice = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name(name)
                .save_file()
                .await;
            let result = if let Some(file) = file {
                let path = file.path();
                Some(
                    service
                        .export_table_csv(table, columns, query, path)
                        .await
                        .map(|()| {
                            path.file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned()
                        }),
                )
            } else {
                None
            };
            let _ = this.update_in(cx, |this, _, cx| {
                this.exporting = false;
                this.notice = result.map(|result| match result {
                    Ok(file) => (t!("table.export_saved", file = file).to_string(), false),
                    Err(error) => (error.to_string(), true),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub fn session_tab(&self, cx: &App) -> SessionTab {
        let shared = self.shared.lock().expect("grid state");
        SessionTab {
            title: self.title.clone(),
            table: self.table_name.clone(),
            columns: self.columns.clone(),
            all_columns: self.column_selection.all.clone(),
            query: shared.query.clone(),
            filter_column: self
                .filter_column
                .read(cx)
                .selected_value()
                .cloned()
                .unwrap_or_default(),
            filter_value: String::new(),
            widths: self.table.read(cx).delegate().widths.clone(),
            analytics: self.current_analytics(),
            chart_width: self.analysis.chart_width,
        }
    }

    fn apply_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.filter_input.read(cx).value().to_string();
        let filter_column = self
            .filter_column
            .read(cx)
            .selected_value()
            .cloned()
            .unwrap_or_default();
        if value.trim().is_empty() {
            return;
        }
        let filter = if filter_column.is_empty() {
            Filter::all_columns(value.trim().to_string())
        } else {
            Filter {
                column: filter_column,
                op: FilterOp::Contains,
                value,
            }
        };
        let added = {
            let mut shared = self.shared.lock().expect("grid state");
            if shared.query.filters.contains(&filter) {
                false
            } else {
                shared.query.filters.push(filter);
                true
            }
        };
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.filter_focus_handle(cx).focus(window, cx);
        if added {
            self.reload(cx);
            cx.emit(TableChanged::Query);
        } else {
            cx.notify();
        }
    }

    fn remove_filter(&mut self, index: usize, cx: &mut Context<Self>) {
        {
            let mut shared = self.shared.lock().expect("grid state");
            if index >= shared.query.filters.len() {
                return;
            }
            shared.query.filters.remove(index);
        }
        self.reload(cx);
        cx.emit(TableChanged::Query);
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        {
            let mut shared = self.shared.lock().expect("grid state");
            shared.query.filters.clear();
        }
        self.reload(cx);
        cx.emit(TableChanged::Query);
        self.filter_focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.focus_handle(cx)
    }

    pub fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(DatasetSection::Table, window, cx);
        self.filter_focus_handle(cx).focus(window, cx);
    }

    pub(crate) fn showing_dashboard(&self) -> bool {
        self.section == DatasetSection::Dashboard
    }

    pub(crate) fn show_dashboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.result_table.is_none() && !self.embedded {
            self.show_section(DatasetSection::Dashboard, window, cx);
        }
    }

    pub(crate) fn show_analysis(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_section(DatasetSection::Analysis, window, cx);
    }

    pub(crate) fn dashboard_count(&self) -> crate::dashboards::WidgetOption {
        let source = self.shared.lock().expect("grid state").query.clone();
        crate::dashboards::row_count_option(analysis_source(&source))
    }

    fn show_section(
        &mut self,
        section: DatasetSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.section == section {
            return;
        }
        // Keep the grid entity mounted only in Table. It owns the selection and
        // both scroll handles, so showing it again uses the same position.
        self.section = section;
        cx.emit(TableChanged::Section);
        if section == DatasetSection::Sql
            && let Some(console) = self.sql_console.clone()
        {
            console.update(cx, |console, cx| console.activate(window, cx));
        }
        if section == DatasetSection::Details {
            if self.profile.profile.is_none() && self.profile.error.is_none() {
                self.load_profile(window, cx);
            }
            self.table
                .update(cx, |table, cx| table.delegate_mut().fetch_stats(true, cx));
        }
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        self.table.update(cx, |state, cx| {
            state.delegate_mut().restart(cx);
            if self.embedded && !self.analysis_preview && self.details_open {
                state.delegate_mut().fetch_stats(true, cx);
            }
            state.clear_selection(cx);
            state.scroll_to_row(0, cx);
        });
        cx.notify();
    }

    fn table_event(
        &mut self,
        table: &Entity<TableState<GridDelegate>>,
        event: &TableEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match *event {
            TableEvent::ColumnWidthsChanged(ref widths) => {
                table.update(cx, |state, _| {
                    state.delegate_mut().widths =
                        widths.iter().skip(1).map(|width| width.as_f32()).collect();
                });
                cx.emit(TableChanged::Query);
                return;
            }
            TableEvent::SelectCell(row, column) => {
                let mut shared = self.shared.lock().expect("grid state");
                let suppress = shared.suppress_select;
                shared.suppress_select = false;
                if !suppress {
                    let end = if column == 0 {
                        (row, self.columns.len())
                    } else {
                        (row, column)
                    };
                    let anchor = if window.modifiers().shift {
                        shared.selection.map_or(end, |range| range.anchor)
                    } else if column == 0 {
                        (row, 0)
                    } else {
                        end
                    };
                    shared.selection = Some(CellRange { anchor, end });
                }
                self.notice = None;
            }
            TableEvent::DoubleClickedCell(..) if !self.preview => self.set_details(true, cx),
            TableEvent::ClearSelection => {
                {
                    let mut shared = self.shared.lock().expect("grid state");
                    shared.selection = None;
                    shared.drag_active = false;
                    shared.drag_anchor = None;
                    shared.drag_moved = false;
                    shared.suppress_select = false;
                }
                if self.details_open {
                    self.set_details(true, cx);
                }
            }
            _ => return,
        }
        table.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn grid_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.table.focus_handle(cx).is_focused(window) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        self.shared.lock().expect("grid state").suppress_select = false;
        if key == "c"
            && (modifiers.secondary(cx) || modifiers.control)
            && !modifiers.shift
            && !modifiers.alt
        {
            cx.stop_propagation();
            self.copy_selection(window, cx);
            return;
        }
        if !modifiers.shift || modifiers.secondary(cx) || modifiers.alt {
            return;
        }
        let (row_delta, col_delta) = match key {
            "up" => (-1, 0),
            "down" => (1, 0),
            "left" => (0, -1),
            "right" => (0, 1),
            _ => return,
        };
        cx.stop_propagation();
        let (selection, rows) = {
            let shared = self.shared.lock().expect("grid state");
            (shared.selection, shared.filtered_rows as usize)
        };
        let Some(range) = selection else { return };
        let row = range
            .end
            .0
            .saturating_add_signed(row_delta)
            .min(rows.saturating_sub(1));
        let column = range
            .end
            .1
            .saturating_add_signed(col_delta)
            .min(self.columns.len());
        self.table.update(cx, |table, cx| {
            table.set_selected_cell(row, column, cx);
            if !table.visible_range().rows().contains(&row) {
                table.scroll_to_row(row, cx);
            }
            if !table.visible_range().cols().contains(&column) {
                table.scroll_to_col(column, cx);
            }
        });
    }

    fn copy_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copying {
            return;
        }
        let (generation, range, query, cached) = {
            let shared = self.shared.lock().expect("grid state");
            let Some(range) = shared.selection else {
                return;
            };
            (
                shared.generation,
                range,
                shared.query.clone(),
                shared.pages.clone(),
            )
        };
        let cells = range.cells();
        if cells > MAX_CLIPBOARD_CELLS {
            self.notice = Some((t!("table.copy_too_large").to_string(), true));
            cx.notify();
            return;
        }
        self.copying = true;
        self.notice = Some((t!("table.copying").to_string(), false));
        cx.notify();
        let service = self.service.clone();
        let table = self.table_name.clone();
        let columns = self.columns.clone();
        let copy = cx
            .background_executor()
            .spawn(copy_range(service, table, columns, query, range, cached));
        cx.spawn_in(window, async move |this, cx| {
            let result = copy.await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.copying = false;
                let shared = this.shared.lock().expect("grid state");
                if shared.generation == generation && shared.selection == Some(range) {
                    this.notice = Some(match result {
                        Ok(text) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            let cells = format_number(cells as u64);
                            (t!("table.copied", cells = cells).to_string(), false)
                        }
                        Err(error) => (error, true),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_details(&mut self, open: bool, cx: &mut Context<Self>) {
        self.details_open = open;
        if self.embedded
            && !self.analysis_preview
            && open
            && self.shared.lock().expect("grid state").selection.is_none()
        {
            self.table
                .update(cx, |table, cx| table.delegate_mut().fetch_stats(true, cx));
        }
        cx.notify();
    }
}

async fn copy_range(
    service: Arc<QueryService>,
    table: String,
    columns: Vec<ColumnSpec>,
    query: GridQuery,
    range: CellRange,
    cached: HashMap<usize, Arc<Page>>,
) -> Result<String, String> {
    let rows = range.rows();
    let cols = range.columns();
    let mut output = Vec::new();
    for page in (*rows.start() / PAGE_SIZE)..=(*rows.end() / PAGE_SIZE) {
        let offset = page * PAGE_SIZE;
        let fetched;
        let data = if let Some(cached) = cached.get(&page) {
            cached.as_ref()
        } else {
            fetched = service
                .page_query(
                    table.clone(),
                    columns.clone(),
                    query.clone(),
                    offset as u64,
                    PAGE_SIZE as u32,
                )
                .await
                .map_err(|error| error.to_string())?;
            &fetched
        };
        for index in (*rows.start()).max(offset)..=(*rows.end()).min(offset + PAGE_SIZE - 1) {
            let row = data
                .rows
                .get(index - offset)
                .ok_or_else(|| t!("table.copy_unavailable").to_string())?;
            if *cols.end() == 0 {
                if index != *rows.start() {
                    output.push(b'\n');
                }
                output.extend_from_slice(data.row_numbers[index - offset].to_string().as_bytes());
                continue;
            }
            if range.is_single() {
                let value = row[range.end.1 - 1].as_deref().unwrap_or_default();
                if value.len() > MAX_CLIPBOARD_BYTES {
                    return Err(t!("table.copy_too_large").to_string());
                }
                return Ok(value.to_string());
            }
            if index != *rows.start() {
                output.write_all(b"\n").expect("writing to memory");
            }
            delimited::write_record(
                &mut output,
                b'\t',
                row[*cols.start() - 1..*cols.end()]
                    .iter()
                    .map(Option::as_deref),
            )
            .expect("writing to memory");
            if output.len() > MAX_CLIPBOARD_BYTES {
                return Err(t!("table.copy_too_large").to_string());
            }
        }
    }
    Ok(String::from_utf8(output).expect("all cell values are UTF-8"))
}

impl EventEmitter<TableChanged> for VirtualTable {}

impl VirtualTable {
    fn render_sections(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sections = DatasetSection::available(self.result_table.is_none());
        let selected = sections
            .iter()
            .position(|section| *section == self.section)
            .expect("dataset section");
        TabBar::new("dataset-sections")
            .underline()
            .small()
            .w_full()
            .px_4()
            .border_b_1()
            .border_color(cx.theme().border)
            .selected_index(selected)
            .children(
                sections
                    .iter()
                    .map(|section| Tab::new().label(t!(section.label()).to_string())),
            )
            .on_click(cx.listener(move |this, index: &usize, window, cx| {
                this.show_section(sections[*index], window, cx);
            }))
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("table.columns_count", count = self.columns.len()).to_string()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when(self.embedded, |this| {
                        this.child(
                            Button::new("table-details")
                                .small()
                                .ghost()
                                .icon(IconName::PanelRight)
                                .label(t!("table.details").to_string())
                                .selected(self.details_open)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_details(!this.details_open, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("table-open-tab")
                            .small()
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .label(t!("table.open_tab").to_string())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TableChanged::OpenTab))),
                    )
                    .when(!self.embedded && self.result_table.is_none(), |this| {
                        this.child(
                            Button::new("table-update-file")
                                .small()
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .label(t!("table.update_file").to_string())
                                .tooltip(t!("table.update_file_hint").to_string())
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(TableChanged::UpdateFile)),
                                ),
                        )
                        .child(
                            Button::new("table-save-view")
                                .small()
                                .ghost()
                                .icon(IconName::BookmarkPlus)
                                .label(t!("views.save").to_string())
                                .tooltip(t!("views.save_hint").to_string())
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(TableChanged::SaveView)),
                                ),
                        )
                    })
                    .when(!self.embedded, |this| {
                        this.child(
                            Button::new("table-export")
                                .small()
                                .outline()
                                .icon(IconName::Download)
                                .label(
                                    if self.exporting {
                                        t!("table.exporting")
                                    } else {
                                        t!("table.export")
                                    }
                                    .to_string(),
                                )
                                .tooltip(t!("table.export_hint").to_string())
                                .disabled(self.exporting || self.columns.is_empty())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.export_csv(window, cx)),
                                ),
                        )
                    }),
            )
    }

    fn render_filter(&self, applied: Vec<Filter>, cx: &mut Context<Self>) -> impl IntoElement {
        let can_clear = !applied.is_empty() || !self.filter_input.read(cx).value().is_empty();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_2()
            .bg(cx.theme().muted.opacity(0.35))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::ListFilter)
                            .small()
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(div().text_sm().child(t!("table.filter").to_string()))
                    .child(
                        div().w(px(180.)).max_w_full().child(
                            Select::new(&self.filter_column)
                                .id("filter-column")
                                .small()
                                .menu_width(px(240.))
                                .accessibility_label(t!("table.filter_column").to_string())
                                .search_placeholder(t!("table.find_column").to_string()),
                        ),
                    )
                    .child(
                        div().flex_1().min_w(px(144.)).max_w(px(340.)).child(
                            Input::new(&self.filter_input)
                                .small()
                                .aria_label(t!("table.filter_value").to_string()),
                        ),
                    )
                    .child(
                        Button::new("filter-apply")
                            .small()
                            .primary()
                            .label(t!("table.add_filter").to_string())
                            .disabled(self.filter_input.read(cx).value().trim().is_empty())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.apply_filter(window, cx)),
                            ),
                    )
                    .when(can_clear, |this| {
                        this.child(
                            Button::new("filter-clear")
                                .small()
                                .ghost()
                                .label(t!("table.clear").to_string())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.clear_filter(window, cx)
                                    }),
                                ),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("table-columns")
                            .small()
                            .outline()
                            .icon(IconName::Columns3)
                            .label(
                                t!(
                                    "table.choose_columns_count",
                                    shown = self.columns.len(),
                                    total = self.column_selection.all.len(),
                                )
                                .to_string(),
                            )
                            .tooltip(t!("table.choose_columns_hint").to_string())
                            .selected(self.column_picker_open)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.column_picker_open = !this.column_picker_open;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.column_picker_open, |this| {
                this.child(self.render_column_picker(cx))
            })
            .when(!applied.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("table.filters_all").to_string()),
                        )
                        .children(applied.into_iter().enumerate().map(|(index, filter)| {
                            let label = format_filter(&filter);
                            div()
                                .flex()
                                .min_w_0()
                                .max_w_full()
                                .items_center()
                                .gap_1()
                                .pl_2()
                                .rounded_md()
                                .bg(cx.theme().table_active)
                                .child(div().min_w_0().truncate().child(label))
                                .child(
                                    Button::new(("remove-filter", index))
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::X)
                                        .accessibility_label(t!("table.remove_filter").to_string())
                                        .tooltip(t!("table.remove_filter").to_string())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_filter(index, cx)
                                        })),
                                )
                        })),
                )
            })
    }

    fn render_column_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("table-columns-list")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(240.))
            .overflow_y_scrollbar();

        for (index, column) in self.column_selection.all.iter().enumerate() {
            let shown = self.column_selection.is_visible(&column.name);
            let checkbox_name = column.name.clone();
            let drag_name = column.name.clone();
            let view = cx.entity().downgrade();
            let drop_background = cx.theme().table_active;
            list = list.child(
                div()
                    .id(("table-column-row", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .cursor_move()
                    .on_drag(
                        ColumnDrag {
                            index,
                            name: drag_name,
                            shown,
                        },
                        |drag, _, window, cx| {
                            let width = (window.viewport_size().width - px(80.)).max(px(260.));
                            cx.new(|_| ColumnDragPreview {
                                index: drag.index,
                                name: drag.name.clone(),
                                shown: drag.shown,
                                width,
                            })
                        },
                    )
                    .drag_over::<ColumnDrag>(move |style, drag, _, _| {
                        if drag.index == index {
                            style
                        } else {
                            style.bg(drop_background)
                        }
                    })
                    .on_drop(cx.listener(move |this, drag: &ColumnDrag, window, cx| {
                        this.move_column(drag.index, index, window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .text_color(cx.theme().muted_foreground)
                            .child(Icon::new(IconName::GripVertical).small())
                            .child(div().w(px(24.)).text_xs().child(format!("{}.", index + 1))),
                    )
                    .child(
                        div().min_w_0().flex_1().child(
                            Checkbox::new(("table-column-visible", index))
                                .small()
                                .checked(shown)
                                .label(column.name.clone())
                                .on_change(move |checked, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        this.set_column_visible(
                                            &checkbox_name,
                                            *checked,
                                            window,
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().background)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("table.choose_columns_hint").to_string()),
                    )
                    .when(!self.column_selection.hidden.is_empty(), |this| {
                        this.child(
                            Button::new("table-show-all-columns")
                                .xsmall()
                                .ghost()
                                .label(t!("table.show_all_columns").to_string())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_all_columns(window, cx)
                                })),
                        )
                    })
                    .when(!self.columns.is_empty(), |this| {
                        this.child(
                            Button::new("table-clear-all-columns")
                                .xsmall()
                                .ghost()
                                .label(t!("table.clear_all_columns").to_string())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_all_columns(window, cx)
                                })),
                        )
                    }),
            )
            .child(list)
    }

    fn render_details(
        &self,
        selection: Option<CellRange>,
        stats: Option<Stats>,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selected = selection.and_then(|range| {
            let (row, column) = range.end;
            let spec = self.columns.get(column.checked_sub(1)?)?;
            let shared = self.shared.lock().expect("grid state");
            Some((
                shared.row_number(row),
                spec,
                shared.cell(row, column).cloned(),
            ))
        });
        let section = div()
            .id("table-details-pane")
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .flex_shrink_0()
            .bg(cx.theme().muted.opacity(0.40))
            .border_color(cx.theme().border)
            .when(narrow, |this| this.w_full().max_h(px(150.)).border_t_1())
            .when(!narrow, |this| this.w(px(236.)).h_full().border_l_1())
            .overflow_y_scrollbar()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div().text_sm().font_weight(FontWeight::SEMIBOLD).child(
                            if selected.is_none() && stats.is_some() {
                                t!("table.details")
                            } else {
                                t!("table.cell")
                            }
                            .to_string(),
                        ),
                    )
                    .child(
                        Button::new("table-details-close")
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(t!("app.close").to_string())
                            .tooltip(t!("app.close").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.details_open = false;
                                cx.notify();
                            })),
                    ),
            );
        if let Some((row, column, cell)) = selected {
            let value = match cell {
                Some(Some(value)) if value.is_empty() => t!("table.empty_text").to_string(),
                Some(Some(value)) => value,
                Some(None) => "NULL".to_string(),
                None => t!("table.loading").to_string(),
            };
            section
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            t!(
                                "table.cell_position",
                                column = column.name,
                                row = row.map_or_else(|| "…".into(), format_number)
                            )
                            .to_string(),
                        ),
                )
                .child(div().text_sm().whitespace_normal().child(value))
        } else {
            section
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("table.select_cell").to_string()),
                )
                .children(
                    stats
                        .into_iter()
                        .flat_map(|stats| stats.sums)
                        .filter_map(|sum| {
                            let value = sum.value?;
                            Some(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap_2()
                                    .text_sm()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!("Σ {}", sum.column)),
                                    )
                                    .child(
                                        div().font_features(TABULAR_FIGURES.clone()).child(value),
                                    ),
                            )
                        }),
                )
        }
    }

    fn render_grid(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (count, sort, filter, selection, stats, error) = {
            let shared = self.shared.lock().expect("grid state");
            let filters = shared.query.filters.clone();
            let filtered = !filters.is_empty();
            let count = if shared.stats_pending && filtered {
                t!("table.filtering").to_string()
            } else if shared.error.is_some() && shared.filtered_rows == 0 && filtered {
                t!("table.load_failed").to_string()
            } else if filtered {
                t!(
                    "table.filtered_count",
                    shown = format_number(shared.filtered_rows),
                    total = format_number(shared.total_rows),
                )
                .to_string()
            } else {
                let label = if self.preview {
                    "preview.row_count"
                } else {
                    "table.row_count"
                };
                t!(label, count = format_number(shared.total_rows)).to_string()
            };
            let sort = match &shared.query.sort {
                Some(sort) => {
                    let column = if sort.is_row_number() {
                        "#"
                    } else {
                        &sort.column
                    };
                    if sort.descending {
                        t!("table.descending", column = column).to_string()
                    } else {
                        t!("table.ascending", column = column).to_string()
                    }
                }
                None => t!("table.unsorted").to_string(),
            };
            (
                count,
                sort,
                filters,
                shared.selection,
                (self.details_open && self.embedded && !self.analysis_preview)
                    .then(|| shared.stats.clone()),
                shared.error.clone(),
            )
        };
        let narrow = window.viewport_size().width < px(760.);
        let density = match cx.global::<Density>() {
            Density::Compact => Size::XSmall,
            Density::Comfortable => Size::Medium,
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .when(!self.preview && !self.analysis_preview, |this| {
                this.child(self.render_toolbar(cx))
            })
            .when(!self.embedded, |this| {
                this.child(self.render_filter(filter, cx))
            })
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .bg(cx.theme().danger.opacity(0.10))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child(error),
                        )
                        .child(
                            Button::new("retry-table")
                                .small()
                                .outline()
                                .label(t!("app.retry").to_string())
                                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .when(narrow, |this| this.flex_col())
                    .child(
                        div()
                            .min_w_0()
                            .min_h_0()
                            .flex_1()
                            .capture_key_down(cx.listener(Self::grid_key_down))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseDownEvent, _, _| {
                                    this.shared.lock().expect("grid state").suppress_select = false;
                                }),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    let active = {
                                        let mut shared = this.shared.lock().expect("grid state");
                                        let active = shared.drag_active;
                                        shared.finish_drag();
                                        active
                                    };
                                    if active {
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                                    let active = {
                                        let mut shared = this.shared.lock().expect("grid state");
                                        let active = shared.drag_active;
                                        shared.finish_drag();
                                        active
                                    };
                                    if active {
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                DataTable::new(&self.table)
                                    .accessibility_label(self.title.clone())
                                    .header_row_height(px(43.))
                                    .with_size(density)
                                    .stripe(true)
                                    .bordered(false),
                            ),
                    )
                    .when(self.details_open, |this| {
                        this.child(self.render_details(selection, stats, narrow, cx))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .font_features(TABULAR_FIGURES.clone())
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().muted.opacity(0.35))
                    .child(div().child(count))
                    .when_some(
                        self.notice.clone().or_else(|| {
                            selection.filter(|range| !range.is_single()).map(|range| {
                                let cells = format_number(range.cells() as u64);
                                (t!("table.selected_cells", cells = cells).to_string(), false)
                            })
                        }),
                        |this, (notice, error)| {
                            this.child(
                                div()
                                    .min_w_0()
                                    .when(error, |this| this.text_color(cx.theme().danger))
                                    .child(notice),
                            )
                        },
                    )
                    .when(!self.preview, |this| {
                        this.child(div().min_w_0().truncate().child(sort))
                    }),
            )
    }
}

impl Render for VirtualTable {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.section {
            DatasetSection::Table => self.render_grid(window, cx).into_any_element(),
            DatasetSection::Sql => match &self.sql_console {
                Some(console) => console.clone().into_any_element(),
                None => div().into_any_element(),
            },
            DatasetSection::Details => self.render_profile(window, cx).into_any_element(),
            DatasetSection::Analysis => self.render_analysis(window, cx).into_any_element(),
            // Workspace owns the shared dashboard body, this entity keeps the section bar.
            DatasetSection::Dashboard => return self.render_sections(cx).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .when(!self.embedded, |this| this.child(self.render_sections(cx)))
            .child(div().flex_1().min_h_0().min_w_0().child(content))
            .into_any_element()
    }
}

pub fn fit_column_widths(
    window: &Window,
    columns: &[ColumnSpec],
    rows: &[Vec<Option<String>>],
) -> Vec<f32> {
    let style = window.text_style();
    let body_size = window.rem_size() * 0.875;
    let type_size = window.rem_size() * 0.75;
    let padding = Size::Medium.table_cell_padding();
    let cell_space = (padding.left + padding.right).as_f32() + 12.;
    let sort_space = (type_size + px(4.)).as_f32();
    let width = |value: &str, size: Pixels, body: bool| {
        let line = value
            .chars()
            .take(80)
            .map(|ch| if matches!(ch, '\r' | '\n') { ' ' } else { ch })
            .collect::<String>();
        let mut run = style.to_run(line.len());
        if body {
            run.font.features = TABULAR_FIGURES.clone();
        }
        window
            .text_system()
            .shape_line(line.into(), size, &[run], None)
            .width
            .as_f32()
    };
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let heading = width(&column.name, body_size, false).max(width(
                &column.duck_type,
                type_size,
                false,
            )) + sort_space
                + cell_space;
            rows.iter()
                .take(100)
                .filter_map(|row| row.get(index)?.as_deref())
                .map(|value| width(value, body_size, true) + cell_space)
                .fold(heading, f32::max)
                .ceil()
                .clamp(72., 440.)
        })
        .collect()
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
    use std::sync::Arc;

    use super::{
        ColumnSelection, GridData, SessionTab, VirtualTable, analysis_source,
        columns_in_display_order,
    };
    use csvx_engine::EngineHandle;
    use csvx_engine::{ColumnSpec, Filter, GridQuery, SortKey};
    use csvx_service::QueryService;

    fn column(name: &str) -> ColumnSpec {
        ColumnSpec {
            name: name.into(),
            duck_type: "VARCHAR".into(),
        }
    }

    fn names(columns: &[ColumnSpec]) -> Vec<&str> {
        columns.iter().map(|column| column.name.as_str()).collect()
    }

    #[test]
    fn column_selection_defaults_to_all_and_can_clear_all_columns() {
        let all = vec![column("region"), column("amount"), column("note")];
        let mut selection = ColumnSelection::new(all.clone(), &all);
        assert_eq!(selection.visible(), all);

        assert!(selection.set_visible("amount", false));
        assert_eq!(names(&selection.visible()), ["region", "note"]);
        assert!(!selection.is_visible("AMOUNT"));

        assert!(selection.set_visible("region", false));
        assert!(selection.set_visible("note", false));
        assert!(selection.visible().is_empty());
        assert_eq!(selection.visible_count(), 0);
        assert!(!selection.set_visible("note", false));

        assert!(selection.set_visible("amount", true));
        assert_eq!(names(&selection.visible()), ["amount"]);
        assert!(selection.show_all());
        assert_eq!(selection.visible(), all);

        assert!(selection.hide_all());
        assert!(selection.visible().is_empty());
        assert!(!selection.hide_all());
        assert!(selection.show_all());
        assert_eq!(selection.visible(), all);
    }

    #[test]
    fn column_selection_restores_when_all_columns_are_hidden() {
        let all = vec![column("region"), column("amount"), column("note")];
        let selection = ColumnSelection::new(all.clone(), &[]);
        assert_eq!(names(&selection.all), ["region", "amount", "note"]);
        assert!(selection.visible().is_empty());
        assert!(!selection.is_visible("region"));
    }

    #[test]
    fn column_selection_reorders_visible_and_hidden_columns() {
        let all = vec![column("region"), column("amount"), column("note")];
        let mut selection = ColumnSelection::new(all.clone(), &all);
        assert!(selection.set_visible("amount", false));

        assert!(selection.move_column(2, 1));
        assert_eq!(names(&selection.all), ["region", "note", "amount"]);
        assert_eq!(names(&selection.visible()), ["region", "note"]);

        assert!(selection.move_column(1, 0));
        assert_eq!(names(&selection.visible()), ["note", "region"]);
        assert!(!selection.move_column(0, 0));
        assert!(!selection.move_column(3, 0));

        assert!(selection.show_all());
        assert_eq!(names(&selection.visible()), ["note", "region", "amount"]);
        assert!(selection.move_column(0, 2));
        assert_eq!(names(&selection.all), ["region", "amount", "note"]);
        assert!(!selection.show_all());
    }

    #[test]
    fn column_selection_restores_saved_visible_order() {
        let all = vec![column("region"), column("amount"), column("note")];
        let saved = [column("note"), column("region")];
        let ordered = columns_in_display_order(&all, &saved);
        assert_eq!(names(&ordered), ["note", "region", "amount"]);
        let selection = ColumnSelection::new(ordered, &saved);
        assert_eq!(names(&selection.all), ["note", "region", "amount"]);
        assert_eq!(names(&selection.visible()), ["note", "region"]);
        assert!(!selection.is_visible("amount"));
    }

    #[test]
    fn column_selection_preserves_hidden_column_order_in_the_full_list() {
        let all = vec![column("note"), column("amount"), column("region")];
        let visible = [column("note"), column("region")];
        let mut selection = ColumnSelection::new(all, &visible);
        assert_eq!(names(&selection.all), ["note", "amount", "region"]);
        assert_eq!(names(&selection.visible()), ["note", "region"]);
        assert!(selection.set_visible("amount", true));
        assert_eq!(names(&selection.visible()), ["note", "amount", "region"]);
    }

    #[test]
    fn column_selection_reconciles_a_replaced_dataset_schema() {
        let all = vec![column("note"), column("region"), column("amount")];
        let visible = [column("note"), column("region")];
        let mut selection = ColumnSelection::new(all, &visible);

        selection.replace(&[column("amount"), column("note"), column("added")]);
        assert_eq!(names(&selection.all), ["note", "amount", "added"]);
        assert_eq!(names(&selection.visible()), ["note", "added"]);
        assert!(!selection.is_visible("amount"));
        assert!(selection.is_visible("added"));
    }

    #[gpui_kit::test]
    fn clearing_columns_refreshes_table_state_column_cache(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::settings::Settings::default().apply(cx);
        });
        let service = Arc::new(QueryService::new(EngineHandle::open_in_memory().unwrap()));
        let columns = vec![column("region"), column("amount"), column("note")];
        let tab = SessionTab {
            title: "test".into(),
            table: "missing_table".into(),
            columns: columns.clone(),
            all_columns: columns,
            query: GridQuery::default(),
            filter_column: String::new(),
            filter_value: String::new(),
            widths: vec![100., 100., 100.],
            chart_width: 340.0,
            analytics: None,
        };
        let (grid, cx) = cx.add_window_view(move |window, cx| {
            VirtualTable::new(
                service,
                tab,
                GridData::Table {
                    rows: 0,
                    snapshot: None,
                },
                window,
                cx,
            )
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        cx.update(|window, cx| {
            grid.update(cx, |grid, cx| grid.clear_all_columns(window, cx));
            window.draw(cx).clear(cx);
            assert!(grid.read(cx).columns.is_empty());
        });
    }

    #[test]
    fn sections_show_sql_between_table_and_details() {
        use super::DatasetSection::{Analysis, Dashboard, Details, Sql, Table};

        assert_eq!(
            super::DatasetSection::available(true),
            &[Table, Sql, Details, Analysis, Dashboard]
        );
        assert_eq!(
            super::DatasetSection::available(false),
            &[Table, Sql, Details, Analysis]
        );
    }

    #[test]
    fn drag_selection_extends_and_suppresses_the_following_click() {
        let mut shared = super::Shared::default();
        shared.begin_drag(2, 1, false, 3);
        assert_eq!(
            shared.selection,
            Some(super::CellRange {
                anchor: (2, 1),
                end: (2, 1),
            })
        );
        shared.extend_drag(4, 2, 3);
        assert_eq!(
            shared.selection,
            Some(super::CellRange {
                anchor: (2, 1),
                end: (4, 2),
            })
        );
        shared.finish_drag();
        assert!(shared.suppress_select);
        assert!(!shared.drag_active);
    }

    #[test]
    fn row_number_drag_selects_full_rows_without_copying_row_numbers() {
        let mut shared = super::Shared::default();
        shared.begin_drag(1, 0, false, 3);
        shared.extend_drag(3, 0, 3);
        let range = shared.selection.expect("selection");
        assert_eq!(range.rows(), 1..=3);
        assert_eq!(range.columns(), 1..=3);
    }

    #[test]
    fn analysis_source_exposes_one_global_filter_as_search() {
        let query = GridQuery {
            filters: vec![
                Filter::all_columns(" wholesale ".into()),
                Filter::all_columns("north".into()),
                Filter::all_columns("active".into()),
            ],
            sort: Some(SortKey::row_number(false)),
            ..GridQuery::default()
        };
        let source = analysis_source(&query);
        assert_eq!(source.search, "north");
        assert_eq!(
            source.filters,
            [query.filters[0].clone(), query.filters[2].clone()]
        );
        assert!(source.sort.is_none());
    }
}
