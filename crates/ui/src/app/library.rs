use crate::session::{LibrarySection as Section, LibraryState};
use crate::views::{SavedView, SavedViewKind};
use csvx_engine::{GridQuery, SavedTable};
use csvx_service::Dashboard;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;
use std::collections::HashMap;

use super::{Screen, Workspace};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

#[derive(Clone, Copy)]
pub(super) enum Destination {
    Dataset,
    NewDashboard,
    NewView,
    Analysis,
}
use crate::{session::SessionTab, virtual_table::fit_column_widths};

pub(super) struct RenameDatasetDialog {
    pub table: String,
    pub title: Entity<InputState>,
    pub error: Option<String>,
}

pub(super) struct Library {
    pub(super) state: LibraryState,
    pub(super) search: Entity<InputState>,
    pub(super) counts: HashMap<String, usize>,
    pending_save: Option<Task<()>>,
    pub(super) tables: Vec<SavedTable>,
    pub(super) loading: bool,
    pub(super) operation: bool,
    pub(super) error: Option<String>,
    pub(super) notice: Option<String>,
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
        self.library.notice = None;
        self.views = crate::views::ViewStore::load();
        self.dashboards = crate::dashboards::DashboardStore::load();
        let query = self.query.clone();
        query.invalidate_catalog();
        cx.spawn_in(window, async move |this, cx| {
            let result = query.library_tables().await;
            let _ =
                this.update_in(cx, |this, _, cx| {
                    this.library.loading = false;
                    match result {
                        Ok((tables, counts)) => {
                            this.library.tables = tables;
                            this.library.counts = counts;
                            if this.library.state.source.as_ref().is_some_and(|id| {
                                !this.library.tables.iter().any(|t| t.name == *id)
                            }) {
                                this.library.state.source = None;
                            }
                        }
                        Err(error) => this.library.error = Some(error.to_string()),
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    fn focus_dataset(
        &mut self,
        index: usize,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.screen = Screen::Table(index);
        let grid = self.tables[index].clone();
        match destination {
            Destination::Dataset => {}
            Destination::NewView => self.save_grid_view(&grid, true, window, cx),
            Destination::NewDashboard => self.select_dataset_dashboard(&grid, None, window, cx),
            Destination::Analysis => grid.update(cx, |grid, cx| grid.show_analysis(window, cx)),
        }
        self.save_session(cx);
        cx.notify();
    }

    pub(super) fn open_saved_table(
        &mut self,
        table: SavedTable,
        destination: Destination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.operation {
            return;
        }
        if let Some(index) = self
            .tables
            .iter()
            .position(|tab| tab.read(cx).database_name() == table.name)
        {
            self.focus_dataset(index, destination, window, cx);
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
                            chart_width: 340.0,
                            analytics: None,
                        };
                        let index = this.add_table(tab, info.rows, None, window, cx);
                        this.focus_dataset(index, destination, window, cx);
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

    pub(super) fn open_rename_dataset(
        &mut self,
        table: SavedTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.library.operation {
            return;
        }
        let title = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("library.rename_hint").to_string())
        });
        title.update(cx, |input, cx| {
            input.set_value(table.title.clone(), window, cx)
        });
        title.focus_handle(cx).focus(window, cx);
        self.rename_dataset = Some(RenameDatasetDialog {
            table: table.name,
            title,
            error: None,
        });
        self.library.error = None;
        cx.notify();
    }

    pub(super) fn cancel_rename_dataset(&mut self, cx: &mut Context<Self>) {
        self.rename_dataset = None;
        cx.notify();
    }

    pub(super) fn confirm_rename_dataset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.rename_dataset.as_ref() else {
            return;
        };
        let title = dialog.title.read(cx).value().trim().to_string();
        let table = dialog.table.clone();
        let mut error = None;
        if title.is_empty() {
            error = Some(t!("library.rename_required").to_string());
        } else if title.chars().count() > 200 {
            error = Some(t!("library.rename_too_long").to_string());
        }
        if let Some(message) = error {
            if let Some(dialog) = self.rename_dataset.as_mut() {
                dialog.error = Some(message);
            }
            cx.notify();
            return;
        }
        if self.library.operation {
            return;
        }
        self.rename_dataset = None;
        self.library.operation = true;
        self.library.error = None;
        cx.notify();
        let query = self.query.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = query.rename_dataset(&table, &title).await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.library.operation = false;
                match result {
                    Ok(()) => {
                        if let Some(entry) = this
                            .library
                            .tables
                            .iter_mut()
                            .find(|entry| entry.name == table)
                        {
                            entry.title = title.clone();
                        }
                        for grid in &this.tables {
                            if grid.read(cx).database_name() == table {
                                grid.update(cx, |grid, cx| {
                                    grid.title = title.clone();
                                    cx.notify();
                                });
                            }
                        }
                        this.save_session(cx);
                    }
                    Err(error) => this.library.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_rename_dataset(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.rename_dataset.as_ref()?;
        let border = cx.theme().border;
        let muted = cx.theme().muted;
        let danger = cx.theme().danger;
        Some(
            div()
                .id("rename-dataset-bar")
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
                        .child(t!("library.rename").to_string()),
                )
                .child(
                    div().w(px(320.)).child(
                        Input::new(&dialog.title)
                            .small()
                            .aria_label(t!("library.rename_name").to_string()),
                    ),
                )
                .child(div().flex_1())
                .child(
                    Button::new("rename-dataset-confirm")
                        .small()
                        .primary()
                        .label(t!("library.rename_save").to_string())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_rename_dataset(window, cx)
                        })),
                )
                .child(
                    Button::new("rename-dataset-cancel")
                        .small()
                        .ghost()
                        .label(t!("app.cancel").to_string())
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_rename_dataset(cx))),
                )
                .when_some(dialog.error.clone(), |this, error| {
                    this.child(div().text_xs().text_color(danger).child(error))
                })
                .into_any_element(),
        )
    }

    fn select_library_section(
        &mut self,
        section: Section,
        source: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.library.state = LibraryState {
            section,
            source,
            search: String::new(),
        };
        self.library
            .search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.library.error = None;
        self.library.notice = None;
        self.save_session(cx);
        cx.notify();
    }

    fn library_action(&self, disabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let section = self.library.state.section;
        let button = Button::new("library-create")
            .small()
            .primary()
            .icon(IconName::Plus)
            .disabled(disabled);
        match section {
            Section::Datasets => button
                .label(t!("library.import").to_string())
                .on_click(cx.listener(|this, _, window, cx| this.open_file(window, cx)))
                .into_any_element(),
            Section::Sql => button
                .label(t!("library.console").to_string())
                .on_click(cx.listener(|this, _, window, cx| this.switch_sql(None, window, cx)))
                .into_any_element(),
            Section::Views | Section::Dashboards => {
                let target = cx.weak_entity();
                let tables = self.library.tables.clone();
                let (label, destination) = if section == Section::Views {
                    (t!("library.new_view"), Destination::NewView)
                } else {
                    (t!("dashboards.new"), Destination::NewDashboard)
                };
                button
                    .label(label.to_string())
                    .disabled(disabled || tables.is_empty())
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                        menu = menu.label(t!("dashboards.dataset").to_string());
                        for table in &tables {
                            let target = target.clone();
                            let table = table.clone();
                            menu = menu.item(
                                PopupMenuItem::new(format!("{} · {}", table.title, table.name))
                                    .on_click(move |_, window, cx| {
                                        let _ = target.update(cx, |this, cx| {
                                            this.open_saved_table(
                                                table.clone(),
                                                destination,
                                                window,
                                                cx,
                                            )
                                        });
                                    }),
                            );
                        }
                        menu
                    })
                    .into_any_element()
            }
        }
    }

    fn source_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let workspace = cx.weak_entity();
        let all = t!("library.all_sources").to_string();
        let mut choices = vec![(None, all.clone())];
        choices.extend(
            self.library
                .tables
                .iter()
                .map(|t| (Some(t.name.clone()), t.title.clone())),
        );
        let label = choices
            .iter()
            .find(|(id, _)| id == &self.library.state.source)
            .map(|(_, name)| name.clone())
            .unwrap_or(all);
        Button::new("library-source")
            .small()
            .outline()
            .max_w(px(220.))
            .label(format!("{label}  ▾"))
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &choices {
                    let target = workspace.clone();
                    let id = id.clone();
                    menu = menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                        let _ = target.update(cx, |this, cx| {
                            this.library.state.source = id.clone();
                            this.save_session(cx);
                            cx.notify();
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }

    pub(super) fn render_library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let disabled = self.library.loading
            || self.library.operation
            || self.imports.busy()
            || self.sql_running
            || self.sql_exporting;
        let section = self.library.state.section;
        let sql_count = self.views.views.iter().filter(|v| v.kind.is_sql()).count();
        let counts = [
            self.library.tables.len(),
            self.views.views.len() - sql_count,
            sql_count,
            self.dashboards.dashboards.len(),
        ];
        let tabs = TabBar::new("library-tabs")
            .underline()
            .small()
            .w_full()
            .px_4()
            .border_b_1()
            .border_color(cx.theme().border)
            .selected_index(section as usize)
            .children(
                SECTIONS
                    .iter()
                    .zip(counts)
                    .map(|(tab, n)| Tab::new().label(format!("{}  {n}", t!(tab.key())))),
            )
            .on_click(cx.listener(|this, i: &usize, window, cx| {
                if this.library.state.section != SECTIONS[*i] {
                    this.select_library_section(SECTIONS[*i], None, window, cx)
                }
            }));
        let search = t!("library.search").to_string();
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .child(
                div().flex_1().min_w(px(168.)).max_w(px(370.)).child(
                    Input::new(&self.library.search)
                        .small()
                        .cleanable(true)
                        .aria_label(search),
                ),
            )
            .when(
                matches!(section, Section::Views | Section::Dashboards),
                |bar| bar.child(self.source_picker(cx)),
            )
            .child(div().flex_1())
            .child(self.library_action(disabled, cx))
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
                        cx.notify()
                    })),
            );
        let query = self.library.state.search.trim().to_lowercase();
        let entries: Vec<_> = match section {
            Section::Datasets => self.library.tables.iter().map(Entry::Table).collect(),
            Section::Views | Section::Sql => self
                .views
                .views
                .iter()
                .filter(|v| v.kind.is_sql() == (section == Section::Sql))
                .map(Entry::View)
                .collect(),
            Section::Dashboards => self
                .dashboards
                .dashboards
                .iter()
                .map(Entry::Board)
                .collect(),
        };
        let sources: HashMap<_, _> = self
            .library
            .tables
            .iter()
            .map(|t| (t.name.as_str(), t))
            .collect();
        let mut links: HashMap<&str, [usize; 2]> = HashMap::new();
        if section == Section::Datasets {
            for id in self.views.views.iter().filter_map(|v| v.kind.dataset()) {
                links.entry(id).or_default()[0] += 1;
            }
            for d in &self.dashboards.dashboards {
                links.entry(&d.dataset).or_default()[1] += 1;
            }
        }
        let mut rows = Vec::new();
        for (index, entry) in entries.into_iter().enumerate() {
            let source = entry.source();
            let table = source.and_then(|id| sources.get(id).copied());
            let source_title = table
                .map(|t| t.title.as_str())
                .or(source)
                .unwrap_or_default();
            if !entry.matches(&query, self.library.state.source.as_deref(), source_title) {
                continue;
            }
            let mut missing = source.is_some() && table.is_none() && !self.library.loading;
            if let Entry::Board(board) = entry {
                missing |= !self.dashboard_views_available(board);
            }
            let (icon, mut meta, warning) = self.entry_metadata(entry, cx);
            if missing {
                meta.insert(0, t!("library.unavailable").to_string())
            }
            if table.is_none() && source.is_some() {
                meta.push(source_title.to_string())
            }
            let title = entry.title().to_string();
            let mut name = div().flex_1().min_w_0().flex().flex_col().child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(title.clone()),
            );
            if !meta.is_empty() {
                name = name.child(
                    div()
                        .text_xs()
                        .text_color(if missing || warning {
                            cx.theme().warning
                        } else {
                            cx.theme().muted_foreground
                        })
                        .truncate()
                        .child(meta.join(" · ")),
                );
            }
            let target = entry.target();
            let open = target.clone();
            let mut line = div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .min_w_0()
                .gap_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    Button::new(("library-open", index))
                        .ghost()
                        .small()
                        .h(px(48.))
                        .flex_1()
                        .min_w_0()
                        .justify_start()
                        .disabled(disabled)
                        .accessibility_label(
                            t!("library.open_named", title = title.clone()).to_string(),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap_3()
                                .min_w_0()
                                .child(
                                    Icon::new(icon)
                                        .small()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .child(name),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_entry(&open, window, cx)
                        })),
                );
            if let Entry::Table(t) = entry {
                let [views, boards] = links.get(t.name.as_str()).copied().unwrap_or_default();
                for (tab, count) in [(Section::Views, views), (Section::Dashboards, boards)] {
                    if count == 0 {
                        continue;
                    }
                    let id = t.name.clone();
                    line = line.child(
                        Button::new((tab.key(), index))
                            .small()
                            .ghost()
                            .label(format!("{} · {count}", t!(tab.key())))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_library_section(tab, Some(id.clone()), window, cx)
                            })),
                    );
                }
            } else if let Some(t) = table {
                let t = t.clone();
                line = line.child(
                    Button::new(("library-source-link", index))
                        .small()
                        .ghost()
                        .disabled(disabled)
                        .max_w(px(240.))
                        .label(t.title.clone())
                        .tooltip(t!("library.open_source").to_string())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_saved_table(t.clone(), Destination::Dataset, window, cx)
                        })),
                );
            }
            rows.push(line.child(self.entry_menu(index, title, target, disabled, cx)));
        }
        let empty = rows.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(tabs)
            .child(toolbar)
            .when_some(self.library.notice.clone(), |root, notice| {
                root.child(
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
                            Button::new("library-notice-close")
                                .xsmall()
                                .ghost()
                                .icon(IconName::X)
                                .accessibility_label(t!("app.close").to_string())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.library.notice = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(self.library.error.clone(), |root, error| {
                root.child(div().px_4().text_color(cx.theme().danger).child(error))
            })
            .child(
                div()
                    .id(("library-list", section as usize))
                    .flex_1()
                    .min_h_0()
                    .px_4()
                    .flex()
                    .flex_col()
                    .overflow_y_scrollbar()
                    .children(rows)
                    .when(empty, |list| {
                        list.child(
                            div()
                                .py_8()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(
                                    if self.library.loading {
                                        t!("library.loading")
                                    } else if !query.is_empty()
                                        || self.library.state.source.is_some()
                                    {
                                        t!("library.no_results")
                                    } else {
                                        t!(section.empty_key())
                                    }
                                    .to_string(),
                                ),
                        )
                    }),
            )
    }

    fn entry_metadata(&self, entry: Entry<'_>, cx: &App) -> (IconName, Vec<String>, bool) {
        let mut warning = false;
        let mut meta = Vec::new();
        let icon = match entry {
            Entry::Table(t) => {
                if let Some(n) = self.library.counts.get(&t.name) {
                    meta.push(t!("table.columns_count", count = *n).to_string())
                }
                if let Some(grid) = self
                    .tables
                    .iter()
                    .find(|g| g.read(cx).database_name() == t.name)
                {
                    meta.push(t!("library.rows", count = grid.read(cx).total_rows()).to_string())
                }
                IconName::FileSpreadsheet
            }
            Entry::View(view) => match &view.kind {
                SavedViewKind::Sql { sql } => {
                    meta.push(
                        sql.split_whitespace()
                            .take(24)
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                    IconName::SquareTerminal
                }
                SavedViewKind::Dataset {
                    query, analytics, ..
                } => {
                    if let Some(a) = analytics {
                        if !a.group_by.is_empty() {
                            meta.push(
                                t!("library.group", columns = a.group_by.join(", ")).to_string(),
                            )
                        }
                        meta.extend(
                            a.aggregates
                                .iter()
                                .map(crate::dashboards::aggregate_expression),
                        );
                    }
                    if !query.search.is_empty() {
                        meta.push(query.search.clone())
                    }
                    meta.extend(query.filters.iter().map(super::dashboards_ui::filter_text));
                    IconName::Bookmark
                }
            },
            Entry::Board(board) => {
                meta.push(t!("dashboards.widget_count", count = board.widgets.len()).to_string());
                let sql = board.widgets.iter().filter(|w| w.sql.is_some()).count();
                if sql > 0 {
                    meta.push(format!("SQL · {sql}"))
                }
                meta.extend(board.filters.iter().map(super::dashboards_ui::filter_text));
                if let Some(tab) = self
                    .dashboard_tabs
                    .iter()
                    .find(|tab| tab.dashboard.id == board.id)
                {
                    if tab.schema_error.is_some()
                        || tab
                            .runs
                            .values()
                            .any(|r| r.data.as_ref().is_some_and(|d| d.error().is_some()))
                    {
                        warning = true;
                        meta.insert(0, t!("library.widget_error").to_string());
                    } else if tab.runs.values().any(|r| {
                        r.data
                            .as_ref()
                            .is_some_and(|d| !d.filters().ignored_filters.is_empty())
                    }) {
                        warning = true;
                        meta.insert(0, t!("library.partial_filters").to_string());
                    }
                }
                IconName::ChartColumn
            }
        };
        (icon, meta, warning)
    }

    fn open_entry(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Table(t) => self.open_saved_table(t.clone(), Destination::Dataset, window, cx),
            Target::View(id) => {
                if let Some(view) = self.views.views.iter().find(|v| v.id == *id).cloned() {
                    self.open_saved_view(view, window, cx)
                }
            }
            Target::Board(id) => self.open_dashboard_by_id(id, window, cx),
        }
    }

    fn entry_menu(
        &self,
        index: usize,
        title: String,
        target: Target,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let workspace = cx.weak_entity();
        let target_id = target.id().to_string();
        Button::new(("library-more", index))
            .small()
            .ghost()
            .label("⋯")
            .disabled(disabled)
            .accessibility_label(t!("library.actions", title = title.clone()).to_string())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, cx| {
                let Some(handle) = workspace.upgrade() else {
                    return menu;
                };
                let app = handle.read(cx);
                let sql =
                    match &target {
                        Target::View(id) => {
                            app.views.views.iter().find(|v| v.id == *id).and_then(|v| {
                                match &v.kind {
                                    SavedViewKind::Sql { sql } => Some(sql),
                                    _ => None,
                                }
                            })
                        }
                        _ => None,
                    };
                let copy_ws = workspace.clone();
                let copy_id = target_id.clone();
                menu = menu
                    .label(target_id.clone())
                    .item(
                        PopupMenuItem::new(t!("library.copy_id").to_string()).on_click(
                            move |_, _, cx| {
                                let copy_id = copy_id.clone();
                                let _ = copy_ws.update(cx, |this, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_id.clone(),
                                    ));
                                    this.library.notice =
                                        Some(t!("library.id_copied", id = copy_id).to_string());
                                    this.library.error = None;
                                    cx.notify();
                                });
                            },
                        ),
                    )
                    .separator();
                if let Target::Table(table) = &target {
                    let ws = workspace.clone();
                    let t = table.clone();
                    let ws_update = workspace.clone();
                    let t_update = table.clone();
                    let ws_rename = workspace.clone();
                    let t_rename = table.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(t!("library.update").to_string()).on_click(
                                move |_, window, cx| {
                                    let _ = ws_update.update(cx, |this, cx| {
                                        this.open_update_file(
                                            t_update.name.clone(),
                                            t_update.title.clone(),
                                            window,
                                            cx,
                                        )
                                    });
                                },
                            ),
                        )
                        .item(
                            PopupMenuItem::new(t!("library.rename").to_string()).on_click(
                                move |_, window, cx| {
                                    let _ = ws_rename.update(cx, |this, cx| {
                                        this.open_rename_dataset(t_rename.clone(), window, cx)
                                    });
                                },
                            ),
                        )
                        .item(
                            PopupMenuItem::new(t!("dashboards.new").to_string()).on_click(
                                move |_, window, cx| {
                                    let _ = ws.update(cx, |this, cx| {
                                        this.open_saved_table(
                                            t.clone(),
                                            Destination::NewDashboard,
                                            window,
                                            cx,
                                        )
                                    });
                                },
                            ),
                        )
                        .separator();
                }
                if let Some(sql) = sql
                    && !app.dashboards.dashboards.is_empty()
                {
                    menu = menu.label(t!("dashboards.pin").to_string());
                    for board in &app.dashboards.dashboards {
                        let (id, name) = (&board.id, &board.title);
                        let ws = workspace.clone();
                        let (sql, title, id) = (sql.clone(), title.clone(), id.clone());
                        menu = menu.item(PopupMenuItem::new(name.clone()).on_click(
                            move |_, window, cx| {
                                let _ = ws.update(cx, |this, cx| {
                                    this.open_dashboard_by_id(&id, window, cx);
                                    this.open_new_sql_widget_dialog(&id, window, cx);
                                    if let Some(dialog) = &this.new_sql_widget {
                                        dialog.title.update(cx, |input, cx| {
                                            input.set_value(title.clone(), window, cx)
                                        });
                                        dialog.sql.update(cx, |input, cx| {
                                            input.set_value(sql.clone(), window, cx)
                                        });
                                    }
                                });
                            },
                        ));
                    }
                    menu = menu.separator();
                }
                let ws = workspace.clone();
                let target = target.clone();
                let label = match &target {
                    Target::Table(_) => t!("library.delete"),
                    Target::Board(_) => t!("dashboards.delete"),
                    Target::View(_) if sql.is_some() => t!("library.delete_sql"),
                    Target::View(_) => t!("views.delete"),
                };
                menu.item(
                    PopupMenuItem::new(label.to_string()).on_click(move |_, window, cx| {
                        let _ = ws.update(cx, |this, cx| match &target {
                            Target::Table(t) => this.delete_saved_table(t.clone(), window, cx),
                            Target::View(id) => {
                                if let Some(v) =
                                    this.views.views.iter().find(|v| v.id == *id).cloned()
                                {
                                    this.delete_saved_view(v, window, cx)
                                }
                            }
                            Target::Board(id) => {
                                if let Some(d) = this.dashboards.get(id).cloned() {
                                    this.delete_dashboard(d, window, cx)
                                }
                            }
                        });
                    }),
                )
            })
            .into_any_element()
    }
}

const SECTIONS: [Section; 4] = [
    Section::Datasets,
    Section::Views,
    Section::Sql,
    Section::Dashboards,
];
impl Section {
    fn key(self) -> &'static str {
        match self {
            Self::Datasets => "library.datasets",
            Self::Views => "library.views",
            Self::Sql => "library.sql",
            Self::Dashboards => "dashboards.title",
        }
    }
    fn empty_key(self) -> &'static str {
        match self {
            Self::Datasets => "library.empty",
            Self::Views => "library.empty_views",
            Self::Sql => "library.empty_sql",
            Self::Dashboards => "library.empty_boards",
        }
    }
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Table(&'a SavedTable),
    View(&'a SavedView),
    Board(&'a Dashboard),
}
#[derive(Clone)]
enum Target {
    Table(SavedTable),
    View(String),
    Board(String),
}
impl Target {
    fn id(&self) -> &str {
        match self {
            Self::Table(table) => &table.name,
            Self::View(id) | Self::Board(id) => id,
        }
    }
}
impl<'a> Entry<'a> {
    fn title(self) -> &'a str {
        match self {
            Self::Table(t) => &t.title,
            Self::View(v) => &v.title,
            Self::Board(d) => &d.title,
        }
    }
    fn source(self) -> Option<&'a str> {
        match self {
            Self::Table(_) => None,
            Self::View(v) => v.kind.dataset(),
            Self::Board(d) => Some(&d.dataset),
        }
    }
    fn target(self) -> Target {
        match self {
            Self::Table(t) => Target::Table(t.clone()),
            Self::View(v) => Target::View(v.id.clone()),
            Self::Board(d) => Target::Board(d.id.clone()),
        }
    }
    fn matches(self, query: &str, source: Option<&str>, source_title: &str) -> bool {
        if let (Some(filter), Some(id)) = (source, self.source())
            && id != filter
        {
            return false;
        }
        let technical = match self {
            Self::Table(t) => &t.name,
            _ => self.source().unwrap_or_default(),
        };
        query.is_empty()
            || [self.title(), source_title, technical]
                .iter()
                .any(|text| text.to_lowercase().contains(query))
    }
}

impl Library {
    pub(super) fn new(
        state: LibraryState,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("library.search").to_string()));
        search.update(cx, |input, cx| {
            input.set_value(state.search.clone(), window, cx)
        });
        cx.subscribe(&search, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.library.state.search = input.read(cx).value().to_string();
                this.library.pending_save = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    let _ = this.update(cx, |this, cx| this.save_session(cx));
                }));
                cx.notify();
            }
        })
        .detach();
        Self {
            state,
            search,
            counts: HashMap::new(),
            pending_save: None,
            tables: vec![],
            loading: false,
            operation: false,
            error: None,
            notice: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Dashboard, Entry, LibraryState, Section};

    #[test]
    fn entry_targets_expose_the_ids_used_for_copying() {
        let table = csvx_engine::SavedTable {
            name: "ds_sales".into(),
            title: "Sales".into(),
            description: String::new(),
        };
        let view = crate::views::SavedView {
            id: "view_1".into(),
            title: "Top regions".into(),
            kind: crate::views::SavedViewKind::Sql {
                sql: "SELECT 1".into(),
            },
        };
        let board = Dashboard {
            id: "dash_1".into(),
            title: "Sales board".into(),
            dataset: "ds_sales".into(),
            columns: 2,
            filters: vec![],
            widgets: vec![],
        };
        assert_eq!(Entry::Table(&table).target().id(), "ds_sales");
        assert_eq!(Entry::View(&view).target().id(), "view_1");
        assert_eq!(Entry::Board(&board).target().id(), "dash_1");
    }

    #[test]
    fn search_matches_source_and_respects_dataset_selection() {
        let board = Dashboard {
            id: "dash_1".into(),
            title: "Активные игроки".into(),
            dataset: "ds_games".into(),
            columns: 2,
            filters: vec![],
            widgets: vec![],
        };
        let row = Entry::Board(&board);
        assert!(row.matches("игроки", Some("ds_games"), "События.csv"));
        assert!(row.matches("событ", None, "События.csv"));
        assert!(row.matches("ds_games", None, "События.csv"));
        assert!(!row.matches("игроки", Some("ds_other"), "События.csv"));
        assert!(!row.matches("sales", None, "События.csv"));
    }

    #[test]
    fn library_preferences_survive_reload_and_legacy_sessions_still_load() {
        let mut session: crate::session::Session =
            serde_json::from_str(r#"{"version":1,"tabs":[]}"#).unwrap();
        assert_eq!(session.library.section, Section::Datasets);
        session.library = LibraryState {
            section: Section::Dashboards,
            search: "Игроки".into(),
            source: Some("ds_games".into()),
        };
        let saved = serde_json::to_string(&session).unwrap();
        let restored: crate::session::Session = serde_json::from_str(&saved).unwrap();
        assert_eq!(restored.library.section, Section::Dashboards);
        assert_eq!(restored.library.search, "Игроки");
        assert_eq!(restored.library.source.as_deref(), Some("ds_games"));
    }
}
