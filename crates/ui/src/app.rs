mod assistant_ui;
mod dashboard_chart;
mod dashboards_ui;
mod import;
mod library;
mod views_ui;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use csvx_assistant::{LocalAssistant, RunState};
use csvx_engine::{EngineHandle, GridQuery, ProgressEvent, ResultTable};
use csvx_service::{
    ActiveDatasetContext, DashboardCommit, DashboardDetails, DashboardExecution, DashboardPage,
    LocalToolHost, McpController, McpStatus, QueryService, SavedViewDetails, SavedViewPage,
    ServiceError, TabHost, TabInfo,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;

use crate::dashboards::DashboardStore;
use crate::desktop;
use crate::session::{Session, SessionTab};
use crate::settings::{Density, LocaleSetting, Settings, ThemeSetting};
use crate::sql_console::{SqlConsole, SqlConsoleEvent};
use crate::views::{SavedViewKind, ViewStore};
use crate::virtual_table::{
    GridData, TableChanged, VirtualTable, columns_in_display_order, fit_column_widths,
};

enum Screen {
    Library,
    Import(usize),
    Table(usize),
    Sql,
    Dashboard(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum McpClient {
    Codex,
    Claude,
    Dsh,
}

impl McpClient {
    fn connection_command(self, executable: &Path, data_dir: &Path) -> String {
        match self {
            Self::Codex => csvx_ipc::codex_add_command(executable, data_dir),
            Self::Claude => csvx_ipc::claude_add_command(executable, data_dir),
            Self::Dsh => csvx_ipc::dsh_patch(executable, data_dir),
        }
    }

    fn connection_clipboard(self, command: &str, locale: &str) -> String {
        let prompt = match self {
            Self::Codex => t!("settings.mcp.prompt.codex", locale = locale),
            Self::Claude => t!("settings.mcp.prompt.claude", locale = locale),
            Self::Dsh => return command.to_owned(),
        };
        format!("{prompt}\n\n```sh\n{command}\n```")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum McpCopy {
    Connection,
    Check,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    General,
    Mcp,
    AskAi,
}

enum UiCommand {
    OpenResult {
        result_id: String,
        table: Arc<ResultTable>,
        title: String,
        reply: async_channel::Sender<Result<TabInfo, ServiceError>>,
    },
    ActiveDataset {
        reply: async_channel::Sender<Result<Option<ActiveDatasetContext>, ServiceError>>,
    },
    ListSavedViews {
        offset: usize,
        limit: usize,
        reply: async_channel::Sender<Result<SavedViewPage, ServiceError>>,
    },
    GetSavedView {
        view_id: String,
        reply: async_channel::Sender<Result<SavedViewDetails, ServiceError>>,
    },
    ListDashboards {
        offset: usize,
        limit: usize,
        reply: async_channel::Sender<Result<DashboardPage, ServiceError>>,
    },
    GetDashboard {
        dashboard_id: String,
        reply: async_channel::Sender<Result<DashboardDetails, ServiceError>>,
    },
    DashboardExecution {
        dashboard_id: String,
        reply: async_channel::Sender<Result<DashboardExecution, ServiceError>>,
    },
    CheckDashboard {
        title: String,
        except: Option<String>,
        write: bool,
        reply: async_channel::Sender<Result<(), ServiceError>>,
    },
    CommitDashboard {
        edit: Box<DashboardCommit>,
        reply: async_channel::Sender<Result<DashboardDetails, ServiceError>>,
    },
    ActiveDashboard {
        reply: async_channel::Sender<Result<Option<DashboardDetails>, ServiceError>>,
    },
    OpenDashboard {
        dashboard_id: String,
        reply: async_channel::Sender<Result<DashboardDetails, ServiceError>>,
    },
    DeleteDashboard {
        dashboard_id: String,
        reply: async_channel::Sender<Result<(), ServiceError>>,
    },
}

struct WorkspaceTabHost {
    tx: async_channel::Sender<UiCommand>,
}

impl WorkspaceTabHost {
    fn request<T>(
        &self,
        command: impl FnOnce(async_channel::Sender<Result<T, ServiceError>>) -> UiCommand,
    ) -> Result<T, ServiceError>
    where
        T: Send + 'static,
    {
        let (reply, receiver) = async_channel::bounded(1);
        self.tx
            .send_blocking(command(reply))
            .map_err(|_| ServiceError::TabUnavailable)?;
        let started = Instant::now();
        loop {
            match receiver.try_recv() {
                Ok(result) => return result,
                Err(async_channel::TryRecvError::Empty) => {
                    if started.elapsed() > Duration::from_secs(5) {
                        return Err(ServiceError::TabUnavailable);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(async_channel::TryRecvError::Closed) => {
                    return Err(ServiceError::TabUnavailable);
                }
            }
        }
    }
}

impl TabHost for WorkspaceTabHost {
    fn open_result(
        &self,
        result_id: &str,
        table: Arc<ResultTable>,
        title: String,
    ) -> Result<TabInfo, ServiceError> {
        self.request(|reply| UiCommand::OpenResult {
            result_id: result_id.to_string(),
            table,
            title,
            reply,
        })
    }

    fn active_dataset(&self) -> Result<Option<ActiveDatasetContext>, ServiceError> {
        self.request(|reply| UiCommand::ActiveDataset { reply })
    }

    fn list_saved_views(&self, offset: usize, limit: usize) -> Result<SavedViewPage, ServiceError> {
        self.request(|reply| UiCommand::ListSavedViews {
            offset,
            limit,
            reply,
        })
    }

    fn get_saved_view(&self, view_id: &str) -> Result<SavedViewDetails, ServiceError> {
        self.request(|reply| UiCommand::GetSavedView {
            view_id: view_id.to_owned(),
            reply,
        })
    }

    fn list_dashboards(&self, offset: usize, limit: usize) -> Result<DashboardPage, ServiceError> {
        self.request(|reply| UiCommand::ListDashboards {
            offset,
            limit,
            reply,
        })
    }

    fn get_dashboard(&self, dashboard_id: &str) -> Result<DashboardDetails, ServiceError> {
        self.request(|reply| UiCommand::GetDashboard {
            dashboard_id: dashboard_id.to_owned(),
            reply,
        })
    }

    fn dashboard_execution(&self, dashboard_id: &str) -> Result<DashboardExecution, ServiceError> {
        self.request(|reply| UiCommand::DashboardExecution {
            dashboard_id: dashboard_id.to_owned(),
            reply,
        })
    }

    fn check_dashboard(
        &self,
        title: &str,
        except: Option<&str>,
        write: bool,
    ) -> Result<(), ServiceError> {
        self.request(|reply| UiCommand::CheckDashboard {
            title: title.into(),
            except: except.map(String::from),
            write,
            reply,
        })
    }
    fn commit_dashboard(&self, edit: DashboardCommit) -> Result<DashboardDetails, ServiceError> {
        self.request(|reply| UiCommand::CommitDashboard {
            edit: Box::new(edit),
            reply,
        })
    }
    fn active_dashboard(&self) -> Result<Option<DashboardDetails>, ServiceError> {
        self.request(|reply| UiCommand::ActiveDashboard { reply })
    }
    fn open_dashboard(&self, dashboard_id: &str) -> Result<DashboardDetails, ServiceError> {
        self.request(|reply| UiCommand::OpenDashboard {
            dashboard_id: dashboard_id.into(),
            reply,
        })
    }
    fn delete_dashboard(&self, dashboard_id: &str) -> Result<(), ServiceError> {
        self.request(|reply| UiCommand::DeleteDashboard {
            dashboard_id: dashboard_id.to_owned(),
            reply,
        })
    }
}

pub struct Workspace {
    engine: EngineHandle,
    query: Arc<QueryService>,
    temporary_workspace: bool,
    settings: Settings,
    local_memory_bytes: u64,
    screen: Screen,
    tables: Vec<Entity<VirtualTable>>,
    tab_scroll: ScrollHandle,
    subscriptions: Vec<Subscription>,
    _assistant_shutdown: Option<Subscription>,
    imports: import::Imports,
    pending_external_paths: VecDeque<PathBuf>,
    error: Option<String>,
    settings_open: bool,
    picker_open: bool,
    library: library::Library,
    import_progress: Option<ProgressEvent>,
    sql_console: Entity<SqlConsole>,
    assistant: LocalAssistant,
    assistant_messages: Vec<assistant_ui::ChatItem>,
    assistant_trace: assistant_ui::ChatTrace,
    assistant_chat_id: String,
    assistant_input: Entity<TextareaState>,
    assistant_running: bool,
    assistant_panel_open: bool,
    assistant_mention_index: usize,
    assistant_mention_suppressed: bool,
    assistant_mention_scroll: ScrollHandle,
    assistant_state: RunState,
    assistant_scroll: ScrollHandle,
    assistant_exporting: bool,
    assistant_notice: Option<String>,
    local_download: Option<assistant_ui::LocalDownload>,
    local_ai_notice: Option<String>,
    mcp: McpController,
    mcp_status: McpStatus,
    mcp_client: McpClient,
    mcp_copied: Option<McpCopy>,
    mcp_copied_generation: u64,
    settings_section: SettingsSection,
    views: ViewStore,
    dashboards: DashboardStore,
    dashboard_tabs: Vec<dashboards_ui::DashboardTab>,
    pin_target: Option<EntityId>,
    rename_dashboard: Option<dashboards_ui::RenameDashboardDialog>,
    rename_dataset: Option<library::RenameDatasetDialog>,
    new_sql_widget: Option<dashboards_ui::NewSqlWidgetDialog>,
    edit_widget: Option<dashboards_ui::EditWidgetDialog>,
    chart_settings: Option<dashboards_ui::ChartSettingsDialog>,
    dashboard_notice: Option<String>,
    save_view: Option<views_ui::SaveViewDialog>,
    view_notice: Option<String>,
}

impl Workspace {
    pub fn new(
        settings: Settings,
        startup_files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
        let query = Arc::new(QueryService::new(engine.clone()));

        let (tab_tx, tab_rx) = async_channel::unbounded::<UiCommand>();
        cx.spawn(async move |this, cx| {
            while let Ok(command) = tab_rx.recv().await {
                let _ = this.update_in(cx, |this, window, cx| match command {
                    UiCommand::OpenResult {
                        result_id,
                        table,
                        title,
                        reply,
                    } => {
                        let result =
                            this.open_result_tab_from_ipc(result_id, table, title, window, cx);
                        let _ = reply.send_blocking(result);
                    }
                    UiCommand::ActiveDataset { reply } => {
                        let _ = reply.send_blocking(Ok(this.active_dataset_context(cx)));
                    }
                    UiCommand::ListSavedViews {
                        offset,
                        limit,
                        reply,
                    } => {
                        let _ = reply.send_blocking(Ok(this.views.list(offset, limit)));
                    }
                    UiCommand::GetSavedView { view_id, reply } => {
                        let view = this
                            .views
                            .details(&view_id)
                            .ok_or(ServiceError::ViewNotFound(view_id));
                        let _ = reply.send_blocking(view);
                    }
                    UiCommand::ListDashboards {
                        offset,
                        limit,
                        reply,
                    } => {
                        let mut page = this.dashboards.list(offset, limit);
                        for d in &mut page.dashboards {
                            if let Some(board) = this.dashboards.get(&d.dashboard_id) {
                                d.available = this.dashboard_views_available(board);
                            }
                        }
                        let _ = reply.send_blocking(Ok(page));
                    }
                    UiCommand::GetDashboard {
                        dashboard_id,
                        reply,
                    } => {
                        let dashboard = this
                            .dashboards
                            .details(&dashboard_id)
                            .ok_or(ServiceError::DashboardNotFound(dashboard_id));
                        let _ = reply.send_blocking(dashboard);
                    }
                    UiCommand::DashboardExecution {
                        dashboard_id,
                        reply,
                    } => {
                        let execution = (|| {
                            let dashboard = this
                                .dashboards
                                .details(&dashboard_id)
                                .ok_or(ServiceError::DashboardNotFound(dashboard_id.clone()))?;
                            let mut views = HashMap::new();
                            for widget in &dashboard.widgets {
                                if widget.analytics.is_none()
                                    && let Some(view) = this.views.details(&widget.view_id)
                                {
                                    views.insert(widget.view_id.clone(), view);
                                }
                            }
                            Ok(DashboardExecution { dashboard, views })
                        })();
                        let _ = reply.send_blocking(execution);
                    }
                    UiCommand::CheckDashboard {
                        title,
                        except,
                        write,
                        reply,
                    } => {
                        let _ = reply.send_blocking(this.check_dashboard_title(
                            &title,
                            except.as_deref(),
                            write,
                        ));
                    }
                    UiCommand::CommitDashboard { edit, reply } => {
                        if !reply.is_closed() {
                            let _ =
                                reply.send_blocking(this.save_dashboard_edit(*edit, window, cx));
                            cx.notify();
                        }
                    }
                    UiCommand::ActiveDashboard { reply } => {
                        let active = this
                            .active_dashboard(cx)
                            .filter(|_| !this.settings_open)
                            .and_then(|tab| this.dashboards.details(&tab.dashboard.id));
                        let _ = reply.send_blocking(Ok(active));
                    }
                    UiCommand::OpenDashboard {
                        dashboard_id,
                        reply,
                    } => {
                        let result = this
                            .dashboards
                            .details(&dashboard_id)
                            .ok_or_else(|| ServiceError::DashboardNotFound(dashboard_id.clone()));
                        if result.is_ok() {
                            this.settings_open = false;
                            this.open_dashboard_by_id(&dashboard_id, window, cx);
                        }
                        let _ = reply.send_blocking(result);
                    }
                    UiCommand::DeleteDashboard {
                        dashboard_id,
                        reply,
                    } => {
                        let result = if this.settings.mcp_allow_write_dashboards {
                            this.remove_saved_dashboard(&dashboard_id, window, cx)
                        } else {
                            Err(ServiceError::DashboardWriteNotAllowed)
                        };
                        cx.notify();
                        let _ = reply.send_blocking(result);
                    }
                });
            }
        })
        .detach();
        let tab_host: Arc<dyn TabHost> = Arc::new(WorkspaceTabHost { tx: tab_tx });
        let mcp = McpController::new(query.clone(), tab_host.clone());
        let assistant_tool_host: Arc<dyn csvx_assistant::ToolHost> =
            Arc::new(LocalToolHost::new(query.clone(), tab_host));
        let (assistant_tx, assistant_rx) = async_channel::unbounded();
        let restored_chat = if temporary_workspace {
            None
        } else {
            assistant_ui::load_assistant_chat()
        };
        let assistant = LocalAssistant::new(assistant_tool_host, assistant_tx);
        if let Some(chat) = &restored_chat
            && let Err(error) = assistant.restore_history(chat.turns.clone())
        {
            tracing::warn!("failed to restore Ask AI chat history: {error}");
        }
        cx.spawn(async move |this, cx| {
            while let Ok(event) = assistant_rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.apply_assistant_event(event, cx);
                });
            }
            let _ = this.update(cx, |this, cx| {
                if this.assistant_running {
                    this.assistant_running = false;
                    this.assistant_state = RunState::Idle;
                    this.assistant_messages.push(assistant_ui::ChatItem::Error(
                        t!("assistant.worker_stopped").to_string(),
                    ));
                    this.assistant_scroll.scroll_to_bottom();
                    cx.notify();
                }
            });
        })
        .detach();
        query.set_allow_write(settings.mcp_allow_write_sql);
        if settings.mcp_enabled {
            mcp.start();
        }
        let mcp_status = mcp.status();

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

        let sql_console = cx.new(|cx| SqlConsole::new(query.clone(), None, true, window, cx));

        let assistant_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .placeholder(t!("assistant.input_placeholder").to_string())
                .submit_on_enter(true)
        });
        cx.subscribe_in(
            &assistant_input,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::Change => {
                    this.assistant_mention_index = 0;
                    this.assistant_mention_suppressed = false;
                    this.assistant_mention_scroll.scroll_to_item(0);
                    cx.notify()
                }
                InputEvent::PressEnter { shift: false, .. } => {
                    this.send_assistant_message(window, cx)
                }
                InputEvent::Focus | InputEvent::Blur => cx.notify(),
                _ => {}
            },
        )
        .detach();

        let session = (!temporary_workspace).then(Session::load).flatten();
        let library = library::Library::new(
            session
                .as_ref()
                .map(|s| s.library.clone())
                .unwrap_or_default(),
            window,
            cx,
        );
        let mut workspace = Self {
            engine,
            query,
            temporary_workspace,
            settings,
            local_memory_bytes: csvx_assistant::total_memory_bytes(),
            screen: Screen::Library,
            tables: Vec::new(),
            tab_scroll: ScrollHandle::new(),
            subscriptions: Vec::new(),
            _assistant_shutdown: None,
            imports: import::Imports::default(),
            pending_external_paths: VecDeque::new(),
            error: None,
            settings_open: false,
            picker_open: false,
            library,
            import_progress: None,
            sql_console,
            assistant,
            assistant_messages: restored_chat
                .as_ref()
                .map(|chat| chat.messages.clone())
                .unwrap_or_default(),
            assistant_trace: restored_chat
                .as_ref()
                .map(|chat| chat.trace.clone())
                .unwrap_or_default(),
            assistant_chat_id: restored_chat
                .as_ref()
                .map(|chat| chat.chat_id.clone())
                .unwrap_or_else(|| assistant_ui::new_chat_id(None)),
            assistant_input,
            assistant_running: false,
            assistant_panel_open: false,
            assistant_mention_index: 0,
            assistant_mention_suppressed: false,
            assistant_mention_scroll: ScrollHandle::new(),
            assistant_state: RunState::Idle,
            assistant_scroll: ScrollHandle::new(),
            assistant_exporting: false,
            assistant_notice: None,
            local_download: None,
            local_ai_notice: None,
            mcp,
            mcp_status,
            mcp_client: McpClient::Codex,
            mcp_copied: None,
            mcp_copied_generation: 0,
            settings_section: SettingsSection::General,
            views: ViewStore::load(),
            dashboards: DashboardStore::load(),
            dashboard_tabs: Vec::new(),
            pin_target: None,
            rename_dashboard: None,
            rename_dataset: None,
            new_sql_widget: None,
            edit_widget: None,
            chart_settings: None,
            dashboard_notice: None,
            save_view: None,
            view_notice: None,
        };

        let mention_keys_workspace = cx.weak_entity();
        let mention_keys = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(workspace) = mention_keys_workspace.upgrade() else {
                return;
            };
            let handled = workspace.update(cx, |this, cx| {
                this.handle_assistant_mention_key(&event.keystroke, window, cx)
            });
            if handled {
                cx.stop_propagation();
            }
        });
        workspace.subscriptions.push(mention_keys);
        workspace._assistant_shutdown = Some(cx.on_app_quit(|this, _cx| {
            this.assistant.shutdown();
            async {}
        }));
        let sql_console = workspace.sql_console.clone();
        let sql_console_events = cx.subscribe_in(
            &sql_console,
            window,
            |this, _, event: &SqlConsoleEvent, window, cx| match event {
                SqlConsoleEvent::SaveQuery { sql } => {
                    this.open_save_view(
                        SavedViewKind::Sql { sql: sql.clone() },
                        t!("views.sql_title").to_string(),
                        window,
                        cx,
                    );
                }
                SqlConsoleEvent::OpenResultTab { table, title } => {
                    let result_id = table.info.name.clone();
                    if let Err(error) = this.open_result_tab_from_ipc(
                        result_id,
                        table.clone(),
                        title.clone(),
                        window,
                        cx,
                    ) {
                        tracing::warn!("could not open SQL result tab: {error}");
                    }
                }
            },
        );
        workspace.subscriptions.push(sql_console_events);

        workspace.show_library(window, cx);
        if !startup_files.is_empty() {
            workspace.open_external_paths(startup_files, window, cx);
        } else if let Ok(path) = std::env::var("CSVX_OPEN_FILE") {
            workspace.inspect_path(PathBuf::from(path), window, cx);
        } else if let Some(session) = session
            && !session.tabs.is_empty()
        {
            workspace.restore_session(session, window, cx);
        }
        if std::env::var_os("CSVX_OPEN_ASSISTANT").is_some() {
            workspace.open_assistant(window, cx);
        }
        if let Some(section) = std::env::var_os("CSVX_OPEN_SETTINGS") {
            workspace.settings_open = true;
            workspace.settings_section = match section.to_string_lossy().as_ref() {
                "mcp" => SettingsSection::Mcp,
                "ai" | "ask_ai" | "ask-ai" | "local_ai" | "local-ai" => SettingsSection::AskAi,
                _ => SettingsSection::General,
            };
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
                if tab.all_columns.is_empty() {
                    // Older sessions only stored the displayed columns. Fetch
                    // the schema so the column selector can also re-enable
                    // columns hidden by a saved view.
                    tab.all_columns = engine
                        .saved_table_info(tab.table.clone())
                        .await
                        .map(|info| columns_in_display_order(&info.columns, &tab.columns))
                        .unwrap_or_default();
                }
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
            library: self.library.state.clone(),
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
        let dataset_id = tab.table.clone();
        let table = cx.new(|cx| {
            VirtualTable::new(
                self.query.clone(),
                tab,
                GridData::Table { rows, snapshot },
                window,
                cx,
            )
        });
        self.subscriptions
            .push(self.observe_grid(&table, window, cx));
        self.tables.push(table);
        if !dataset_id.is_empty() {
            self.query.mark_open(&dataset_id);
        }
        cx.notify();
        self.tables.len() - 1
    }

    fn active_dataset_context(&self, cx: &App) -> Option<ActiveDatasetContext> {
        match self.screen {
            Screen::Table(index) => self
                .tables
                .get(index)
                .map(|table| table.read(cx).active_dataset_context()),
            _ => None,
        }
    }

    fn open_result_tab_from_ipc(
        &mut self,
        result_id: String,
        table: Arc<ResultTable>,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<TabInfo, ServiceError> {
        if let Some(index) = self
            .tables
            .iter()
            .position(|tab| tab.read(cx).database_name() == result_id)
        {
            let tab_title = self.tables[index].read(cx).title.clone();
            self.screen = Screen::Table(index);
            self.save_session(cx);
            cx.notify();
            return Ok(TabInfo {
                result_id,
                opened: true,
                tab_title,
            });
        }

        let mut title = title;
        if self.tables.iter().any(|tab| tab.read(cx).title == title) {
            title = (2..)
                .map(|index| format!("{title} · {index}"))
                .find(|candidate| {
                    self.tables
                        .iter()
                        .all(|tab| tab.read(cx).title != *candidate)
                })
                .expect("available result tab title");
        }
        let columns = table.info.columns.clone();
        let rows = table.info.rows;
        let widths = fit_column_widths(window, &columns, &[]);
        let tab = SessionTab {
            title: title.clone(),
            table: result_id.clone(),
            all_columns: columns.clone(),
            columns,
            query: GridQuery::default(),
            filter_column: String::new(),
            filter_value: String::new(),
            widths,
            chart_width: 340.0,
            analytics: None,
        };
        let index = self.add_table(tab, rows, Some(table), window, cx);
        self.screen = Screen::Table(index);
        self.save_session(cx);
        cx.notify();
        Ok(TabInfo {
            result_id,
            opened: true,
            tab_title: title,
        })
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
            TableChanged::SaveView => {
                if grid.read(cx).result_table.is_some() {
                    return;
                }
                this.save_grid_view(grid, false, window, cx);
            }
            TableChanged::UpdateFile => {
                let grid = grid.read(cx);
                if grid.result_table.is_some() {
                    return;
                }
                let table = grid.database_name().to_string();
                let title = grid.title.clone();
                this.open_update_file(table, title, window, cx);
            }
            TableChanged::Section => {
                this.pin_target = None;
                if grid.read(cx).showing_dashboard() {
                    this.ensure_dataset_dashboard(grid, window, cx);
                }
                cx.notify();
            }
            TableChanged::PinAnalysis => this.pin_analysis(grid, window, cx),
            TableChanged::OpenAnalysis => {
                if let Some((table, title)) = grid.read(cx).analysis_result() {
                    let result_id = table.info.name.clone();
                    if let Err(error) =
                        this.open_result_tab_from_ipc(result_id, table, title, window, cx)
                    {
                        tracing::warn!("could not open analysis result: {error}");
                    }
                }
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
            TableChanged::SaveSql { sql, title } => {
                this.open_save_view(
                    SavedViewKind::Sql { sql: sql.clone() },
                    title.clone(),
                    window,
                    cx,
                );
            }
            TableChanged::OpenResultTab { table, title } => {
                let result_id = table.info.name.clone();
                if let Err(error) = this.open_result_tab_from_ipc(
                    result_id,
                    table.clone(),
                    title.clone(),
                    window,
                    cx,
                ) {
                    tracing::warn!("could not open SQL result tab: {error}");
                }
            }
        })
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
            desktop::Command::OpenFiles(paths) => {
                self.open_external_paths(paths, window, cx);
            }
            desktop::Command::Preferences => {
                self.settings_open = true;
                self.settings_section = SettingsSection::General;
            }
            desktop::Command::ShowTables => self.show_library(window, cx),
            desktop::Command::ToggleFullscreen => window.toggle_fullscreen(),
            desktop::Command::ShowWindow | desktop::Command::Quit => {}
        }
        cx.notify();
    }

    fn switch_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sql_console
            .update(cx, |console, cx| console.activate(window, cx));
        self.screen = Screen::Sql;
        self.save_session(cx);
        cx.notify();
    }

    fn sql_busy(&self, cx: &App) -> bool {
        self.sql_console.read(cx).busy()
            || self.tables.iter().any(|table| table.read(cx).sql_busy(cx))
    }

    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.apply(cx);
        self.settings.save();
        self.query
            .set_allow_write(self.settings.mcp_allow_write_sql);
        self.assistant_input.update(cx, |input, cx| {
            input.set_placeholder(t!("assistant.input_placeholder").to_string(), window, cx)
        });
        desktop::update_menus(cx);
        cx.notify();
    }

    fn set_mcp_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.mcp_enabled = enabled;
        self.settings.save();
        if enabled {
            self.mcp.start();
        } else {
            self.mcp.stop();
        }
        self.mcp_status = self.mcp.status();
        self.mcp_copied = None;
        cx.notify();
    }

    fn set_mcp_allow_write(&mut self, allow: bool, cx: &mut Context<Self>) {
        self.settings.mcp_allow_write_sql = allow;
        self.settings.save();
        self.query.set_allow_write(allow);
        self.mcp_copied = None;
        cx.notify();
    }

    fn set_mcp_allow_write_dashboards(&mut self, allow: bool, cx: &mut Context<Self>) {
        self.settings.mcp_allow_write_dashboards = allow;
        self.settings.save();
        self.mcp_copied = None;
        cx.notify();
    }

    fn set_mcp_client(&mut self, client: McpClient, cx: &mut Context<Self>) {
        self.mcp_client = client;
        self.mcp_copied = None;
        cx.notify();
    }

    fn mcp_status_text(&self) -> String {
        match &self.mcp_status {
            McpStatus::Disabled => t!("settings.mcp.status.disabled").to_string(),
            McpStatus::Running { .. } => t!("settings.mcp.status.running").to_string(),
            McpStatus::AnotherInstance => t!("settings.mcp.status.another_instance").to_string(),
            McpStatus::Error(message) => {
                t!("settings.mcp.status.error", message = message).to_string()
            }
        }
    }

    fn mcp_copy_button(
        &self,
        id: &'static str,
        action: McpCopy,
        label: String,
        content: String,
        cx: &mut Context<Self>,
    ) -> Button {
        let label = if self.mcp_copied == Some(action) {
            t!("settings.mcp.copied").to_string()
        } else {
            label
        };
        Button::new(id)
            .small()
            .outline()
            .label(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                this.mcp_copied = Some(action);
                this.mcp_copied_generation = this.mcp_copied_generation.wrapping_add(1);
                let generation = this.mcp_copied_generation;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.mcp_copied_generation == generation {
                            this.mcp_copied = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }))
    }

    fn render_mcp_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let executable = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("csv-explorer"));
        let command = self
            .mcp_client
            .connection_command(&executable, &Settings::data_dir());
        let clipboard = self
            .mcp_client
            .connection_clipboard(&command, &rust_i18n::locale());
        let codex_launcher_ready = matches!(
            self.mcp_status,
            McpStatus::Running {
                codex_launcher_error: None,
                ..
            }
        );
        let hint = match self.mcp_client {
            McpClient::Codex => match &self.mcp_status {
                McpStatus::Running {
                    codex_launcher_error: Some(message),
                    ..
                } => t!("settings.mcp.hint.codex_launcher_error", message = message),
                McpStatus::Running { .. } => t!("settings.mcp.hint.codex"),
                _ => t!("settings.mcp.hint.codex_start"),
            },
            McpClient::Claude => t!("settings.mcp.hint.claude"),
            McpClient::Dsh => t!("settings.mcp.hint.dsh"),
        };
        let (command_label, copy_label) = if self.mcp_client == McpClient::Dsh {
            (t!("settings.mcp.yaml"), t!("settings.mcp.copy_yaml"))
        } else {
            (t!("settings.mcp.command"), t!("settings.mcp.copy_prompt"))
        };
        let status = self.mcp_status_text();
        let client_button = |id: &'static str,
                             label: String,
                             client: McpClient,
                             selected: bool,
                             cx: &mut Context<Self>| {
            let button = Button::new(id).small().label(label);
            let button = if selected {
                button.primary()
            } else {
                button.outline()
            };
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.set_mcp_client(client, cx);
            }))
        };

        let enable_switch = Switch::new("settings-mcp-enabled")
            .checked(self.settings.mcp_enabled)
            .accessibility_label(t!("settings.mcp.enable").to_string())
            .on_click(cx.listener(|this, checked, _, cx| {
                this.set_mcp_enabled(*checked, cx);
            }));
        let allow_write_switch = Switch::new("settings-mcp-allow-write")
            .checked(self.settings.mcp_allow_write_sql)
            .disabled(!self.settings.mcp_enabled)
            .accessibility_label(t!("settings.mcp.allow_write").to_string())
            .on_click(cx.listener(|this, checked, _, cx| {
                this.set_mcp_allow_write(*checked, cx);
            }));
        let allow_write_dashboards_switch = Switch::new("settings-mcp-allow-write-dashboards")
            .checked(self.settings.mcp_allow_write_dashboards)
            .disabled(!self.settings.mcp_enabled)
            .accessibility_label(t!("settings.mcp.allow_write_dashboards").to_string())
            .on_click(cx.listener(|this, checked, _, cx| {
                this.set_mcp_allow_write_dashboards(*checked, cx);
            }));

        let clients = div()
            .flex()
            .flex_row()
            .gap_2()
            .child(client_button(
                "settings-mcp-codex",
                t!("settings.mcp.clients.codex").to_string(),
                McpClient::Codex,
                self.mcp_client == McpClient::Codex,
                cx,
            ))
            .child(client_button(
                "settings-mcp-claude",
                t!("settings.mcp.clients.claude").to_string(),
                McpClient::Claude,
                self.mcp_client == McpClient::Claude,
                cx,
            ))
            .child(client_button(
                "settings-mcp-dsh",
                t!("settings.mcp.clients.dsh").to_string(),
                McpClient::Dsh,
                self.mcp_client == McpClient::Dsh,
                cx,
            ));

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.mcp.description").to_string()),
            )
            .child(self.settings_row(
                t!("settings.mcp.enable").to_string(),
                status,
                enable_switch,
                cx,
            ))
            .child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().warning.opacity(0.4))
                    .bg(cx.theme().warning.opacity(0.12))
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child(t!("settings.mcp.warning").to_string()),
            )
            .child(self.settings_row(
                t!("settings.mcp.allow_write").to_string(),
                t!("settings.mcp.allow_write_hint").to_string(),
                allow_write_switch,
                cx,
            ))
            .child(self.settings_row(
                t!("settings.mcp.allow_write_dashboards").to_string(),
                t!("settings.mcp.allow_write_dashboards_hint").to_string(),
                allow_write_dashboards_switch,
                cx,
            ))
            .child(self.settings_row(
                t!("settings.mcp.client").to_string(),
                t!("settings.mcp.client_hint").to_string(),
                clients,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(command_label.to_string()),
                    )
                    .child(
                        div()
                            .id("settings-mcp-command")
                            .w_full()
                            .max_h(px(200.))
                            .overflow_y_scrollbar()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().muted.opacity(0.3))
                            .p_3()
                            .text_xs()
                            .font_family("Menlo")
                            .child(command),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        self.mcp_copy_button(
                            "settings-mcp-copy",
                            McpCopy::Connection,
                            copy_label.to_string(),
                            clipboard,
                            cx,
                        )
                        .disabled(self.mcp_client == McpClient::Codex && !codex_launcher_ready),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(hint.to_string()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(self.mcp_copy_button(
                        "settings-mcp-copy-check",
                        McpCopy::Check,
                        t!("settings.mcp.copy_check").to_string(),
                        t!("settings.mcp.prompt.check").to_string(),
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("settings.mcp.hint.check").to_string()),
                    ),
            )
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tables.len() {
            return;
        }
        let active = match &self.screen {
            Screen::Table(active) => Some(*active),
            _ => None,
        };
        let dataset_id = self.tables[index].read(cx).database_name().to_string();
        self.tables.remove(index);
        self.release_dataset_dashboards(&dataset_id, cx);
        drop(self.subscriptions.remove(index));
        if !dataset_id.is_empty() {
            self.query.mark_closed(&dataset_id);
        }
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
        for (index, tab) in self
            .dashboard_tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.standalone)
        {
            let active = matches!(self.screen, Screen::Dashboard(current) if current == index);
            let title = tab.dashboard.title.clone();
            tabs = tabs.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .rounded_md()
                    .when(active, |this| this.bg(cx.theme().table_active))
                    .child(
                        Button::new(format!("dashboard-tab-{index}"))
                            .small()
                            .ghost()
                            .icon(IconName::ChartColumn)
                            .max_w(px(204.))
                            .label(title.clone())
                            .tooltip(title)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dashboard_tabs[index].focus.focus(window, cx);
                                this.screen = Screen::Dashboard(index);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(format!("dashboard-tab-close-{index}"))
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(
                                t!("app.close_tab", file = tab.dashboard.title).to_string(),
                            )
                            .tooltip(t!("app.close").to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_dashboard_tab(index, cx)
                            })),
                    ),
            );
        }

        let sql_active = matches!(self.screen, Screen::Sql);
        let assistant_active = self.assistant_panel_open;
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
                    .when(assistant_active, |this| this.bg(cx.theme().table_active))
                    .child(
                        Button::new("tab-assistant")
                            .small()
                            .ghost()
                            .icon(IconName::Sparkles)
                            .label(t!("assistant.title").to_string())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_assistant(window, cx);
                            })),
                    ),
            )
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
                            .on_click(
                                cx.listener(|this, _, window, cx| this.switch_sql(window, cx)),
                            ),
                    ),
            )
            .when(fullscreen, |this| {
                this.child(
                    Button::new("exit-fullscreen")
                        .small()
                        .ghost()
                        .icon(IconName::Minimize2)
                        .accessibility_label(t!("app.exit_fullscreen").to_string())
                        .tooltip(
                            t!(
                                "app.exit_fullscreen_hint",
                                shortcut = desktop::fullscreen_shortcut()
                            )
                            .to_string(),
                        )
                        .on_click(|_, window, _| window.toggle_fullscreen()),
                )
            })
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.settings_section {
            SettingsSection::General => t!("settings.general").to_string(),
            SettingsSection::Mcp => t!("settings.mcp.title").to_string(),
            SettingsSection::AskAi => t!("settings.ai.title").to_string(),
        };
        let body: AnyElement = match self.settings_section {
            SettingsSection::General => self.render_general_settings(cx).into_any_element(),
            SettingsSection::Mcp => self.render_mcp_settings(cx).into_any_element(),
            SettingsSection::AskAi => self.render_ask_ai_settings(cx).into_any_element(),
        };
        let selected_bg = cx.theme().table_active;
        let hover_bg = cx.theme().muted.opacity(0.35);

        let nav_item = |id: &'static str,
                        label: String,
                        icon: IconName,
                        section: SettingsSection,
                        cx: &mut Context<Self>| {
            let selected = self.settings_section == section;
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .cursor_pointer()
                .when(selected, |this| this.bg(selected_bg))
                .hover(move |this| this.bg(hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings_section = section;
                    cx.notify();
                }))
                .child(
                    Icon::new(icon)
                        .small()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(div().text_sm().child(label))
        };

        div()
            .id("settings-screen")
            .flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.settings_open = false;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .w(px(240.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_4()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().muted.opacity(0.2))
                    .child(
                        div()
                            .px_3()
                            .py_2()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!("settings.title").to_string()),
                    )
                    .child(nav_item(
                        "settings-nav-general",
                        t!("settings.general").to_string(),
                        IconName::Settings,
                        SettingsSection::General,
                        cx,
                    ))
                    .child(nav_item(
                        "settings-nav-mcp",
                        t!("settings.mcp.title").to_string(),
                        IconName::Plug,
                        SettingsSection::Mcp,
                        cx,
                    ))
                    .child(nav_item(
                        "settings-nav-ai",
                        t!("settings.ai.title").to_string(),
                        IconName::Sparkles,
                        SettingsSection::AskAi,
                        cx,
                    ))
                    .child(div().flex_1())
                    .child(
                        div()
                            .px_3()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("CSV Explorer {}", env!("CARGO_PKG_VERSION"))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_8()
                            .py_5()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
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
                    .child(
                        div().flex_1().min_h_0().overflow_y_scrollbar().child(
                            div()
                                .w_full()
                                .max_w(px(860.))
                                .p_8()
                                .flex()
                                .flex_col()
                                .gap_6()
                                .child(body),
                        ),
                    ),
            )
    }

    fn settings_row<C: IntoElement>(
        &self,
        title: String,
        subtitle: String,
        control: C,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_6()
            .py_4()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(subtitle),
                    ),
            )
            .child(control)
    }

    fn settings_choice_group(
        &self,
        cx: &mut Context<Self>,
        choices: Vec<(&'static str, String, bool, SettingsChoice)>,
    ) -> Div {
        let buttons = choices
            .into_iter()
            .map(|(id, label, selected, choice)| {
                self.settings_choice_button(id, label, selected, choice, cx)
            })
            .collect::<Vec<_>>();
        div().flex().gap_2().children(buttons)
    }

    fn settings_choice_button(
        &self,
        id: &'static str,
        label: String,
        selected: bool,
        choice: SettingsChoice,
        cx: &mut Context<Self>,
    ) -> Button {
        let mut button = Button::new(id).small().label(label);
        button = if selected {
            button.primary()
        } else {
            button.outline()
        };
        button.on_click(cx.listener(move |this, _, window, cx| {
            match choice {
                SettingsChoice::Locale(value) => this.settings.locale = value,
                SettingsChoice::Theme(value) => this.settings.theme = value,
                SettingsChoice::Density(value) => this.settings.density = value,
                SettingsChoice::LocalContext(value) => this.settings.local_context_tokens = value,
                SettingsChoice::LocalMaxOutput(value) => {
                    this.settings.local_max_output_tokens = value
                }
            }
            this.apply_settings(window, cx);
            this.library.search.update(cx, |input, cx| {
                input.set_placeholder(t!("library.search").to_string(), window, cx)
            });
        }))
    }

    fn render_general_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("settings.appearance").to_string()),
            )
            .child(self.settings_row(
                t!("settings.language").to_string(),
                t!("settings.language_hint").to_string(),
                self.settings_choice_group(
                    cx,
                    vec![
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
                ),
                cx,
            ))
            .child(self.settings_row(
                t!("settings.theme").to_string(),
                t!("settings.theme_hint").to_string(),
                self.settings_choice_group(
                    cx,
                    vec![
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
                ),
                cx,
            ))
            .child(self.settings_row(
                t!("settings.density").to_string(),
                t!("settings.density_hint").to_string(),
                self.settings_choice_group(
                    cx,
                    vec![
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
                ),
                cx,
            ))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.hint").to_string()),
            )
    }
}

#[derive(Clone, Copy)]
enum SettingsChoice {
    Locale(LocaleSetting),
    Theme(ThemeSetting),
    Density(Density),
    LocalContext(u32),
    LocalMaxOutput(u32),
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.query.set_importing(self.imports.busy());
        if self.settings_open {
            return self.render_settings(cx).into_any_element();
        }
        let content = match &self.screen {
            Screen::Library => self.render_library(cx).into_any_element(),
            Screen::Import(id) => self.render_import_tab(*id, cx),
            Screen::Table(index) => match self.tables.get(*index) {
                Some(table) => {
                    if std::env::var_os("CSVX_DEBUG_GRID").is_some() {
                        eprintln!("workspace render Table({index})");
                    }
                    if let Some(board) = self.embedded_dashboard(table, cx) {
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .when(!self.dashboard_tabs[board].presenting, |root| {
                                root.child(div().flex_shrink_0().child(table.clone()))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .child(self.render_dashboard(board, window, cx)),
                            )
                            .into_any_element()
                    } else {
                        table.clone().into_any_element()
                    }
                }
                None => self.render_library(cx).into_any_element(),
            },
            Screen::Sql => self.sql_console.clone().into_any_element(),
            Screen::Dashboard(index) => self.render_dashboard(*index, window, cx),
        };
        let assistant_panel = self
            .assistant_panel_open
            .then(|| self.render_assistant_panel(window, cx).into_any_element());
        let presenting = self.active_dashboard(cx).is_some_and(|tab| tab.presenting);
        let tabs: Option<AnyElement> = if presenting {
            None
        } else {
            Some(
                self.render_tabs(window.is_fullscreen(), cx)
                    .into_any_element(),
            )
        };
        let rename_dashboard = if presenting {
            None
        } else {
            self.render_rename_dashboard(cx)
        };
        let rename_dataset = if presenting {
            None
        } else {
            self.render_rename_dataset(cx)
        };
        let new_sql_widget = if presenting {
            None
        } else {
            self.render_new_sql_widget(cx)
        };
        let edit_widget = if presenting {
            None
        } else {
            self.render_edit_widget(cx)
        };
        let chart_settings = if presenting {
            None
        } else {
            self.render_chart_settings(cx)
        };
        let dashboard_notice = if presenting {
            None
        } else {
            self.render_dashboard_notice(cx)
        };

        div()
            .id("csv-explorer")
            .relative()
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
                if event.keystroke.key == "f" {
                    if let Some(tab) = this.active_dashboard(cx) {
                        let id = tab.dashboard.id.clone();
                        this.focus_dashboard_filter(&id, window, cx);
                        cx.stop_propagation();
                    } else if let Screen::Table(index) = this.screen
                        && let Some(table) = this.tables.get(index)
                    {
                        table.update(cx, |table, cx| table.focus_filter(window, cx));
                        cx.stop_propagation();
                    }
                }
            }))
            .when_some(tabs, |this, tabs| this.child(tabs))
            .when_some(new_sql_widget, |this, bar| this.child(bar))
            .when_some(self.render_pin_target(cx), |this, bar| this.child(bar))
            .when_some(rename_dashboard, |this, bar| this.child(bar))
            .when_some(rename_dataset, |this, bar| this.child(bar))
            .when_some(edit_widget, |this, bar| this.child(bar))
            .when_some(chart_settings, |this, bar| this.child(bar))
            .when_some(dashboard_notice, |this, notice| this.child(notice))
            .when_some(self.render_save_view(cx), |this, bar| this.child(bar))
            .when_some(self.render_view_notice(cx), |this, notice| {
                this.child(notice)
            })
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
            .when_some(assistant_panel, |this, panel| this.child(panel))
            .into_any_element()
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rust_i18n::t;

    use super::McpClient;

    #[test]
    fn unsupported_external_file_string_exists_in_both_locales() {
        let en = t!(
            "preview.unsupported_file",
            locale = "en",
            file = "notes.txt"
        );
        let ru = t!(
            "preview.unsupported_file",
            locale = "ru",
            file = "notes.txt"
        );
        assert!(en.contains("CSV and TSV"));
        assert!(en.contains("notes.txt"));
        assert!(ru.contains("CSV и TSV"));
        assert!(ru.contains("notes.txt"));
    }

    #[test]
    fn local_ai_strings_exist_in_both_locales() {
        let keys = [
            "assistant.title",
            "assistant.input_placeholder",
            "assistant.tool.confirm",
            "assistant.tool.allow",
            "assistant.tool.reject",
            "assistant.telemetry",
            "assistant.worker_stopped",
            "assistant.start_error",
            "assistant.export_saved",
            "assistant.export_failed",
            "assistant.error.context_too_long",
            "assistant.error.output_limit_too_large",
            "assistant.error.incomplete_tool_call",
            "assistant.error.empty_response",
            "assistant.error.too_many_tool_steps",
            "assistant.error.engine",
            "assistant.error.model_load",
            "settings.ai.title",
            "settings.ai.download",
            "settings.ai.use",
            "settings.ai.delete",
            "settings.ai.confirm_delete",
            "settings.ai.delete_detail",
            "settings.ai.deleted",
            "settings.ai.delete_failed",
            "settings.ai.downloading",
            "settings.ai.downloaded",
            "settings.ai.download_failed",
            "settings.ai.context",
            "settings.ai.max_output",
        ];
        for locale in ["en", "ru"] {
            for key in keys {
                let text = match key {
                    "assistant.title" => t!("assistant.title", locale = locale).to_string(),
                    "assistant.input_placeholder" => {
                        t!("assistant.input_placeholder", locale = locale).to_string()
                    }
                    "assistant.tool.confirm" => {
                        t!("assistant.tool.confirm", locale = locale).to_string()
                    }
                    "assistant.tool.allow" => {
                        t!("assistant.tool.allow", locale = locale).to_string()
                    }
                    "assistant.tool.reject" => {
                        t!("assistant.tool.reject", locale = locale).to_string()
                    }
                    "assistant.telemetry" => t!(
                        "assistant.telemetry",
                        locale = locale,
                        time = "1.2",
                        tokens = "1 000"
                    )
                    .to_string(),
                    "assistant.worker_stopped" => {
                        t!("assistant.worker_stopped", locale = locale).to_string()
                    }
                    "assistant.start_error" => {
                        t!("assistant.start_error", locale = locale, message = "error").to_string()
                    }
                    "assistant.export_saved" => t!(
                        "assistant.export_saved",
                        locale = locale,
                        file = "ask-ai-chat.json"
                    )
                    .to_string(),
                    "assistant.export_failed" => t!(
                        "assistant.export_failed",
                        locale = locale,
                        message = "error"
                    )
                    .to_string(),
                    "assistant.error.context_too_long" => {
                        t!("assistant.error.context_too_long", locale = locale).to_string()
                    }
                    "assistant.error.output_limit_too_large" => {
                        t!("assistant.error.output_limit_too_large", locale = locale).to_string()
                    }
                    "assistant.error.incomplete_tool_call" => {
                        t!("assistant.error.incomplete_tool_call", locale = locale).to_string()
                    }
                    "assistant.error.empty_response" => {
                        t!("assistant.error.empty_response", locale = locale).to_string()
                    }
                    "assistant.error.too_many_tool_steps" => {
                        t!("assistant.error.too_many_tool_steps", locale = locale).to_string()
                    }
                    "assistant.error.engine" => {
                        t!("assistant.error.engine", locale = locale, message = "error").to_string()
                    }
                    "assistant.error.model_load" => t!(
                        "assistant.error.model_load",
                        locale = locale,
                        message = "error"
                    )
                    .to_string(),
                    "settings.ai.title" => t!("settings.ai.title", locale = locale).to_string(),
                    "settings.ai.download" => {
                        t!("settings.ai.download", locale = locale).to_string()
                    }
                    "settings.ai.use" => t!("settings.ai.use", locale = locale).to_string(),
                    "settings.ai.delete" => t!("settings.ai.delete", locale = locale).to_string(),
                    "settings.ai.confirm_delete" => t!(
                        "settings.ai.confirm_delete",
                        locale = locale,
                        model = "Qwen"
                    )
                    .to_string(),
                    "settings.ai.delete_detail" => {
                        t!("settings.ai.delete_detail", locale = locale).to_string()
                    }
                    "settings.ai.deleted" => {
                        t!("settings.ai.deleted", locale = locale, model = "Qwen").to_string()
                    }
                    "settings.ai.delete_failed" => t!(
                        "settings.ai.delete_failed",
                        locale = locale,
                        message = "error"
                    )
                    .to_string(),
                    "settings.ai.downloading" => t!(
                        "settings.ai.downloading",
                        locale = locale,
                        done = "1 MB",
                        total = "2 MB"
                    )
                    .to_string(),
                    "settings.ai.downloaded" => {
                        t!("settings.ai.downloaded", locale = locale, model = "Qwen").to_string()
                    }
                    "settings.ai.download_failed" => t!(
                        "settings.ai.download_failed",
                        locale = locale,
                        message = "error"
                    )
                    .to_string(),
                    "settings.ai.context" => t!("settings.ai.context", locale = locale).to_string(),
                    "settings.ai.max_output" => {
                        t!("settings.ai.max_output", locale = locale).to_string()
                    }
                    _ => unreachable!(),
                };
                assert!(!text.is_empty(), "{locale} {key}");
            }
        }
        assert_eq!(t!("assistant.title", locale = "en").to_string(), "Ask AI");
        assert_eq!(
            t!("assistant.title", locale = "ru").to_string(),
            "Спроси AI"
        );
        assert_eq!(
            t!(
                "assistant.telemetry",
                locale = "en",
                time = "1.2",
                tokens = "1 000"
            )
            .to_string(),
            "1.2 s · 1 000 tokens"
        );
        assert_eq!(
            t!(
                "assistant.telemetry",
                locale = "ru",
                time = "1.2",
                tokens = "1 000"
            )
            .to_string(),
            "1.2 с · 1 000 токенов"
        );
        assert_eq!(t!("settings.ai.title", locale = "en").to_string(), "Ask AI");
        assert_eq!(
            t!("settings.ai.title", locale = "ru").to_string(),
            "Спроси AI"
        );
        assert_ne!(
            t!("assistant.tool.confirm", locale = "en").to_string(),
            t!("assistant.tool.confirm", locale = "ru").to_string()
        );
    }

    #[test]
    fn renamed_ask_ai_strings_exist_in_both_locales() {
        macro_rules! assert_localized {
            ($($key:literal),+ $(,)?) => {
                $(
                    let en = t!($key, locale = "en").to_string();
                    let ru = t!($key, locale = "ru").to_string();
                    assert!(!en.is_empty(), "en {}", $key);
                    assert!(!ru.is_empty(), "ru {}", $key);
                )+
            };
        }
        assert_localized!(
            "assistant.open_settings",
            "assistant.ask_ai",
            "assistant.not_installed",
            "assistant.no_model_selected",
            "assistant.export",
            "assistant.worker_stopped",
            "settings.ai.open_assistant",
            "settings.ai.description",
            "settings.ai.selected_custom_missing",
            "settings.ai.remove",
            "settings.ai.recommended",
            "settings.ai.model_details",
            "settings.ai.below_minimum",
            "settings.ai.insufficient_memory",
            "settings.ai.device_memory",
            "settings.ai.choose_model_file",
            "settings.ai.choose_model_hint",
            "settings.ai.custom_model",
            "settings.ai.custom_badge",
            "settings.ai.imported_details",
            "settings.ai.imported_missing",
            "settings.ai.imported_selected",
            "settings.ai.import_removed",
            "settings.ai.import_invalid",
            "settings.ai.import_too_large",
            "settings.ai.about.qwen_4b",
            "settings.ai.about.qwen_9b",
            "settings.ai.about.qwen_27b",
            "settings.ai.about.qwen_35b",
            "settings.mcp.allow_write",
            "settings.mcp.allow_write_hint",
            "settings.mcp.allow_write_dashboards",
            "settings.mcp.allow_write_dashboards_hint",
        );
        assert_eq!(
            t!("assistant.ask_ai", locale = "ru").to_string(),
            "Спроси AI"
        );
    }

    #[test]
    fn mcp_connection_clipboard_localizes_prompts_and_preserves_commands() {
        let exe = Path::new("/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer");
        let data_dir = Path::new("/tmp/csvx data");
        for (locale, opening) in [
            ("en", "Connect CSV Explorer"),
            ("ru", "Подключи CSV Explorer"),
        ] {
            for (client, cli) in [(McpClient::Codex, "codex"), (McpClient::Claude, "claude")] {
                let command = client.connection_command(exe, data_dir);
                let text = client.connection_clipboard(&command, locale);
                assert!(text.starts_with(opening));
                assert!(text.contains(&format!("{cli} mcp get csv-explorer")));
                assert!(command.starts_with(&format!("{cli} mcp add ")));
                match client {
                    McpClient::Codex => {
                        #[cfg(unix)]
                        assert!(command.ends_with("'/tmp/csvx data/mcp/csv-explorer-mcp'"));
                        #[cfg(windows)]
                        {
                            assert!(command.contains("--env 'CSVX_DATA_DIR=/tmp/csvx data'"));
                            assert!(command.ends_with(
                                "-- '/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer' mcp"
                            ));
                        }
                        assert!(text.contains(match locale {
                            "en" => "update its registration",
                            _ => "обнови регистрацию",
                        }));
                    }
                    McpClient::Claude => {
                        #[cfg(unix)]
                        assert!(command.contains("CSVX_DATA_DIR='/tmp/csvx data'"));
                        #[cfg(windows)]
                        assert!(command.contains("--env 'CSVX_DATA_DIR=/tmp/csvx data'"));
                    }
                    McpClient::Dsh => unreachable!(),
                }
                assert!(text.ends_with(&format!("\n\n```sh\n{command}\n```")));
            }

            let yaml = McpClient::Dsh.connection_command(exe, data_dir);
            assert!(yaml.contains("\n- insert:"));
            assert_eq!(McpClient::Dsh.connection_clipboard(&yaml, locale), yaml);
        }
    }

    #[test]
    fn codex_launcher_status_is_localized() {
        assert_eq!(
            t!("settings.mcp.hint.codex_start", locale = "en"),
            "Turn on MCP in this instance to get the Codex connection command."
        );
        assert_eq!(
            t!("settings.mcp.hint.codex_start", locale = "ru"),
            "Включите MCP в этом экземпляре, чтобы получить команду подключения Codex."
        );
        assert!(
            t!(
                "settings.mcp.hint.codex_launcher_error",
                locale = "en",
                message = "test error"
            )
            .contains("Could not prepare the Codex launcher: test error")
        );
        assert!(
            t!(
                "settings.mcp.hint.codex_launcher_error",
                locale = "ru",
                message = "test error"
            )
            .contains("Не удалось подготовить запуск для Codex: test error")
        );
    }

    #[test]
    fn mcp_test_prompt_targets_the_active_dataset_in_both_locales() {
        let en = t!("settings.mcp.prompt.check", locale = "en");
        let ru = t!("settings.mcp.prompt.check", locale = "ru");
        assert!(en.starts_with("Call get_active_dataset"));
        assert!(ru.starts_with("Вызови get_active_dataset"));
        assert!(en.contains("applied filters"));
        assert!(ru.contains("применённые фильтры"));
    }

    #[test]
    fn dataset_sql_strings_exist_in_both_locales() {
        assert_eq!(t!("table.section_sql", locale = "en"), "SQL");
        assert_eq!(t!("table.section_sql", locale = "ru"), "SQL");
        for key in [
            "sql.run_selection",
            "sql.run_selection_hint",
            "sql.selection_empty",
        ] {
            let en = t!(key, locale = "en");
            let ru = t!(key, locale = "ru");
            assert_ne!(en, key, "missing en translation for {key}");
            assert_ne!(ru, key, "missing ru translation for {key}");
            assert_ne!(en, ru, "untranslated key {key}");
        }
    }

    #[test]
    fn analytics_and_view_strings_exist_in_both_locales() {
        for key in [
            "table.section_table",
            "table.details",
            "table.cell",
            "table.copy_hint",
            "table.filter_starts_with",
            "table.filter_ends_with",
            "table.choose_columns_count",
            "table.choose_columns_hint",
            "table.show_all_columns",
            "table.clear_all_columns",
            "table.columns_pruned",
            "analysis.title",
            "analysis.run",
            "analysis.hint",
            "analysis.result_info",
            "analysis.filtered_source",
            "analysis.stale_filters",
            "analysis.open_result",
            "profile.scope",
            "profile.totals",
            "profile.filtered_totals",
            "profile.missing_percentage",
            "profile.refresh",
            "profile.loading",
            "profile.loading_column",
            "profile.unique_short",
            "profile.distinct",
            "profile.histogram",
            "profile.dataset_description",
            "profile.dataset_note_hint",
            "profile.column_description",
            "profile.column_note_hint",
            "profile.save_note",
            "profile.saving_note",
            "profile.note_saved",
            "dashboards.filters_ignored",
            "library.title",
            "library.datasets",
            "library.views",
            "library.sql",
            "library.refresh",
            "library.search",
            "library.all_sources",
            "library.open_source",
            "library.import",
            "library.new_view",
            "library.console",
            "library.actions",
            "library.copy_id",
            "library.id_copied",
            "library.rows",
            "library.group",
            "library.unavailable",
            "library.widget_error",
            "library.partial_filters",
            "library.empty_views",
            "library.empty_sql",
            "library.empty_boards",
            "library.no_results",
            "library.delete_sql",
            "library.confirm_delete_sql",
            "library.delete_sql_detail",
            "library.update",
            "library.rename",
            "library.rename_name",
            "library.rename_hint",
            "library.rename_save",
            "library.rename_required",
            "library.rename_too_long",
            "views.title",
            "views.save",
            "views.columns_hint",
            "table.update_file",
            "table.update_file_hint",
            "preview.update_title",
            "preview.update_picker",
            "preview.update_target",
            "preview.update_ok",
            "preview.update_mismatch",
            "preview.missing_columns",
            "preview.type_changed",
            "preview.added_columns",
            "preview.replace",
            "preview.update_failed",
            "dashboards.title",
            "dashboards.new",
            "dashboards.add_widget",
            "dashboards.copy_widget_id",
            "dashboards.widget_id_copied",
            "dashboards.grid",
            "dashboards.filter_column",
            "dashboards.error.query_failed",
            "dashboards.op.contains",
            "dashboards.updated_at",
            "dashboards.from_sql",
            "dashboards.new_sql_widget",
            "dashboards.edit_sql_widget",
            "dashboards.edit_sql",
            "dashboards.edit_sql_hint",
            "dashboards.sql_unavailable",
            "dashboards.widget_name",
            "dashboards.sql_check",
            "dashboards.sql_check_hint",
            "dashboards.sql_check_required",
            "dashboards.sql_option_required",
            "dashboards.sql_widget_no_columns",
            "dashboards.sql_metric",
            "dashboards.sql_chart",
            "dashboards.chart_settings",
            "dashboards.chart_horizontal",
            "dashboards.chart_vertical",
            "dashboards.chart_stacked_percent",
            "dashboards.chart_line",
            "dashboards.chart_pie",
            "dashboards.chart_limit",
            "dashboards.chart_limit_invalid",
            "dashboards.chart_extra_series",
            "dashboards.chart_extra_segments",
            "dashboards.chart_series_unavailable",
            "dashboards.chart_series_none",
            "dashboards.chart_truncated",
            "dashboards.error.pie_negative",
            "dashboards.error.stacked_negative",
            "assistant.mention.hint",
            "assistant.mention.no_results",
            "assistant.mention.widget",
            "settings.mcp.allow_write_dashboards",
        ] {
            let en = t!(key, locale = "en");
            let ru = t!(key, locale = "ru");
            assert_ne!(en, key, "missing en translation for {key}");
            assert_ne!(ru, key, "missing ru translation for {key}");
            assert_ne!(en, ru, "untranslated key {key}");
        }
    }

    #[test]
    fn mcp_disabled_status_is_localized() {
        assert_eq!(t!("settings.mcp.status.disabled", locale = "en"), "Off");
        assert_eq!(
            t!("settings.mcp.status.disabled", locale = "ru"),
            "Выключен"
        );
    }
}
