//! Save/open/delete UI for named dataset views and saved SQL queries.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use super::{Screen, Workspace};
use crate::session::SessionTab;
use crate::views::{SavedView, SavedViewKind, apply_columns, prune_analytics, prune_query};
use crate::virtual_table::fit_column_widths;

pub(super) struct SaveViewDialog {
    pub title: Entity<InputState>,
    /// Snapshot of the thing being saved. For dataset views `columns` is the
    /// full column list; `selected` marks the columns to keep.
    pub kind: SavedViewKind,
    pub selected: Vec<bool>,
    pub error: Option<String>,
}

impl Workspace {
    pub(super) fn open_save_view(
        &mut self,
        kind: SavedViewKind,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("views.name_hint").to_string()));
        input.update(cx, |input, cx| input.set_value(title, window, cx));
        cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.save_view(cx);
            }
        })
        .detach();
        let selected = match &kind {
            SavedViewKind::Dataset { columns, .. } => columns.iter().map(|_| true).collect(),
            SavedViewKind::Sql { .. } => Vec::new(),
        };
        let dialog = SaveViewDialog {
            title: input,
            kind,
            selected,
            error: None,
        };
        dialog.title.focus_handle(cx).focus(window, cx);
        self.save_view = Some(dialog);
        self.view_notice = None;
        cx.notify();
    }

    pub(super) fn cancel_save_view(&mut self, cx: &mut Context<Self>) {
        self.save_view = None;
        cx.notify();
    }

    fn save_view(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.save_view.as_ref() else {
            return;
        };
        let title = dialog.title.read(cx).value().trim().to_string();
        let mut error = None;
        let kind = if title.is_empty() {
            error = Some(t!("views.name_required").to_string());
            None
        } else {
            match &dialog.kind {
                SavedViewKind::Dataset {
                    dataset,
                    query,
                    analytics,
                    columns,
                } => {
                    let selected = columns
                        .iter()
                        .zip(dialog.selected.iter())
                        .filter(|(_, keep)| **keep)
                        .map(|(name, _)| name.clone())
                        .collect::<Vec<_>>();
                    if selected.is_empty() {
                        error = Some(t!("views.empty_columns").to_string());
                        None
                    } else {
                        Some(SavedViewKind::Dataset {
                            dataset: dataset.clone(),
                            columns: selected,
                            query: query.clone(),
                            analytics: analytics.clone(),
                        })
                    }
                }
                SavedViewKind::Sql { sql } => Some(SavedViewKind::Sql { sql: sql.clone() }),
            }
        };
        if let Some(kind) = kind {
            let view = SavedView {
                id: crate::views::new_id(&self.views.views),
                title: title.clone(),
                kind,
            };
            let previous = self.views.clone();
            self.views.upsert(view);
            match self.views.save() {
                Ok(()) => {
                    self.save_view = None;
                    self.view_notice = Some(t!("views.saved", title = title).to_string());
                }
                Err(message) => {
                    self.views = previous;
                    error = Some(t!("views.save_failed", message = message).to_string());
                }
            }
        }
        if let Some(dialog) = self.save_view.as_mut() {
            dialog.error = error;
        }
        cx.notify();
    }

    pub(super) fn render_save_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.save_view.as_ref()?;
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let danger = theme.danger;

        let mut bar = div()
            .id("save-view-bar")
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel_save_view(cx);
                }
            }))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(border)
            .bg(theme.muted.opacity(0.4))
            .child(
                div().text_sm().font_weight(FontWeight::MEDIUM).child(
                    match &dialog.kind {
                        SavedViewKind::Dataset { .. } => t!("views.save"),
                        SavedViewKind::Sql { .. } => t!("views.save_query"),
                    }
                    .to_string(),
                ),
            )
            .child(
                div().w(px(260.)).child(
                    Input::new(&dialog.title)
                        .small()
                        .aria_label(t!("views.name").to_string()),
                ),
            );

        if let SavedViewKind::Dataset { columns, .. } = &dialog.kind {
            let mut picker = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_1()
                .max_h(px(92.))
                .overflow_y_scrollbar()
                .child(
                    div()
                        .mr_1()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("views.columns").to_string()),
                );
            for (index, column) in columns.iter().enumerate() {
                let selected = dialog.selected.get(index).copied().unwrap_or(true);
                let mut button = Button::new(("save-view-column", index))
                    .xsmall()
                    .label(column.clone());
                button = if selected {
                    button.primary()
                } else {
                    button.outline()
                };
                picker = picker.child(button.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(dialog) = this.save_view.as_mut()
                        && let Some(selected) = dialog.selected.get_mut(index)
                    {
                        *selected = !*selected;
                    }
                    cx.notify();
                })));
            }
            bar = bar.child(picker);
        }

        bar = bar
            .child(div().flex_1())
            .child(
                Button::new("save-view-confirm")
                    .small()
                    .primary()
                    .label(t!("views.confirm").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.save_view(cx))),
            )
            .child(
                Button::new("save-view-cancel")
                    .small()
                    .ghost()
                    .label(t!("app.cancel").to_string())
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_save_view(cx))),
            )
            .when_some(dialog.error.clone(), |this, error| {
                this.child(div().text_xs().text_color(danger).child(error))
            })
            .when(
                matches!(&dialog.kind, SavedViewKind::Dataset { .. }),
                |this| {
                    this.child(
                        div()
                            .w_full()
                            .text_xs()
                            .text_color(muted)
                            .child(t!("views.columns_hint").to_string()),
                    )
                },
            );
        Some(bar.into_any_element())
    }

    pub(super) fn render_view_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.view_notice.clone()?;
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
                    Button::new("view-notice-close")
                        .xsmall()
                        .ghost()
                        .icon(IconName::X)
                        .accessibility_label(t!("app.close").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.view_notice = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    /// Saved views section for the library screen.
    pub(super) fn render_library_views(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = theme.border;
        let disabled = self.library.loading || self.library.operation || self.imports.busy();
        let mut section = div().flex().flex_col().gap_2();
        if self.views.views.is_empty() {
            return section.into_any_element();
        }
        section = section.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t!("views.title").to_string()),
        );
        for (index, view) in self.views.views.iter().enumerate() {
            let open = view.clone();
            let delete = view.clone();
            section = section.child(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(Icon::new(IconName::Bookmark).small().text_color(muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(view.title.clone()),
                            )
                            .child({
                                let key = view.kind.label_key();
                                div().text_xs().text_color(muted).child(t!(key).to_string())
                            }),
                    )
                    .child(
                        Button::new(("view-open", index))
                            .small()
                            .outline()
                            .label(t!("library.open").to_string())
                            .disabled(disabled)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_saved_view(open.clone(), window, cx)
                            })),
                    )
                    .child(
                        Button::new(("view-delete", index))
                            .small()
                            .ghost()
                            .icon(IconName::Trash)
                            .tooltip(t!("views.delete").to_string())
                            .disabled(disabled)
                            .accessibility_label(
                                t!("views.delete_named", title = view.title).to_string(),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.delete_saved_view(delete.clone(), window, cx)
                            })),
                    ),
            );
        }
        section.into_any_element()
    }

    pub(super) fn open_saved_view(
        &mut self,
        view: SavedView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.operation {
            return;
        }
        match view.kind.clone() {
            SavedViewKind::Sql { sql } => {
                self.open_saved_sql(sql, window, cx);
            }
            SavedViewKind::Dataset {
                dataset,
                columns,
                query,
                analytics,
            } => {
                self.library.operation = true;
                self.library.error = None;
                cx.notify();
                let engine = self.engine.clone();
                let title = view.title.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let info = engine.saved_table_info(dataset.clone()).await;
                    let sample = match &info {
                        Ok(info) => {
                            let selected = apply_columns(&info.columns, &columns);
                            engine.page(info.name.clone(), selected, 0, 100).await.ok()
                        }
                        Err(_) => None,
                    };
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.library.operation = false;
                        match info {
                            Ok(info) => {
                                let columns = apply_columns(&info.columns, &columns);
                                let query = prune_query(&query, &columns);
                                let analytics = analytics
                                    .as_deref()
                                    .and_then(|analytics| prune_analytics(analytics, &columns));
                                let mut title = title;
                                if this.tables.iter().any(|tab| tab.read(cx).title == title) {
                                    title = (2..)
                                        .map(|suffix| format!("{title} · {suffix}"))
                                        .find(|candidate| {
                                            this.tables
                                                .iter()
                                                .all(|tab| tab.read(cx).title != *candidate)
                                        })
                                        .expect("available view tab title");
                                }
                                let tab = SessionTab {
                                    title,
                                    table: info.name,
                                    widths: fit_column_widths(
                                        window,
                                        &columns,
                                        sample.as_ref().map_or(&[], |page| page.rows.as_slice()),
                                    ),
                                    columns,
                                    query,
                                    filter_column: String::new(),
                                    filter_value: String::new(),
                                    analytics,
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
        }
    }

    pub(super) fn open_saved_sql(
        &mut self,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sql_running || self.sql_exporting {
            return;
        }
        self.switch_sql(None, window, cx);
        self.sql_input
            .update(cx, |input, cx| input.set_value(sql, window, cx));
        self.sql_error = None;
        self.screen = Screen::Sql;
        self.sql_input.focus_handle(cx).focus(window, cx);
        self.save_session(cx);
        cx.notify();
    }

    pub(super) fn delete_saved_view(
        &mut self,
        view: SavedView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirmation = window.prompt(
            PromptLevel::Warning,
            &t!("views.confirm_delete", title = view.title),
            Some(&t!("views.delete_detail")),
            &[
                PromptButton::cancel(t!("app.cancel").to_string()),
                PromptButton::new(t!("views.delete").to_string()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = matches!(confirmation.await, Ok(1));
            let _ = this.update(cx, |this, cx| {
                if confirmed {
                    let previous = this.views.clone();
                    this.views.remove(&view.id);
                    if let Err(error) = this.views.save() {
                        this.views = previous;
                        tracing::warn!("could not save views: {error}");
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
