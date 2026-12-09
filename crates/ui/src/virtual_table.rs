use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::{Arc, Mutex};

use csvx_engine::sql::numeric_type;
use csvx_engine::{
    ColumnSpec, EngineHandle, Filter, FilterOp, GridQuery, SortKey, Stats, TableInfo,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use crate::session::SessionTab;

const PAGE_SIZE: usize = 500;

#[derive(Clone, Copy)]
pub enum TableChanged {
    Query,
}

#[derive(Default)]
struct Shared {
    query: GridQuery,
    total_rows: u64,
    filtered_rows: u64,
    stats: Stats,
    pages: HashMap<usize, Arc<Vec<Vec<Option<String>>>>>,
    page_order: VecDeque<usize>,
    pending: HashSet<(u64, usize)>,
    generation: u64,
    stats_pending: bool,
    error: Option<String>,
}

pub struct GridDelegate {
    engine: EngineHandle,
    table_name: String,
    columns: Vec<ColumnSpec>,
    shared: Arc<Mutex<Shared>>,
    view: WeakEntity<VirtualTable>,
}

impl GridDelegate {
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

        let engine = self.engine.clone();
        let table_name = self.table_name.clone();
        let columns = self.columns.clone();
        let shared = self.shared.clone();
        let view = self.view.clone();
        let offset = (page * PAGE_SIZE) as u64;

        cx.spawn(async move |table, cx| {
            let result = engine
                .page_query(table_name, columns, query, offset, PAGE_SIZE as u32)
                .await;

            let mut error = None;
            {
                let mut state = shared.lock().expect("grid state");
                state.pending.remove(&(generation, page));
                if state.generation == generation {
                    match result {
                        Ok(page_data) => {
                            state.pages.insert(page, Arc::new(page_data.rows));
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

            let _ = table.update(cx, |_, cx| cx.notify());
            let _ = view.update(cx, |_, cx| cx.notify());
            if let Some(error) = error {
                tracing::warn!("grid page fetch failed: {error}");
            }
        })
        .detach();
    }

    fn fetch_stats(&mut self, cx: &mut Context<TableState<Self>>) {
        let (generation, query) = {
            let mut shared = self.shared.lock().expect("grid state");
            if shared.stats_pending {
                return;
            }
            shared.stats_pending = true;
            (shared.generation, shared.query.clone())
        };

        let engine = self.engine.clone();
        let table_name = self.table_name.clone();
        let columns = self.columns.clone();
        let shared = self.shared.clone();
        let view = self.view.clone();

        cx.spawn(async move |_, cx| {
            let result = engine.stats(table_name, columns, query).await;
            {
                let mut state = shared.lock().expect("grid state");
                if state.generation == generation {
                    state.stats_pending = false;
                    if let Ok(stats) = result {
                        state.filtered_rows = stats.rows;
                        state.stats = stats;
                    }
                }
            }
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
            shared.stats_pending = false;
            shared.error = None;
        }
        self.fetch_stats(cx);
        self.fetch_page(0, cx);
    }
}

impl TableDelegate for GridDelegate {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.shared
            .lock()
            .expect("grid state")
            .filtered_rows
            .min(usize::MAX as u64) as usize
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let Some(column) = self.columns.get(col_ix) else {
            return Column::new("", "");
        };
        let mut result = Column::new(column.name.clone(), column.name.clone())
            .width(160.)
            .sortable();
        if numeric_type(&column.duck_type) {
            result = result.text_right();
        }
        result
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let column = self.column(col_ix, cx).key.to_string();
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
        cx.notify();
        let _ = self.view.update(cx, |_, cx| cx.emit(TableChanged::Query));
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let cell = {
            let shared = self.shared.lock().expect("grid state");
            let page = row_ix / PAGE_SIZE;
            let row = row_ix % PAGE_SIZE;
            shared
                .pages
                .get(&page)
                .and_then(|rows| rows.get(row))
                .and_then(|cells| cells.get(col_ix))
                .cloned()
        };

        match cell {
            Some(Some(value)) => div().child(value),
            Some(None) => div().text_color(cx.theme().muted_foreground).child("NULL"),
            None => div().text_color(cx.theme().muted_foreground).child("…"),
        }
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        let shared = self.shared.lock().expect("grid state");
        let page = row_ix / PAGE_SIZE;
        let row = row_ix % PAGE_SIZE;
        shared
            .pages
            .get(&page)
            .and_then(|rows| rows.get(row))
            .and_then(|cells| cells.get(col_ix))
            .and_then(|cell| cell.clone())
            .map(SharedString::from)
    }

    fn visible_rows_changed(
        &mut self,
        visible_range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        if visible_range.is_empty() {
            return;
        }
        let first = visible_range.start / PAGE_SIZE;
        let last = visible_range.end.saturating_sub(1) / PAGE_SIZE;
        let from = first.saturating_sub(1);
        let to = last.saturating_add(1);

        let mut pages = Vec::new();
        {
            let shared = self.shared.lock().expect("grid state");
            for page in from..=to {
                if !shared.pages.contains_key(&page)
                    && !shared.pending.contains(&(shared.generation, page))
                {
                    pages.push(page);
                }
            }
        }
        for page in pages {
            self.fetch_page(page, cx);
        }
    }
}

pub struct VirtualTable {
    pub title: String,
    table_name: String,
    columns: Vec<ColumnSpec>,
    engine: EngineHandle,
    shared: Arc<Mutex<Shared>>,
    table: Entity<TableState<GridDelegate>>,
    filter_input: Entity<InputState>,
    filter_column: String,
}

impl VirtualTable {
    pub fn new(
        engine: EngineHandle,
        title: String,
        info: TableInfo,
        query: GridQuery,
        filter_column: String,
        filter_value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_column = if info
            .columns
            .iter()
            .any(|column| column.name == filter_column)
        {
            filter_column
        } else {
            info.columns
                .first()
                .map(|column| column.name.clone())
                .unwrap_or_default()
        };
        let shared = Arc::new(Mutex::new(Shared {
            total_rows: info.rows,
            filtered_rows: info.rows,
            query,
            ..Shared::default()
        }));
        let view = cx.entity().downgrade();

        let delegate = GridDelegate {
            engine: engine.clone(),
            table_name: info.name.clone(),
            columns: info.columns.clone(),
            shared: shared.clone(),
            view,
        };
        let table = cx.new(|cx| {
            TableState::new(delegate, window, cx)
                .sortable(true)
                .row_selectable(false)
                .col_selectable(false)
        });
        let filter_input = cx.new(|cx| {
            let input = InputState::new(window, cx);
            if filter_value.is_empty() {
                input
            } else {
                input.default_value(filter_value)
            }
        });

        table.update(cx, |state, cx| {
            state.delegate_mut().restart(cx);
        });
        if let Ok(row) = std::env::var("CSVX_SCROLL_TO") {
            if let Ok(row) = row.parse::<usize>() {
                let table = table.clone();
                window.on_next_frame(move |_window, cx| {
                    table.update(cx, |state, cx| state.scroll_to_row(row, cx));
                });
            }
        }

        Self {
            title,
            table_name: info.name,
            columns: info.columns,
            engine,
            shared,
            table,
            filter_input,
            filter_column,
        }
    }

    fn export_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let table = self.table_name.clone();
        let columns = self.columns.clone();
        let query = self.shared.lock().expect("grid state").query.clone();
        let shared = self.shared.clone();

        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV", &["csv"])
                .save_file()
                .await;
            let Some(file) = file else {
                return;
            };
            let result = engine
                .export_table_csv(table, columns, query, file.path())
                .await;
            if let Err(error) = result {
                let mut state = shared.lock().expect("grid state");
                state.error = Some(error.to_string());
            }
            let _ = this.update_in(cx, |_, _, cx| cx.notify());
        })
        .detach();
    }

    pub fn session_tab(&self) -> SessionTab {
        let shared = self.shared.lock().expect("grid state");
        let filter_value = shared
            .query
            .filters
            .first()
            .map(|filter| filter.value.clone())
            .unwrap_or_default();
        SessionTab {
            title: self.title.clone(),
            table: self.table_name.clone(),
            columns: self.columns.clone(),
            query: shared.query.clone(),
            filter_column: self.filter_column.clone(),
            filter_value,
        }
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let value = self.filter_input.read(cx).value().to_string();
        {
            let mut shared = self.shared.lock().expect("grid state");
            shared.query.filters = if value.trim().is_empty() {
                Vec::new()
            } else {
                vec![Filter {
                    column: self.filter_column.clone(),
                    op: FilterOp::Contains,
                    value,
                }]
            };
        }
        self.table.update(cx, |state, cx| {
            state.delegate_mut().restart(cx);
        });
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    fn clear_filter(&mut self, cx: &mut Context<Self>) {
        {
            let mut shared = self.shared.lock().expect("grid state");
            shared.query.filters.clear();
        }
        self.table.update(cx, |state, cx| {
            state.delegate_mut().restart(cx);
        });
        cx.emit(TableChanged::Query);
        cx.notify();
    }

    fn cycle_filter_column(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.columns.is_empty() {
            return;
        }
        let current = self
            .columns
            .iter()
            .position(|column| column.name == self.filter_column)
            .unwrap_or(0) as i32;
        let next = (current + delta).rem_euclid(self.columns.len() as i32) as usize;
        self.filter_column = self.columns[next].name.clone();
        self.clear_filter(cx);
    }
}

impl EventEmitter<TableChanged> for VirtualTable {}

impl Render for VirtualTable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::env::var_os("CSVX_DEBUG_GRID").is_some() {
            eprintln!("render virtual table: {}", self.title);
        }
        let (total, filtered, stats, error) = {
            let shared = self.shared.lock().expect("grid state");
            (
                shared.total_rows,
                shared.filtered_rows,
                shared.stats.clone(),
                shared.error.clone(),
            )
        };

        let count_label = if filtered == total {
            format!("{} {}", format_number(total), t!("table.rows"))
        } else {
            format!(
                "{} / {} {}",
                format_number(filtered),
                format_number(total),
                t!("table.rows")
            )
        };
        let sums = stats
            .sums
            .iter()
            .filter_map(|sum| {
                sum.value
                    .as_ref()
                    .map(|value| format!("Σ {} = {}", sum.column, value))
            })
            .collect::<Vec<_>>()
            .join(" · ");

        div()
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(div().text_size(px(20.)).child(self.title.clone()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(count_label),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{}: {}", t!("preview.columns"), self.columns.len())),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("filter-column-prev")
                            .label("‹")
                            .ghost()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.cycle_filter_column(-1, cx)),
                            ),
                    )
                    .child(
                        div()
                            .min_w(px(150.))
                            .text_sm()
                            .child(self.filter_column.clone()),
                    )
                    .child(
                        Button::new("filter-column-next")
                            .label("›")
                            .ghost()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.cycle_filter_column(1, cx)),
                            ),
                    )
                    .child(div().w(px(260.)).child(Input::new(&self.filter_input)))
                    .child(
                        Button::new("filter-apply")
                            .label(t!("table.apply_filter").to_string())
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.apply_filter(cx))),
                    )
                    .child(
                        Button::new("filter-clear")
                            .label(t!("table.clear").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.clear_filter(cx))),
                    )
                    .child(
                        Button::new("table-export")
                            .label(t!("table.export").to_string())
                            .outline()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_csv(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("table.sort_hint").to_string()),
                    ),
            )
            .when_some(error, |this, error| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .child(DataTable::new(&self.table).stripe(true).bordered(true)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if sums.is_empty() {
                        format!("{} {}", format_number(filtered), t!("table.rows"))
                    } else {
                        sums
                    }),
            )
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
