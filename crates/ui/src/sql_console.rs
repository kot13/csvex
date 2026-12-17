use std::rc::Rc;
use std::sync::Arc;

use csvx_engine::sql::quote_ident;
use csvx_engine::{EngineError, QueryResult, ResultTable};
use csvx_service::{QueryService, ResultSource};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{CompletionMenuOptions, Editor, EditorState, InputEvent};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use crate::delimited;
use crate::session::SessionTab;
use crate::sql_completion::SqlCompletionProvider;
use crate::virtual_table::{GridData, TableChanged, VirtualTable, fit_column_widths};

pub(crate) enum SqlConsoleEvent {
    SaveQuery {
        sql: String,
    },
    OpenResultTab {
        table: Arc<ResultTable>,
        title: String,
    },
}

struct SqlRun {
    /// SQL text passed to DuckDB. It can be a selected part of the editor.
    query: String,
    /// Full editor contents when the run started, used for "query changed".
    editor_text: String,
    result: Arc<QueryResult>,
    can_export_all: bool,
}

/// SQL editor and result snapshot for one workspace console or one dataset tab.
pub(crate) struct SqlConsole {
    service: Arc<QueryService>,
    input: Entity<EditorState>,
    completion: Rc<SqlCompletionProvider>,
    catalog_generation: u64,
    run: Option<Arc<SqlRun>>,
    grid: Option<Entity<VirtualTable>>,
    grid_subscription: Option<Subscription>,
    error: Option<String>,
    running: bool,
    exporting: bool,
    export_status: Option<String>,
    show_heading: bool,
}

impl SqlConsole {
    pub(crate) fn new(
        service: Arc<QueryService>,
        source_table: Option<String>,
        show_heading: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let completion = SqlCompletionProvider::new();
        let initial = default_query(source_table.as_deref());
        completion.set_source_table(source_table);
        let completion_for_editor = completion.clone();
        let input = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .default_value(initial);
            editor.lsp_mut().completion_menu = CompletionMenuOptions {
                max_width: px(480.),
            };
            editor.lsp_mut().completion_provider = Some(completion_for_editor);
            editor
        });
        cx.subscribe(&input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            service,
            input,
            completion,
            catalog_generation: 0,
            run: None,
            grid: None,
            grid_subscription: None,
            error: None,
            running: false,
            exporting: false,
            export_status: None,
            show_heading,
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.running || self.exporting
    }

    pub(crate) fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_catalog(window, cx);
        self.input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn load_query(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(sql, window, cx));
        self.error = None;
        self.refresh_catalog(window, cx);
        self.input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn refresh_catalog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        let engine = self.service.engine();
        let completion = self.completion.clone();
        cx.spawn_in(window, async move |this, cx| match engine.catalog().await {
            Ok(catalog) => {
                let _ = this.update(cx, |this, cx| {
                    if this.catalog_generation == generation {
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

    fn run_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sql = self.input.read(cx).value().to_string();
        self.execute(sql, window, cx);
    }

    fn run_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.input.read(cx).selected_value().to_string();
        let Some(sql) = selection_query(&selected) else {
            self.error = Some(t!("sql.selection_empty").to_string());
            cx.notify();
            return;
        };
        self.execute(sql.to_string(), window, cx);
    }

    fn execute(&mut self, sql: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.service.importing() {
            return;
        }
        let sql = sql.trim().to_string();
        if sql.is_empty() {
            self.error = Some(t!("sql.editor_empty").to_string());
            cx.notify();
            return;
        }
        let editor_text = self.input.read(cx).value().to_string();
        let service = self.service.clone();
        let engine = service.engine();
        self.running = true;
        self.error = None;
        self.export_status = None;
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
                        this.running = false;
                        this.grid = None;
                        this.grid_subscription = None;
                        match snapshot {
                            Ok(Some(snapshot)) => {
                                if let Err(error) = this.service.register_result(
                                    snapshot.clone(),
                                    sql.clone(),
                                    ResultSource::Console,
                                    result.truncated,
                                ) {
                                    tracing::warn!("could not register SQL result: {error}");
                                }
                                let tab = SessionTab {
                                    title: t!("sql.result_tab").to_string(),
                                    table: snapshot.info.name.clone(),
                                    all_columns: snapshot.info.columns.clone(),
                                    columns: snapshot.info.columns.clone(),
                                    query: csvx_engine::GridQuery::default(),
                                    filter_column: String::new(),
                                    filter_value: String::new(),
                                    widths: fit_column_widths(
                                        window,
                                        &snapshot.info.columns,
                                        &result.rows,
                                    ),
                                    chart_width: 340.0,
                                    analytics: None,
                                };
                                let grid = cx.new(|cx| {
                                    VirtualTable::new(
                                        this.service.clone(),
                                        tab,
                                        GridData::QueryResult(snapshot),
                                        window,
                                        cx,
                                    )
                                });
                                this.grid_subscription =
                                    Some(cx.subscribe_in(&grid, window, Self::grid_event));
                                this.grid = Some(grid);
                            }
                            Ok(None) => {}
                            Err(error) => this.error = Some(error.to_string()),
                        }
                        this.run = Some(Arc::new(SqlRun {
                            query: sql,
                            editor_text,
                            result,
                            can_export_all,
                        }));
                        if schema_changed {
                            this.service.invalidate_catalog();
                            this.refresh_catalog(window, cx);
                        }
                        cx.notify();
                    });
                }
                Err(error) => {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.running = false;
                        if !matches!(error, EngineError::Cancelled) {
                            this.error = Some(error.to_string());
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn grid_event(
        &mut self,
        grid: &Entity<VirtualTable>,
        event: &TableChanged,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, TableChanged::OpenTab) {
            return;
        }
        let grid = grid.read(cx);
        if let Some(table) = grid.result_table.clone() {
            cx.emit(SqlConsoleEvent::OpenResultTab {
                table,
                title: grid.title.clone(),
            });
        }
    }

    fn save_query(&mut self, cx: &mut Context<Self>) {
        let sql = self.input.read(cx).value().to_string();
        if sql.trim().is_empty() {
            return;
        }
        cx.emit(SqlConsoleEvent::SaveQuery { sql });
    }

    fn export(&mut self, all_rows: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self
            .run
            .clone()
            .filter(|run| !run.result.columns.is_empty())
        else {
            return;
        };
        if self.exporting || self.running || (all_rows && !run.can_export_all) {
            return;
        }
        self.exporting = true;
        self.export_status = None;
        self.error = None;
        cx.notify();
        let engine = self.service.engine();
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
                this.exporting = false;
                match result {
                    Some(Ok(path)) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        this.export_status =
                            Some(t!("table.export_saved", file = name).to_string());
                    }
                    Some(Err(error)) => this.error = Some(error),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl EventEmitter<SqlConsoleEvent> for SqlConsole {}

impl Render for SqlConsole {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let run = self.run.as_deref();
        let input_value = self.input.read(cx).value();
        let query_changed = run.is_some_and(|run| run.editor_text != input_value.as_ref());
        let exportable = run.is_some_and(|run| !run.result.columns.is_empty());
        let can_export_all = run.is_some_and(|run| run.can_export_all);
        let disabled = self.running || self.exporting || self.service.importing();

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
                    .children(self.grid.iter().cloned())
                    .into_any_element()
            }
        } else {
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("sql.empty").to_string())
                .into_any_element()
        };

        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .gap_3()
            .when(self.show_heading, |this| {
                this.child(div().text_size(px(20.)).child(t!("sql.title").to_string()))
            });

        root.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(div().flex_1())
                .child(
                    Button::new("sql-run")
                        .label(t!("sql.run").to_string())
                        .primary()
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, window, cx| this.run_all(window, cx))),
                )
                .child(
                    Button::new("sql-run-selection")
                        .label(t!("sql.run_selection").to_string())
                        .outline()
                        .disabled(disabled)
                        .tooltip(t!("sql.run_selection_hint").to_string())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.run_selection(window, cx)),
                        ),
                )
                .child(
                    Button::new("sql-save-view")
                        .label(t!("views.save_query").to_string())
                        .outline()
                        .disabled(disabled || input_value.trim().is_empty())
                        .on_click(cx.listener(|this, _, _, cx| this.save_query(cx))),
                )
                .child(
                    Button::new("sql-export")
                        .label(
                            if self.exporting {
                                t!("table.exporting")
                            } else {
                                t!("sql.export")
                            }
                            .to_string(),
                        )
                        .outline()
                        .disabled(disabled || !exportable)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.export(false, window, cx)),
                        ),
                )
                .when(can_export_all, |this| {
                    this.child(
                        Button::new("sql-export-all")
                            .label(t!("sql.export_all").to_string())
                            .outline()
                            .disabled(disabled)
                            .tooltip(t!("sql.export_all_hint").to_string())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export(true, window, cx)),
                            ),
                    )
                })
                .when(self.running, |this| {
                    let engine = self.service.engine();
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
                .child(Editor::new(&self.input).h(px(180.))),
        )
        .when(query_changed, |this| {
            this.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("sql.changed").to_string()),
            )
        })
        .when_some(self.error.clone(), |this, error| {
            this.child(div().text_sm().text_color(cx.theme().danger).child(error))
        })
        .when_some(self.export_status.clone(), |this, status| {
            this.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(status),
            )
        })
        .child(result)
    }
}

fn default_query(source_table: Option<&str>) -> String {
    source_table.map_or_else(
        || "SELECT 1 AS answer;".into(),
        |table| format!("SELECT *\nFROM {}\nLIMIT 100;", quote_ident(table)),
    )
}

fn selection_query(selection: &str) -> Option<&str> {
    let selection = selection.trim();
    (!selection.is_empty()).then_some(selection)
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
    use super::{default_query, selection_query};

    #[test]
    fn default_query_uses_the_quoted_source_table() {
        assert_eq!(default_query(None), "SELECT 1 AS answer;");
        assert_eq!(
            default_query(Some("sales 2026")),
            "SELECT *\nFROM \"sales 2026\"\nLIMIT 100;"
        );
    }

    #[test]
    fn selection_query_requires_non_empty_selected_text() {
        assert_eq!(selection_query("  SELECT 1; \n"), Some("SELECT 1;"));
        assert_eq!(selection_query("   \n\t"), None);
    }
}
