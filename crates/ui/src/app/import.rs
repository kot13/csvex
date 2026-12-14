use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use csvx_engine::{CsvSpec, GridQuery, Inspection, ProgressEvent};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use super::{Screen, Workspace, delimiter_label, format_bytes, format_number, table_name};
use crate::session::SessionTab;
use crate::virtual_table::{GridData, VirtualTable, fit_column_widths};

struct Preview {
    title: String,
    spec: CsvSpec,
    file_size: u64,
    grid: Entity<VirtualTable>,
}

#[derive(Default)]
pub(super) struct Imports {
    tabs: BTreeMap<usize, Option<Preview>>,
    next_id: usize,
    pending: Option<usize>,
}

impl Imports {
    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

impl Workspace {
    pub(super) fn new_import_tab(&mut self, cx: &mut Context<Self>) -> usize {
        let id = self.imports.next_id;
        self.imports.next_id += 1;
        self.imports.tabs.insert(id, None);
        self.tab_scroll
            .scroll_to_item(self.tables.len() + self.imports.tabs.len() - 1);
        self.screen = Screen::Import(id);
        self.error = None;
        cx.notify();
        id
    }

    fn close_import_tab(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.imports.pending == Some(id) {
            return;
        }
        self.imports.tabs.remove(&id);
        if matches!(self.screen, Screen::Import(active) if active == id) {
            self.error = None;
            if let Some((&next, _)) = self.imports.tabs.last_key_value() {
                self.screen = Screen::Import(next);
            } else if let Some(index) = self.tables.len().checked_sub(1) {
                self.screen = Screen::Table(index);
            } else {
                self.show_library(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn open_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.imports.busy() || self.picker_open {
            return;
        }
        self.picker_open = true;
        cx.notify();
        let title = t!("app.open").to_string();
        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("CSV / TSV", &["csv", "tsv"])
                .set_title(title)
                .pick_file()
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.picker_open = false;
                if let Some(file) = file {
                    this.inspect_path(file.path().to_path_buf(), window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn inspect_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.imports.busy() {
            return;
        }
        let id = match self.screen {
            Screen::Import(id) if matches!(self.imports.tabs.get(&id), Some(None)) => id,
            _ => self.new_import_tab(cx),
        };
        let engine = self.engine.clone();
        let title = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        self.imports.pending = Some(id);
        self.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = engine.inspect(path).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.imports.pending = None;
                match result {
                    Ok(Inspection {
                        spec,
                        preview,
                        file_size,
                        ..
                    }) => {
                        let tab = SessionTab {
                            title: title.clone(),
                            table: String::new(),
                            widths: fit_column_widths(window, &spec.columns, &preview),
                            columns: spec.columns.clone(),
                            query: GridQuery::default(),
                            filter_column: String::new(),
                            filter_value: String::new(),
                            chart_width: 340.0,
                            analytics: None,
                        };
                        let grid = cx.new(|cx| {
                            VirtualTable::new(
                                this.query.clone(),
                                tab,
                                GridData::Preview(preview),
                                window,
                                cx,
                            )
                        });
                        this.imports.tabs.insert(
                            id,
                            Some(Preview {
                                title,
                                spec,
                                file_size,
                                grid,
                            }),
                        );
                        if matches!(this.screen, Screen::Import(active) if active == id)
                            && std::env::var_os("CSVX_AUTO_IMPORT").is_some()
                        {
                            this.import_preview(id, window, cx);
                        }
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_preview(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.imports.busy() || self.sql_running || self.sql_exporting {
            return;
        }
        let Some(Some(preview)) = self.imports.tabs.get(&id) else {
            return;
        };
        let spec = preview.spec.clone();
        let widths = preview.grid.read(cx).column_widths(cx);
        let table = table_name(Path::new(&spec.path));
        let title = preview.title.clone();
        let engine = self.engine.clone();
        self.imports.pending = Some(id);
        self.error = None;
        self.import_progress = Some(ProgressEvent {
            phase: "import".into(),
            pct: Some(0.0),
            rows: 0,
            total: 0,
        });
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let result = engine.import(spec, table).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.imports.pending = None;
                this.import_progress = None;
                match result {
                    Ok(info) => {
                        this.imports.tabs.remove(&id);
                        let tab = SessionTab {
                            title,
                            table: info.name,
                            columns: info.columns,
                            query: GridQuery::default(),
                            filter_column: String::new(),
                            filter_value: String::new(),
                            widths,
                            chart_width: 340.0,
                            analytics: None,
                        };
                        this.query.invalidate_catalog();
                        let index = this.add_table(tab, info.rows, None, window, cx);
                        if matches!(this.screen, Screen::Import(active) if active == id) {
                            this.screen = Screen::Table(index);
                            this.tab_scroll.scroll_to_item(index);
                        }
                        this.save_session(cx);
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn active_import_shows_progress(&self) -> bool {
        matches!(self.screen, Screen::Import(id) if self.imports.pending == Some(id))
            && self.import_progress.is_some()
    }

    pub(super) fn open_csv_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("workspace-open-csv")
            .primary()
            .icon(IconName::FolderOpen)
            .label(t!("app.open").to_string())
            .tooltip(t!("app.open_hint").to_string())
            .disabled(self.imports.busy() || self.picker_open)
            .on_click(cx.listener(|this, _, window, cx| this.open_file(window, cx)))
    }

    pub(super) fn import_tabs(&self, cx: &mut Context<Self>) -> Vec<Div> {
        self.imports
            .tabs
            .iter()
            .map(|(&id, preview)| {
                let title = preview.as_ref().map_or_else(
                    || t!("app.new_tab").to_string(),
                    |preview| preview.title.clone(),
                );
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .rounded_md()
                    .when(
                        matches!(self.screen, Screen::Import(active) if active == id),
                        |this| this.bg(cx.theme().table_active),
                    )
                    .child(
                        Button::new(("import-tab", id))
                            .small()
                            .ghost()
                            .icon(IconName::FileSpreadsheet)
                            .max_w(px(204.))
                            .label(title.clone())
                            .tooltip(title.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.screen = Screen::Import(id);
                                this.error = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(("close-import-tab", id))
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(t!("app.close_tab", file = title).to_string())
                            .tooltip(t!("app.close").to_string())
                            .disabled(self.imports.pending == Some(id))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_import_tab(id, window, cx);
                            })),
                    )
            })
            .collect()
    }

    pub(super) fn render_import_tab(&self, id: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(Some(preview)) = self.imports.tabs.get(&id) else {
            return div()
                .flex()
                .flex_col()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    Icon::new(IconName::FileSpreadsheet)
                        .large()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(self.open_csv_button(cx))
                .into_any_element();
        };

        let meta = format!(
            "{} · {} · {}: {}",
            format_bytes(preview.file_size),
            t!("table.columns_count", count = preview.spec.columns.len()),
            t!("preview.delimiter"),
            delimiter_label(preview.spec.delimiter),
        );
        let importing = self.imports.pending == Some(id);
        div()
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("preview.title").to_string()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x_3()
                    .gap_y_1()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(preview.title.clone()),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(meta),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded_md()
                    .overflow_hidden()
                    .child(preview.grid.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .when(importing, |this| {
                        let engine = self.engine.clone();
                        this.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.render_import_progress(cx)),
                        )
                        .child(
                            Button::new("preview-stop")
                                .label(t!("app.cancel").to_string())
                                .outline()
                                .on_click(move |_, _, _| engine.cancel()),
                        )
                    })
                    .when(!importing, |this| {
                        this.child(
                            Button::new("preview-cancel")
                                .label(t!("app.cancel").to_string())
                                .outline()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.close_import_tab(id, window, cx);
                                })),
                        )
                        .child(
                            Button::new("preview-import")
                                .label(t!("app.import").to_string())
                                .primary()
                                .disabled(
                                    self.imports.busy() || self.sql_running || self.sql_exporting,
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.import_preview(id, window, cx);
                                })),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_import_progress(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let width = 300.;
        let progress = self.import_progress.as_ref();
        let pct = progress.and_then(|progress| progress.pct);
        let mut label = t!("status.importing").to_string();
        if let Some(pct) = pct {
            label.push_str(&format!(" · {pct:.0}%"));
        }
        if let Some(progress) = progress {
            label.push_str(&format!(
                " · {} {}",
                format_number(progress.rows),
                t!("table.rows"),
            ));
        }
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
                    .w_full()
                    .max_w(px(width))
                    .h(px(6.))
                    .rounded_full()
                    .bg(cx.theme().muted)
                    .child(
                        div()
                            .h_full()
                            .w(relative((pct.unwrap_or(0.) as f32 / 100.).clamp(0., 1.)))
                            .rounded_full()
                            .bg(cx.theme().primary),
                    ),
            )
    }
}
