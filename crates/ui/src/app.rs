use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use csvx_engine::{
    ColumnSpec, EngineHandle, Filter, FilterOp, GridQuery, Inspection, ProgressEvent, QueryResult,
    SortKey, Stats, TableInfo,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use crate::settings::{Density, LocaleSetting, Settings, ThemeSetting};

enum Screen {
    Welcome,
    Preview(Box<Inspection>),
    Table(usize),
    Sql,
}

struct TableView {
    title: String,
    info: TableInfo,
    rows: Vec<Vec<Option<String>>>,
    offset: u64,
    loading: bool,
    query: GridQuery,
    filtered_rows: u64,
    stats: Stats,
    filter_column: String,
}

pub struct Workspace {
    engine: EngineHandle,
    settings: Settings,
    screen: Screen,
    tables: Vec<TableView>,
    busy: bool,
    error: Option<String>,
    settings_open: bool,
    filter_input: Entity<InputState>,
    import_progress: Option<ProgressEvent>,
    sql_input: Entity<TextareaState>,
    sql_result: Option<QueryResult>,
    sql_error: Option<String>,
    sql_running: bool,
}

impl Workspace {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut startup_error = None;
        let engine = match EngineHandle::open(Settings::db_path()) {
            Ok(engine) => engine,
            Err(error) => {
                tracing::error!("failed to open workspace database: {error}");
                startup_error = Some(format!(
                    "workspace database is unavailable, using a temporary in-memory database: {error}"
                ));
                EngineHandle::open_in_memory().expect("in-memory DuckDB")
            }
        };

        settings.apply(cx);

        let events = engine.events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if this.busy {
                        this.import_progress = Some(event);
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        let filter_input = cx.new(|cx| InputState::new(window, cx));
        let sql_input =
            cx.new(|cx| TextareaState::new(window, cx).default_value("SELECT 1 AS answer;"));

        Self {
            engine,
            settings,
            screen: Screen::Welcome,
            tables: Vec::new(),
            busy: false,
            error: startup_error,
            settings_open: false,
            filter_input,
            import_progress: None,
            sql_input,
            sql_result: None,
            sql_error: None,
            sql_running: false,
        }
    }

    fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let engine = self.engine.clone();
        self.busy = true;
        self.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV / TSV", &["csv", "tsv"])
                .set_title("Open CSV")
                .pick_file()
                .await;

            let Some(file) = file else {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.busy = false;
                    cx.notify();
                });
                return;
            };

            let path = file.path().to_path_buf();
            match engine.inspect(path).await {
                Ok(inspection) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.busy = false;
                        this.screen = Screen::Preview(Box::new(inspection));
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.busy = false;
                        this.import_progress = None;
                        this.error = Some(error.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn import_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Preview(inspection) = &self.screen else {
            return;
        };
        if self.busy {
            return;
        }

        let engine = self.engine.clone();
        let spec = inspection.spec.clone();
        let table = table_name(Path::new(&spec.path));
        let title = Path::new(&spec.path)
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| "CSV".to_string());
        let page_size = self.settings.page_size;
        self.busy = true;
        self.error = None;
        self.import_progress = Some(ProgressEvent {
            phase: "import".into(),
            pct: Some(0.0),
            rows: 0,
            total: 0,
        });
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let imported = engine.import(spec, table.clone()).await;
            match imported {
                Ok(info) => {
                    let query = GridQuery::default();
                    let page = engine
                        .page_query(
                            table.clone(),
                            info.columns.clone(),
                            query.clone(),
                            0,
                            page_size,
                        )
                        .await;
                    match page {
                        Ok(page) => {
                            let stats = engine
                                .stats(table.clone(), info.columns.clone(), query.clone())
                                .await
                                .unwrap_or_default();
                            let filter_column = info
                                .columns
                                .first()
                                .map(|column| column.name.clone())
                                .unwrap_or_default();
                            let _ = this.update_in(cx, |this, _, cx| {
                                this.busy = false;
                                this.import_progress = None;
                                let index = this.tables.len();
                                this.tables.push(TableView {
                                    title,
                                    info,
                                    rows: page.rows,
                                    offset: 0,
                                    loading: false,
                                    query,
                                    filtered_rows: stats.rows,
                                    stats,
                                    filter_column,
                                });
                                this.screen = Screen::Table(index);
                                cx.notify();
                            });
                        }
                        Err(error) => {
                            let _ = this.update_in(cx, |this, _, cx| {
                                this.busy = false;
                                this.import_progress = None;
                                this.error = Some(error.to_string());
                                cx.notify();
                            });
                        }
                    }
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.busy = false;
                        this.import_progress = None;
                        this.error = Some(error.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn active_table(&self) -> Option<&TableView> {
        match &self.screen {
            Screen::Table(index) => self.tables.get(*index),
            _ => None,
        }
    }

    fn active_table_mut(&mut self) -> Option<&mut TableView> {
        match &self.screen {
            Screen::Table(index) => self.tables.get_mut(*index),
            _ => None,
        }
    }

    fn load_page(&mut self, offset: u64, window: &mut Window, cx: &mut Context<Self>) {
        let index = match &self.screen {
            Screen::Table(index) => *index,
            _ => return,
        };
        let Some(table) = self.tables.get(index) else {
            return;
        };
        if table.loading {
            return;
        }
        let info = table.info.clone();
        let query = table.query.clone();
        let engine = self.engine.clone();
        let page_size = self.settings.page_size;
        if let Some(table) = self.tables.get_mut(index) {
            table.loading = true;
        }
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let page = engine
                .page_query(
                    info.name.clone(),
                    info.columns.clone(),
                    query.clone(),
                    offset,
                    page_size,
                )
                .await;
            match page {
                Ok(page) => {
                    let stats = engine
                        .stats(info.name.clone(), info.columns.clone(), query)
                        .await
                        .unwrap_or_default();
                    let _ = this.update_in(cx, |this, _, cx| {
                        if let Screen::Table(index) = &this.screen {
                            if let Some(table) = this.tables.get_mut(*index) {
                                table.rows = page.rows;
                                table.offset = page.offset;
                                table.loading = false;
                                table.filtered_rows = stats.rows;
                                table.stats = stats;
                            }
                        }
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        if let Screen::Table(index) = &this.screen {
                            if let Some(table) = this.tables.get_mut(*index) {
                                table.loading = false;
                            }
                        }
                        this.error = Some(error.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn apply_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.filter_input.read(cx).value().to_string();
        let Some(table) = self.active_table_mut() else {
            return;
        };
        table.query.filters = if value.trim().is_empty() {
            Vec::new()
        } else {
            vec![Filter {
                column: table.filter_column.clone(),
                op: FilterOp::Contains,
                value,
            }]
        };
        table.offset = 0;
        self.load_page(0, window, cx);
    }

    fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(table) = self.active_table_mut() {
            table.query.filters.clear();
            table.offset = 0;
        }
        self.load_page(0, window, cx);
    }

    fn cycle_filter_column(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.active_table_mut() else {
            return;
        };
        if table.info.columns.is_empty() {
            return;
        }
        let current = table
            .info
            .columns
            .iter()
            .position(|column| column.name == table.filter_column)
            .unwrap_or(0) as i32;
        let next = (current + delta).rem_euclid(table.info.columns.len() as i32) as usize;
        table.filter_column = table.info.columns[next].name.clone();
        table.query.filters.clear();
        table.offset = 0;
        self.load_page(0, window, cx);
    }

    fn toggle_sort(&mut self, column: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(table) = self.active_table_mut() else {
            return;
        };
        table.query.sort = match &table.query.sort {
            Some(sort) if sort.column == column => {
                if sort.descending {
                    None
                } else {
                    Some(SortKey {
                        column,
                        descending: true,
                    })
                }
            }
            _ => Some(SortKey {
                column,
                descending: false,
            }),
        };
        table.offset = 0;
        self.load_page(0, window, cx);
    }

    fn run_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sql_running {
            return;
        }
        let sql = self.sql_input.read(cx).value().to_string();
        if sql.trim().is_empty() {
            self.sql_error = Some("SQL query is empty".into());
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.sql_running = true;
        self.sql_error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            match engine.run_sql(sql, 20_000).await {
                Ok(result) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.sql_running = false;
                        this.sql_result = Some(result);
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.sql_running = false;
                        this.sql_error = Some(error.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn export_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.sql_input.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV", &["csv"])
                .save_file()
                .await;
            let Some(file) = file else {
                return;
            };
            let path = file.path().to_path_buf();
            match engine.export_csv(sql, path).await {
                Ok(_) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.sql_error = None;
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.sql_error = Some(error.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn render_sql(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let result_count = self
            .sql_result
            .as_ref()
            .map(|result| result.rows.len())
            .unwrap_or(0);

        let result: AnyElement = if let Some(result) = &self.sql_result {
            if result.columns.is_empty() {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(result.message.clone().unwrap_or_else(|| "OK".into()))
                    .into_any_element()
            } else {
                let columns = result
                    .columns
                    .iter()
                    .map(|name| ColumnSpec {
                        name: name.clone(),
                        duck_type: String::new(),
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .gap_2()
                    .min_h(px(0.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "{} · {} ms{}{}",
                                result_count,
                                result.elapsed_ms,
                                if result.truncated {
                                    " · truncated"
                                } else {
                                    ""
                                },
                                ""
                            )),
                    )
                    .child(self.render_grid(&columns, &result.rows, None, false, cx))
                    .into_any_element()
            }
        } else {
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("sql.empty").to_string())
                .into_any_element()
        };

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
                    .child(div().text_size(px(20.)).child(t!("sql.title").to_string()))
                    .child(div().flex_1())
                    .child(
                        Button::new("sql-run")
                            .label(t!("sql.run").to_string())
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.run_sql(window, cx))),
                    )
                    .child(
                        Button::new("sql-export")
                            .label(t!("sql.export").to_string())
                            .outline()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export_sql(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .h(px(180.))
                    .flex()
                    .flex_col()
                    .child(Textarea::new(&self.sql_input).h(px(180.))),
            )
            .when_some(self.sql_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .child(result)
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.apply(cx);
        self.settings.save();
        cx.notify();
    }

    fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Welcome;
        self.error = None;
        cx.notify();
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(52.))
            .px_4()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().text_size(px(16.)).child(t!("app.title").to_string()))
            .child(div().flex_1())
            .child(
                Button::new("open-file")
                    .label(t!("app.open").to_string())
                    .on_click(cx.listener(|this, _, window, cx| this.open_file(window, cx))),
            )
            .child(
                Button::new("open-sql")
                    .label("SQL")
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.screen = Screen::Sql;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("open-settings")
                    .label(t!("app.settings").to_string())
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_open = !this.settings_open;
                        cx.notify();
                    })),
            )
    }

    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tables.len() {
            return;
        }
        let active = match &self.screen {
            Screen::Table(active) => Some(*active),
            _ => None,
        };
        self.tables.remove(index);
        if let Some(active) = active {
            if self.tables.is_empty() {
                self.screen = Screen::Welcome;
            } else if active > index {
                self.screen = Screen::Table(active - 1);
            } else if active >= self.tables.len() {
                self.screen = Screen::Table(self.tables.len() - 1);
            }
        }
        cx.notify();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(36.))
            .px_3()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border);

        for (index, table) in self.tables.iter().enumerate() {
            let active = matches!(self.screen, Screen::Table(current) if current == index);
            let mut tab = Button::new(format!("tab-{index}")).label(table.title.clone());
            tab = if active { tab.primary() } else { tab.ghost() };
            bar = bar
                .child(tab.on_click(cx.listener(move |this, _, _, cx| {
                    this.screen = Screen::Table(index);
                    cx.notify();
                })))
                .child(
                    Button::new(format!("tab-close-{index}"))
                        .label("×")
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| this.close_tab(index, cx))),
                );
        }

        let sql_active = matches!(self.screen, Screen::Sql);
        let mut sql = Button::new("tab-sql").label("SQL");
        sql = if sql_active {
            sql.primary()
        } else {
            sql.ghost()
        };
        bar.child(div().flex_1())
            .child(sql.on_click(cx.listener(|this, _, _, cx| {
                this.screen = Screen::Sql;
                cx.notify();
            })))
    }

    fn render_welcome(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_4()
            .child(
                div()
                    .text_size(px(26.))
                    .child(t!("welcome.title").to_string()),
            )
            .child(
                div()
                    .max_w(px(620.))
                    .text_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("welcome.subtitle").to_string()),
            )
            .child(
                Button::new("welcome-open")
                    .label(t!("app.open").to_string())
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.open_file(window, cx))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("welcome.hint").to_string()),
            )
    }

    fn render_preview(&self, inspection: &Inspection, cx: &mut Context<Self>) -> impl IntoElement {
        let name = Path::new(&inspection.spec.path)
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| inspection.spec.path.clone());

        let meta = format!(
            "{} · {} · {} · {}",
            name,
            format_bytes(inspection.file_size),
            format!(
                "{} {}",
                inspection.spec.columns.len(),
                t!("preview.columns").to_lowercase()
            ),
            format!(
                "{}: {}",
                t!("preview.delimiter"),
                delimiter_label(inspection.spec.delimiter)
            )
        );

        div()
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_size(px(20.))
                    .child(t!("preview.title").to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(meta),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("preview.detected").to_string()),
            )
            .when(self.busy, |this| {
                this.child(self.render_import_progress(cx))
            })
            .child(self.render_grid(
                &inspection.spec.columns,
                &inspection.preview,
                None,
                false,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("preview-cancel")
                            .label(t!("app.cancel").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| this.close_preview(cx))),
                    )
                    .child(
                        Button::new("preview-import")
                            .label(t!("app.import").to_string())
                            .primary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.import_current(window, cx)),
                            ),
                    ),
            )
    }

    fn render_import_progress(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let width: f32 = 360.0;
        let (label, fill) = match &self.import_progress {
            Some(progress) => {
                let pct = progress.pct;
                let width_f = width as f64;
                let fill = pct
                    .map(|pct| (pct / 100.0 * width_f).clamp(0.0, width_f) as f32)
                    .unwrap_or(0.0);
                let label = match pct {
                    Some(pct) => format!(
                        "{} · {:.0}% · {} {}",
                        t!("status.importing"),
                        pct,
                        format_number(progress.rows),
                        t!("table.rows")
                    ),
                    None => format!(
                        "{} · {} {}",
                        t!("status.importing"),
                        format_number(progress.rows),
                        t!("table.rows")
                    ),
                };
                (label, fill)
            }
            None => (t!("status.importing").to_string(), 0.0),
        };

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .child(
                div()
                    .w(px(width))
                    .h(px(8.))
                    .rounded_full()
                    .bg(cx.theme().muted)
                    .child(
                        div()
                            .h_full()
                            .w(px(fill))
                            .rounded_full()
                            .bg(cx.theme().primary),
                    ),
            )
    }

    fn render_table(&self, table: &TableView, cx: &mut Context<Self>) -> impl IntoElement {
        let page_size = self.settings.page_size.max(1) as u64;
        let page_number = table.offset / page_size + 1;
        let total_pages = (table.filtered_rows + page_size - 1) / page_size;

        let total_label = if table.filtered_rows == table.info.rows {
            format!("{} {}", format_number(table.info.rows), t!("table.rows"))
        } else {
            format!(
                "{} / {} {}",
                format_number(table.filtered_rows),
                format_number(table.info.rows),
                t!("table.rows")
            )
        };

        let sums = table
            .stats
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
                    .child(div().text_size(px(20.)).child(table.info.name.clone()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(total_label),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("table-prev")
                            .label(t!("table.prev").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(table) = this.active_table() {
                                    let offset =
                                        table.offset.saturating_sub(this.settings.page_size as u64);
                                    this.load_page(offset, window, cx);
                                }
                            })),
                    )
                    .child(div().text_sm().child(format!(
                        "{} {} / {}",
                        t!("table.page"),
                        page_number,
                        total_pages.max(1)
                    )))
                    .child(
                        Button::new("table-next")
                            .label(t!("table.next").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(table) = this.active_table() {
                                    let offset = table.offset + this.settings.page_size as u64;
                                    if offset < table.filtered_rows {
                                        this.load_page(offset, window, cx);
                                    }
                                }
                            })),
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
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cycle_filter_column(-1, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .min_w(px(150.))
                            .text_sm()
                            .child(table.filter_column.clone()),
                    )
                    .child(
                        Button::new("filter-column-next")
                            .label("›")
                            .ghost()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cycle_filter_column(1, window, cx)
                            })),
                    )
                    .child(div().w(px(260.)).child(Input::new(&self.filter_input)))
                    .child(
                        Button::new("filter-apply")
                            .label(t!("table.apply_filter").to_string())
                            .primary()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.apply_filter(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("filter-clear")
                            .label(t!("table.clear").to_string())
                            .outline()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.clear_filter(window, cx)),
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
            .child(self.render_grid(
                &table.info.columns,
                &table.rows,
                table.query.sort.as_ref(),
                true,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(if table.loading {
                                t!("table.loading").to_string()
                            } else {
                                format!(
                                    "{} {} · {}",
                                    format_number(table.offset + table.rows.len() as u64),
                                    t!("table.rows"),
                                    sums
                                )
                            }),
                    )
                    .child(
                        Button::new("table-open-another")
                            .label(t!("table.open_another").to_string())
                            .outline()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_file(window, cx)),
                            ),
                    ),
            )
    }

    fn render_grid(
        &self,
        columns: &[ColumnSpec],
        rows: &[Vec<Option<String>>],
        sort: Option<&SortKey>,
        sortable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cell_width = px(160.);
        let compact = self.settings.density == Density::Compact;
        let row_padding = if compact { px(3.) } else { px(6.) };

        let mut header = div()
            .flex()
            .flex_row()
            .bg(cx.theme().muted)
            .border_b_1()
            .border_color(cx.theme().border);

        for column in columns {
            let marker = match sort {
                Some(sort) if sort.column == column.name => {
                    if sort.descending {
                        " ▼"
                    } else {
                        " ▲"
                    }
                }
                _ => "",
            };
            let mut cell = div()
                .id(format!("hdr-{}", column.name))
                .w(cell_width)
                .flex_shrink_0()
                .px_2()
                .py_2()
                .text_sm()
                .child(format!("{}{marker}", column.name))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(column.duck_type.clone()),
                );
            if sortable {
                let key = column.name.clone();
                cell = cell
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.toggle_sort(key.clone(), window, cx)
                    }));
            }
            header = header.child(cell);
        }

        let body = div()
            .flex()
            .flex_col()
            .children(rows.iter().enumerate().map(|(index, row)| {
                let background = if index % 2 == 0 {
                    cx.theme().background
                } else {
                    cx.theme().muted.opacity(0.35)
                };
                div()
                    .flex()
                    .flex_row()
                    .bg(background)
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.6))
                    .children(row.iter().map(|cell| {
                        let (text, color) = match cell {
                            Some(value) => (value.clone(), cx.theme().foreground),
                            None => ("NULL".to_string(), cx.theme().muted_foreground),
                        };
                        div()
                            .w(cell_width)
                            .flex_shrink_0()
                            .px_2()
                            .py(row_padding)
                            .text_sm()
                            .text_color(color)
                            .child(text)
                    }))
            }));

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .border_1()
            .border_color(cx.theme().border)
            .rounded(px(6.))
            .overflow_hidden()
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(body),
            )
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = div()
            .w(px(480.))
            .flex()
            .flex_col()
            .gap_4()
            .p_5()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .rounded_lg()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(18.))
                            .child(t!("settings.title").to_string()),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("settings-close")
                            .label(t!("settings.close").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settings_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(self.setting_choices(
                t!("settings.language").to_string(),
                &[
                    (
                        "settings-lang-system",
                        t!("settings.system").to_string(),
                        self.settings.locale == LocaleSetting::System,
                        SettingsChoice::Locale(LocaleSetting::System),
                    ),
                    (
                        "settings-lang-en",
                        t!("settings.english").to_string(),
                        self.settings.locale == LocaleSetting::En,
                        SettingsChoice::Locale(LocaleSetting::En),
                    ),
                    (
                        "settings-lang-ru",
                        t!("settings.russian").to_string(),
                        self.settings.locale == LocaleSetting::Ru,
                        SettingsChoice::Locale(LocaleSetting::Ru),
                    ),
                ],
                cx,
            ))
            .child(self.setting_choices(
                t!("settings.theme").to_string(),
                &[
                    (
                        "settings-theme-system",
                        t!("settings.system").to_string(),
                        self.settings.theme == ThemeSetting::System,
                        SettingsChoice::Theme(ThemeSetting::System),
                    ),
                    (
                        "settings-theme-light",
                        t!("settings.light").to_string(),
                        self.settings.theme == ThemeSetting::Light,
                        SettingsChoice::Theme(ThemeSetting::Light),
                    ),
                    (
                        "settings-theme-dark",
                        t!("settings.dark").to_string(),
                        self.settings.theme == ThemeSetting::Dark,
                        SettingsChoice::Theme(ThemeSetting::Dark),
                    ),
                ],
                cx,
            ))
            .child(self.setting_choices(
                t!("settings.density").to_string(),
                &[
                    (
                        "settings-density-comfortable",
                        t!("settings.comfortable").to_string(),
                        self.settings.density == Density::Comfortable,
                        SettingsChoice::Density(Density::Comfortable),
                    ),
                    (
                        "settings-density-compact",
                        t!("settings.compact").to_string(),
                        self.settings.density == Density::Compact,
                        SettingsChoice::Density(Density::Compact),
                    ),
                ],
                cx,
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.hint").to_string()),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().foreground.opacity(0.18))
            .child(panel)
    }

    fn setting_choices(
        &self,
        title: String,
        choices: &[(&'static str, String, bool, SettingsChoice)],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let buttons = choices.iter().map(|(id, label, selected, choice)| {
            let choice = *choice;
            let mut button = Button::new(*id).label(label.clone());
            button = if *selected {
                button.primary()
            } else {
                button.outline()
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                match choice {
                    SettingsChoice::Locale(value) => this.settings.locale = value,
                    SettingsChoice::Theme(value) => this.settings.theme = value,
                    SettingsChoice::Density(value) => this.settings.density = value,
                }
                this.apply_settings(cx);
            }))
        });

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(title),
            )
            .child(div().flex().flex_row().gap_2().children(buttons))
    }
}

#[derive(Clone, Copy)]
enum SettingsChoice {
    Locale(LocaleSetting),
    Theme(ThemeSetting),
    Density(Density),
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.screen {
            Screen::Welcome => self.render_welcome(cx).into_any_element(),
            Screen::Preview(inspection) => self.render_preview(inspection, cx).into_any_element(),
            Screen::Table(index) => match self.tables.get(*index) {
                Some(table) => self.render_table(table, cx).into_any_element(),
                None => self.render_welcome(cx).into_any_element(),
            },
            Screen::Sql => self.render_sql(cx).into_any_element(),
        };

        let status = if self.busy {
            t!("status.loading").to_string()
        } else {
            t!("status.ready").to_string()
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_top_bar(cx))
            .child(self.render_tabs(cx))
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .bg(cx.theme().danger.opacity(0.12))
                        .border_b_1()
                        .border_color(cx.theme().danger)
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child(format!("{}: {error}", t!("error.title"))),
                        ),
                )
            })
            .child(div().flex_1().min_h(px(0.)).child(content))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(28.))
                    .px_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(status),
            )
            .when(self.settings_open, |this| {
                this.child(self.render_settings(cx))
            })
    }
}

fn table_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".to_string());
    let mut sanitized = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    while sanitized.contains("__") {
        sanitized = sanitized.replace("__", "_");
    }
    let sanitized = sanitized.trim_matches('_');
    let sanitized = if sanitized.is_empty() {
        "data".to_string()
    } else {
        sanitized.to_string()
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    format!("ds_{sanitized}_{stamp}")
}

fn delimiter_label(delimiter: char) -> String {
    match delimiter {
        '\t' => "Tab".to_string(),
        ' ' => "Space".to_string(),
        other => other.to_string(),
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let bytes = bytes as f64;
    if bytes >= GB {
        format!("{:.2} GB", bytes / GB)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes / MB)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes / KB)
    } else {
        format!("{bytes:.0} B")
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
