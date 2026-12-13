use csvx_engine::{GridQuery, SavedTable};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use super::{Screen, Workspace};
use crate::{session::SessionTab, virtual_table::fit_column_widths};

#[derive(Default)]
pub(super) struct Library {
    pub(super) tables: Vec<SavedTable>,
    pub(super) loading: bool,
    pub(super) operation: bool,
    pub(super) error: Option<String>,
}

impl Workspace {
    pub(super) fn show_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.screen = Screen::Library;
        self.refresh_library(window, cx);
        cx.notify();
    }

    fn refresh_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.loading {
            return;
        }
        self.library.loading = true;
        self.library.error = None;
        self.views = crate::views::ViewStore::load();
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = engine.saved_tables().await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.library.loading = false;
                match result {
                    Ok(tables) => this.library.tables = tables,
                    Err(error) => this.library.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_saved_table(&mut self, table: SavedTable, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.operation {
            return;
        }
        if let Some(index) = self
            .tables
            .iter()
            .position(|tab| tab.read(cx).database_name() == table.name)
        {
            self.screen = Screen::Table(index);
            self.save_session(cx);
            cx.notify();
            return;
        }
        self.library.operation = true;
        self.library.error = None;
        cx.notify();
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let info = engine.saved_table_info(table.name).await;
            let sample = match &info {
                Ok(info) => engine
                    .page(info.name.clone(), info.columns.clone(), 0, 100)
                    .await
                    .ok(),
                Err(_) => None,
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.library.operation = false;
                match info {
                    Ok(info) => {
                        let widths = fit_column_widths(
                            window,
                            &info.columns,
                            sample.as_ref().map_or(&[], |page| page.rows.as_slice()),
                        );
                        let tab = SessionTab {
                            title: table.title,
                            table: info.name,
                            columns: info.columns,
                            query: GridQuery::default(),
                            filter_column: String::new(),
                            filter_value: String::new(),
                            widths,
                            analytics: None,
                        };
                        let index = this.add_table(tab, info.rows, None, window, cx);
                        this.screen = Screen::Table(index);
                        this.save_session(cx);
                    }
                    Err(error) => this.library.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_saved_table(
        &mut self,
        table: SavedTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.operation || self.library.loading {
            return;
        }
        self.library.operation = true;
        self.library.error = None;
        cx.notify();
        let confirmation = window.prompt(
            PromptLevel::Warning,
            &t!("library.confirm_delete", title = table.title),
            Some(&t!("library.delete_detail", name = table.name)),
            &[
                PromptButton::cancel(t!("app.cancel").to_string()),
                PromptButton::new(t!("library.delete").to_string()),
            ],
            cx,
        );
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = if matches!(confirmation.await, Ok(1)) {
                Some(engine.delete_saved_table(table.name.clone()).await)
            } else {
                None
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.library.operation = false;
                match result {
                    Some(Ok(())) => {
                        for index in (0..this.tables.len()).rev() {
                            if this.tables[index].read(cx).database_name() == table.name {
                                this.close_tab(index, window, cx);
                            }
                        }
                        this.sql_drafts.remove(&table.name);
                        this.query.invalidate_catalog();
                        this.library.tables.retain(|entry| entry.name != table.name);
                        this.refresh_library(window, cx);
                    }
                    Some(Err(error)) => this.library.error = Some(error.to_string()),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.library.loading
            || self.library.operation
            || self.imports.busy()
            || self.sql_running;
        div()
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!("library.title").to_string()),
                    )
                    .child(
                        Button::new("refresh-library")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .accessibility_label(t!("library.refresh").to_string())
                            .tooltip(t!("library.refresh").to_string())
                            .disabled(disabled)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.refresh_library(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .when_some(self.library.error.clone(), |this, error| {
                this.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .when(
                self.library.tables.is_empty() && self.views.views.is_empty(),
                |this| {
                    this.child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Database)
                                    .large()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                div().font_weight(FontWeight::MEDIUM).child(
                                    if self.library.loading {
                                        t!("library.loading")
                                    } else {
                                        t!("library.empty")
                                    }
                                    .to_string(),
                                ),
                            )
                            .when(!self.library.loading, |this| {
                                this.child(self.open_csv_button(cx))
                            }),
                    )
                },
            )
            .when(!self.library.tables.is_empty(), |this| {
                this.child(
                    div()
                        .id("saved-tables")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .overflow_y_scrollbar()
                        .children(
                            self.library
                                .tables
                                .iter()
                                .enumerate()
                                .map(|(index, table)| {
                                    let open = table.clone();
                                    let delete = table.clone();
                                    div()
                                        .flex()
                                        .min_w_0()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap_3()
                                        .px_2()
                                        .py_2()
                                        .border_b_1()
                                        .border_color(cx.theme().border)
                                        .child(
                                            Icon::new(IconName::FileSpreadsheet)
                                                .small()
                                                .text_color(cx.theme().muted_foreground),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .truncate()
                                                        .child(table.title.clone()),
                                                )
                                                .when(table.title != table.name, |this| {
                                                    this.child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(cx.theme().muted_foreground)
                                                            .truncate()
                                                            .child(table.name.clone()),
                                                    )
                                                }),
                                        )
                                        .child(
                                            Button::new(("saved-open", index))
                                                .small()
                                                .outline()
                                                .label(t!("library.open").to_string())
                                                .disabled(disabled)
                                                .accessibility_label(
                                                    t!("library.open_named", title = table.title)
                                                        .to_string(),
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_saved_table(
                                                            open.clone(),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new(("saved-delete", index))
                                                .small()
                                                .ghost()
                                                .icon(IconName::Trash)
                                                .tooltip(t!("library.delete").to_string())
                                                .disabled(disabled)
                                                .accessibility_label(
                                                    t!("library.delete_named", title = table.title)
                                                        .to_string(),
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.delete_saved_table(
                                                            delete.clone(),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                )),
                                        )
                                }),
                        ),
                )
            })
            .child(self.render_library_views(cx))
    }
}
