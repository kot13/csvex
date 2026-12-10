mod import;
mod library;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use csvx_engine::{EngineError, EngineHandle, GridQuery, ProgressEvent, QueryResult, ResultTable};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{CompletionMenuOptions, Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use crate::desktop;
use crate::settings::{Density, LocaleSetting, Settings, ThemeSetting};
use crate::sql_completion::SqlCompletionProvider;
use crate::virtual_table::{GridData, TableChanged, VirtualTable, fit_column_widths};
use crate::{
    delimited,
    session::{Session, SessionTab},
};

enum Screen {
    Library,
    Import(usize),
    Table(usize),
    Sql,
}

struct SqlRun {
    query: String,
    result: Arc<QueryResult>,
    can_export_all: bool,
}

struct SqlSource {
    table: String,
    title: String,
    _snapshot: Option<Arc<ResultTable>>,
}

pub struct Workspace {
    engine: EngineHandle,
    temporary_workspace: bool,
    settings: Settings,
    screen: Screen,
    tables: Vec<Entity<VirtualTable>>,
    tab_scroll: ScrollHandle,
    subscriptions: Vec<Subscription>,
    imports: import::Imports,
    error: Option<String>,
    settings_open: bool,
    picker_open: bool,
    library: library::Library,
    import_progress: Option<ProgressEvent>,
    sql_input: Entity<EditorState>,
    sql_completion: Rc<SqlCompletionProvider>,
    sql_catalog_generation: u64,
    sql_run: Option<Arc<SqlRun>>,
    sql_grid: Option<Entity<VirtualTable>>,
    sql_subscription: Option<Subscription>,
    sql_source: Option<SqlSource>,
    sql_drafts: HashMap<String, String>,
    sql_error: Option<String>,
    sql_running: bool,
    sql_exporting: bool,
    sql_export_status: Option<String>,
}

impl Workspace {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (engine, temporary_workspace) = match EngineHandle::open(Settings::db_path()) {
            Ok(engine) => (engine, false),
            Err(error) => {
                tracing::error!("failed to open workspace database: {error}");
                (
                    EngineHandle::open_in_memory().expect("in-memory DuckDB"),
                    true,
                )
            }
        };

        settings.apply(cx);

        let events = engine.events();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if this.import_progress.is_some() {
                        this.import_progress = Some(event);
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        let sql_completion = SqlCompletionProvider::new();
        let sql_input = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .default_value("SELECT 1 AS answer;");
            editor.lsp_mut().completion_menu = CompletionMenuOptions {
                max_width: px(480.),
            };
            editor.lsp_mut().completion_provider = Some(sql_completion.clone());
            editor
        });
        cx.subscribe(&sql_input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();

        let mut workspace = Self {
            engine,
            temporary_workspace,
            settings,
            screen: Screen::Library,
            tables: Vec::new(),
            tab_scroll: ScrollHandle::new(),
            subscriptions: Vec::new(),
            imports: import::Imports::default(),
            error: None,
            settings_open: false,
            picker_open: false,
            library: library::Library::default(),
            import_progress: None,
            sql_input,
            sql_completion,
            sql_catalog_generation: 0,
            sql_run: None,
            sql_grid: None,
            sql_subscription: None,
            sql_source: None,
            sql_drafts: HashMap::new(),
            sql_error: None,
            sql_running: false,
            sql_exporting: false,
            sql_export_status: None,
        };

        workspace.show_library(window, cx);
        if let Ok(path) = std::env::var("CSVX_OPEN_FILE") {
            workspace.inspect_path(PathBuf::from(path), window, cx);
        } else if !temporary_workspace
            && let Some(session) = Session::load()
            && !session.tabs.is_empty()
        {
            workspace.restore_session(session, window, cx);
        }
        workspace
    }

    fn restore_session(&mut self, session: Session, window: &mut Window, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            for mut tab in session.tabs {
                let rows = match engine.count(tab.table.clone()).await {
                    Ok(rows) => rows,
                    Err(error) => {
                        tracing::warn!("skipping missing table {}: {error}", tab.table);
                        continue;
                    }
                };
                let sample = if tab.widths.is_empty() {
                    engine
                        .page(tab.table.clone(), tab.columns.clone(), 0, 100)
                        .await
                        .ok()
                } else {
                    None
                };
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(sample) = sample {
                        tab.widths = fit_column_widths(window, &tab.columns, &sample.rows);
                    }
                    this.add_table(tab, rows, None, window, cx);
                });
            }
            let active = session.active.unwrap_or(0);
            let _ = this.update_in(cx, |this, _, cx| {
                if !this.tables.is_empty() {
                    if matches!(this.screen, Screen::Library) {
                        this.screen = Screen::Table(active.min(this.tables.len() - 1));
                    }
                    this.save_session(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn schedule_session_save(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.save_session(cx));
        })
        .detach();
    }

    fn save_session(&self, cx: &App) {
        if self.temporary_workspace {
            return;
        }
        let mut tabs = Vec::new();
        let mut active = None;
        for (index, table) in self.tables.iter().enumerate() {
            let table = table.read(cx);
            if table.result_table.is_some() {
                continue;
            }
            if matches!(self.screen, Screen::Table(current) if current == index) {
                active = Some(tabs.len());
            }
            tabs.push(table.session_tab(cx));
        }
        Session {
            version: 1,
            tabs,
            active,
        }
        .save();
    }

    fn add_table(
        &mut self,
        tab: SessionTab,
        rows: u64,
        snapshot: Option<Arc<ResultTable>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let table = cx.new(|cx| {
            VirtualTable::new(
                self.engine.clone(),
                tab,
                GridData::Table { rows, snapshot },
                window,
                cx,
            )
        });
        self.subscriptions
            .push(self.observe_grid(&table, window, cx));
        self.tables.push(table);
        cx.notify();
        self.tables.len() - 1
    }

    fn observe_grid(
        &self,
        grid: &Entity<VirtualTable>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(grid, window, |this, grid, event, window, cx| match event {
            TableChanged::Query => {
                if grid.read(cx).result_table.is_none() {
                    this.schedule_session_save(cx);
                }
            }
            TableChanged::OpenSql => {
                let grid = grid.read(cx);
                let tab = grid.session_tab(cx);
                let source = SqlSource {
                    table: tab.table,
                    title: tab.title,
                    _snapshot: grid.result_table.clone(),
                };
                this.switch_sql(Some(source), window, cx);
            }
            TableChanged::OpenTab => {
                let source = grid.read(cx);
                let mut tab = source.session_tab(cx);
                let rows = source.total_rows();
                let snapshot = source.result_table.clone();
                if this
                    .tables
                    .iter()
                    .any(|table| table.read(cx).title == tab.title)
                {
                    tab.title = (2..)
                        .map(|index| format!("{} · {index}", tab.title))
                        .find(|title| {
                            this.tables
                                .iter()
                                .all(|table| table.read(cx).title != *title)
                        })
                        .expect("available tab title");
                }
                let index = this.add_table(tab, rows, snapshot, window, cx);
                this.screen = Screen::Table(index);
                this.save_session(cx);
                cx.notify();
            }
        })
    }

    fn switch_sql(
        &mut self,
        source: Option<SqlSource>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sql_running || self.sql_exporting {
            return;
        }
        let key = |source: &Option<SqlSource>| {
            source
                .as_ref()
                .map(|source| source.table.clone())
                .unwrap_or_default()
        };
        let previous = key(&self.sql_source);
        let next = key(&source);
        let source_table = source.as_ref().map(|source| source.table.clone());
        if previous != next {
            self.sql_drafts
                .insert(previous, self.sql_input.read(cx).value().to_string());
            let query = self.sql_drafts.get(&next).cloned().unwrap_or_else(|| {
                if next.is_empty() {
                    "SELECT 1 AS answer;".into()
                } else {
                    format!(
                        "SELECT *\nFROM {}\nLIMIT 100;",
                        csvx_engine::sql::quote_ident(&next)
                    )
                }
            });
            self.sql_input
                .update(cx, |input, cx| input.set_value(query, window, cx));
            self.sql_source = source;
            self.sql_error = None;
        }
        self.sql_completion.set_source_table(source_table);
        self.screen = Screen::Sql;
        self.refresh_sql_catalog(window, cx);
        self.sql_input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn refresh_sql_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sql_catalog_generation = self.sql_catalog_generation.wrapping_add(1);
        let generation = self.sql_catalog_generation;
        let engine = self.engine.clone();
        let completion = self.sql_completion.clone();
        cx.spawn_in(window, async move |this, cx| match engine.catalog().await {
            Ok(catalog) => {
                let _ = this.update(cx, |this, cx| {
                    if this.sql_catalog_generation == generation {
                        completion.set_catalog(Arc::new(catalog));
                        cx.notify();
                    }
                });
            }
            Err(error) => {
                tracing::warn!("failed to load SQL completion catalog: {error}");
            }
        })
        .detach();
    }

    pub(crate) fn desktop_command(
        &mut self,
        command: desktop::Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            desktop::Command::OpenCsv => {
                self.settings_open = false;
                self.open_file(window, cx);
            }
            desktop::Command::Preferences => self.settings_open = true,
            desktop::Command::ShowTables => self.show_library(window, cx),
            desktop::Command::ToggleFullscreen => window.toggle_fullscreen(),
            desktop::Command::ShowWindow | desktop::Command::Quit => {}
        }
        cx.notify();
    }

    fn run_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sql_running || self.sql_exporting || self.imports.busy() {
            return;
        }
        let sql = self.sql_input.read(cx).value().to_string();
        if sql.trim().is_empty() {
            self.sql_error = Some(t!("sql.editor_empty").to_string());
            cx.notify();
            return;
        }
        let engine = self.engine.clone();
        self.sql_running = true;
        self.sql_error = None;
        self.sql_export_status = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            match engine.run_sql(sql.clone(), 20_000).await {
                Ok(result) => {
                    let result = Arc::new(result);
                    let snapshot = if result.columns.is_empty() {
                        Ok(None)
                    } else {
                        engine.store_result(result.clone()).await.map(Some)
                    };
                    let can_export_all =
                        result.truncated && csvx_engine::sql::copy_to_csv_sql(&sql, "").is_ok();
                    let schema_changed = result.columns.is_empty();
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.sql_running = false;
                        this.sql_grid = None;
                        this.sql_subscription = None;
                        match snapshot {
                            Ok(Some(snapshot)) => {
                                let tab = SessionTab {
                                    title: t!("sql.result_tab").to_string(),
                                    table: snapshot.info.name.clone(),
                                    columns: snapshot.info.columns.clone(),
                                    query: GridQuery::default(),
                                    filter_column: String::new(),
                                    filter_value: String::new(),
                                    widths: fit_column_widths(
                                        window,
                                        &snapshot.info.columns,
                                        &result.rows,
                                    ),
                                };
                                let grid = cx.new(|cx| {
                                    VirtualTable::new(
                                        this.engine.clone(),
                                        tab,
                                        GridData::QueryResult(snapshot),
                                        window,
                                        cx,
                                    )
                                });
                                this.sql_subscription = Some(this.observe_grid(&grid, window, cx));
                                this.sql_grid = Some(grid);
                            }
                            Ok(None) => {}
                            Err(error) => this.sql_error = Some(error.to_string()),
                        }
                        this.sql_run = Some(Arc::new(SqlRun {
                            query: sql,
                            result,
                            can_export_all,
                        }));
                        if schema_changed {
                            this.refresh_sql_catalog(window, cx);
                        }
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.sql_running = false;
                        if !matches!(error, EngineError::Cancelled) {
                            this.sql_error = Some(error.to_string());
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn export_sql(&mut self, all_rows: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self
            .sql_run
            .clone()
            .filter(|run| !run.result.columns.is_empty())
        else {
            return;
        };
        if self.sql_exporting
            || self.sql_running
            || self.imports.busy()
            || (all_rows && !run.can_export_all)
        {
            return;
        }
        self.sql_exporting = true;
        self.sql_export_status = None;
        self.sql_error = None;
        cx.notify();
        let engine = self.engine.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name("query-result.csv")
                .save_file()
                .await;
            let result = match file {
                Some(file) => {
                    let path = file.path().to_path_buf();
                    let result = if all_rows {
                        engine
                            .export_csv(run.query.clone(), path.clone())
                            .await
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    } else {
                        let destination = path.clone();
                        executor
                            .spawn(
                                async move { delimited::export_result(&run.result, &destination) },
                            )
                            .await
                            .map_err(|error| error.to_string())
                    };
                    Some(result.map(|()| path))
                }
                None => None,
            };
            let _ = this.update_in(cx, |this, _, cx| {
                this.sql_exporting = false;
                match result {
                    Some(Ok(path)) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        this.sql_export_status =
                            Some(t!("table.export_saved", file = name).to_string());
                    }
                    Some(Err(error)) => this.sql_error = Some(error),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_sql(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let run = self.sql_run.as_deref();
        let query_changed =
            run.is_some_and(|run| run.query != self.sql_input.read(cx).value().as_ref());
        let exportable = run.is_some_and(|run| !run.result.columns.is_empty());
        let can_export_all = run.is_some_and(|run| run.can_export_all);
        let disabled = self.sql_running || self.sql_exporting || self.imports.busy();

        let result: AnyElement = if let Some(SqlRun { result, .. }) = run {
            if result.columns.is_empty() {
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(result.message.clone().unwrap_or_else(|| "OK".into()))
                    .into_any_element()
            } else {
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
                            .child(
                                t!(
                                    "sql.result_info",
                                    rows = format_number(result.rows.len() as u64),
                                    time = result.elapsed_ms,
                                )
                                .to_string(),
                            )
                            .when(result.truncated, |this| {
                                this.child(" · ").child(t!("sql.truncated").to_string())
                            }),
                    )
                    .children(self.sql_grid.iter().cloned())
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
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(div().text_size(px(20.)).child(t!("sql.title").to_string()))
                    .when_some(self.sql_source.as_ref(), |this, source| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(source.title.clone()),
                        )
                        .child(
                            Button::new("sql-switch-workspace")
                                .small()
                                .ghost()
                                .label(t!("sql.workspace").to_string())
                                .disabled(disabled)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_sql(None, window, cx)
                                })),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("sql-run")
                            .label(t!("sql.run").to_string())
                            .primary()
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| this.run_sql(window, cx))),
                    )
                    .child(
                        Button::new("sql-export")
                            .label(
                                if self.sql_exporting {
                                    t!("table.exporting")
                                } else {
                                    t!("sql.export")
                                }
                                .to_string(),
                            )
                            .outline()
                            .disabled(disabled || !exportable)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.export_sql(false, window, cx)
                            })),
                    )
                    .when(can_export_all, |this| {
                        this.child(
                            Button::new("sql-export-all")
                                .label(t!("sql.export_all").to_string())
                                .outline()
                                .disabled(disabled)
                                .tooltip(t!("sql.export_all_hint").to_string())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.export_sql(true, window, cx)
                                })),
                        )
                    })
                    .when(self.sql_running, |this| {
                        let engine = self.engine.clone();
                        this.child(
                            Button::new("sql-stop")
                                .label(t!("app.cancel").to_string())
                                .outline()
                                .on_click(move |_, _, _| engine.cancel()),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(180.))
                    .flex()
                    .flex_col()
                    .child(Editor::new(&self.sql_input).h(px(180.))),
            )
            .when(query_changed, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("sql.changed").to_string()),
                )
            })
            .when_some(self.sql_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .when_some(self.sql_export_status.clone(), |this, status| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(status),
                )
            })
            .child(result)
    }

    fn apply_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.apply(cx);
        self.settings.save();
        desktop::update_menus(cx);
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tables.len() {
            return;
        }
        let active = match &self.screen {
            Screen::Table(active) => Some(*active),
            _ => None,
        };
        self.tables.remove(index);
        drop(self.subscriptions.remove(index));
        if let Some(active) = active {
            if self.tables.is_empty() {
                self.show_library(window, cx);
            } else if active > index {
                self.screen = Screen::Table(active - 1);
            } else if active >= self.tables.len() {
                self.screen = Screen::Table(self.tables.len() - 1);
            }
        }
        self.save_session(cx);
        cx.notify();
    }

    fn render_tabs(&self, fullscreen: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tabs = div()
            .id("workspace-tab-list")
            .flex()
            .min_w_0()
            .items_center()
            .gap_2()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll);

        for (index, table) in self.tables.iter().enumerate() {
            let active = matches!(self.screen, Screen::Table(current) if current == index);
            let title = table.read(cx).title.clone();
            tabs = tabs.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .rounded_md()
                    .when(active, |this| this.bg(cx.theme().table_active))
                    .child(
                        Button::new(format!("tab-{index}"))
                            .small()
                            .ghost()
                            .icon(IconName::FileSpreadsheet)
                            .max_w(px(204.))
                            .label(title.clone())
                            .tooltip(title)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.screen = Screen::Table(index);
                                this.save_session(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(format!("tab-close-{index}"))
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(
                                t!("app.close_tab", file = table.read(cx).title).to_string(),
                            )
                            .tooltip(t!("app.close").to_string())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_tab(index, window, cx)
                            })),
                    ),
            );
        }

        let sql_active = matches!(self.screen, Screen::Sql);
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(44.))
            .border_b_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted.opacity(0.35))
            .child(
                div()
                    .flex_shrink_0()
                    .rounded_md()
                    .when(matches!(self.screen, Screen::Library), |this| {
                        this.bg(cx.theme().table_active)
                    })
                    .child(
                        Button::new("tab-library")
                            .small()
                            .ghost()
                            .icon(IconName::Database)
                            .label(t!("library.title").to_string())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.show_library(window, cx)),
                            ),
                    ),
            )
            .child(tabs.children(self.import_tabs(cx)))
            .child(
                Button::new("tab-new")
                    .small()
                    .ghost()
                    .flex_shrink_0()
                    .icon(IconName::Plus)
                    .accessibility_label(t!("app.add_tab").to_string())
                    .tooltip(t!("app.add_tab").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.new_import_tab(cx);
                    })),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .rounded_md()
                    .when(sql_active, |this| this.bg(cx.theme().table_active))
                    .child(
                        Button::new("tab-sql")
                            .small()
                            .ghost()
                            .icon(IconName::SquareTerminal)
                            .label(t!("sql.title").to_string())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.screen = Screen::Sql;
                                this.save_session(cx);
                                cx.notify();
                            })),
                    ),
            )
            .when(fullscreen, |this| {
                this.child(
                    Button::new("exit-fullscreen")
                        .small()
                        .ghost()
                        .icon(IconName::Minimize2)
                        .accessibility_label(t!("app.exit_fullscreen").to_string())
                        .tooltip(t!("app.exit_fullscreen_hint").to_string())
                        .on_click(|_, window, _| window.toggle_fullscreen()),
                )
            })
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
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(t!("app.close").to_string())
                            .tooltip(t!("app.close").to_string())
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.screen {
            Screen::Library => self.render_library(cx).into_any_element(),
            Screen::Import(id) => self.render_import_tab(*id, cx),
            Screen::Table(index) => match self.tables.get(*index) {
                Some(table) => {
                    if std::env::var_os("CSVX_DEBUG_GRID").is_some() {
                        eprintln!("workspace render Table({index})");
                    }
                    table.clone().into_any_element()
                }
                None => self.render_library(cx).into_any_element(),
            },
            Screen::Sql => self.render_sql(cx).into_any_element(),
        };

        div()
            .id("csv-explorer")
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.settings_open
                    || event.keystroke.modifiers.control
                    || !event.keystroke.modifiers.secondary(cx)
                {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "f" if let Screen::Table(index) = this.screen => {
                        if let Some(table) = this.tables.get(index) {
                            table.read(cx).filter_focus_handle(cx).focus(window, cx);
                            cx.stop_propagation();
                        }
                    }
                    _ => {}
                }
            }))
            .child(self.render_tabs(window.is_fullscreen(), cx))
            .when(self.temporary_workspace, |this| {
                this.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .bg(cx.theme().warning.opacity(0.13))
                        .child(t!("status.temporary_workspace").to_string()),
                )
            })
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
            .when(
                self.imports.busy() && !self.active_import_shows_progress(),
                |this| {
                    this.child(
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
                            .child(if self.import_progress.is_some() {
                                t!("status.importing").to_string()
                            } else {
                                t!("status.inspecting").to_string()
                            }),
                    )
                },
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
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let stem = &sanitized[..sanitized.len().min(96)];
    format!("ds_{stem}_{stamp}")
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
