//! Ask AI side panel and its download/settings controls.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use csvx_assistant::{
    AssistantConfig, AssistantErrorKind, AssistantEvent, ChatMessage, DownloadError,
    ModelCallDiagnostics, ModelFileError, ModelStore, RunState, Turn, TurnTelemetry, all_tools,
    custom_model_memory_bytes, download_model, inspect_custom_model_file, model, recommended_model,
    system_prompt,
};
use csvx_engine::SavedTable;
use csvx_service::Dashboard;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Textarea;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::shimmer::ShimmerText;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{SettingsChoice, SettingsSection, Workspace, format_bytes};
use crate::settings::Settings;
use crate::views::{SavedView, SavedViewKind};

#[derive(Debug, Clone)]
pub(super) enum ToolState {
    Pending,
    Running,
    Done { ok: bool },
    Cancelled,
}

#[derive(Debug, Clone)]
pub(super) enum ChatItem {
    User(String),
    Assistant {
        content: String,
        streaming: bool,
    },
    Tool {
        call_id: String,
        name: String,
        arguments: Value,
        requires_confirmation: bool,
        state: ToolState,
        result: Option<Value>,
        expanded: bool,
    },
    Error(String),
    Telemetry(TurnTelemetry),
}

impl ChatItem {
    /// Toggles a tool card and reports whether the item was a tool card.
    fn toggle_expanded(&mut self) -> bool {
        if let ChatItem::Tool { expanded, .. } = self {
            *expanded = !*expanded;
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct ChatTrace {
    /// When the first user question of this chat was sent.
    pub session_started_at_ms: Option<u64>,
    /// System prompt captured from the process that actually answered. The
    /// export must not rebuild it later from the current binary.
    pub system_prompt: Option<String>,
    pub turns: Vec<TurnTrace>,
}

#[derive(Debug, Clone)]
pub(super) struct TurnTrace {
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub cancelled: bool,
    pub user: String,
    pub model_id: String,
    pub model_name: String,
    pub context_tokens: u32,
    pub max_output_tokens: u32,
    pub model_calls: Vec<ModelCallTrace>,
    pub error: Option<ErrorTrace>,
    pub telemetry: Option<TurnTelemetry>,
}

#[derive(Debug, Clone)]
pub(super) struct ModelCallTrace {
    pub finished_at_ms: u64,
    pub diagnostics: ModelCallDiagnostics,
}

#[derive(Debug, Clone)]
pub(super) struct ErrorTrace {
    pub kind: String,
    pub detail: Option<String>,
}

pub(super) struct LocalDownload {
    pub id: String,
    pub downloaded: u64,
    pub total: u64,
    pub cancel: Arc<AtomicBool>,
}

/// The model currently chosen in Settings, with the path and whether its file
/// is usable. A custom file takes precedence over the built-in selection.
#[derive(Debug, Clone)]
struct SelectedLocalModel {
    id: String,
    name: String,
    path: PathBuf,
    available: bool,
}

enum DownloadEvent {
    Progress {
        downloaded: u64,
        total: u64,
    },
    Finished {
        id: String,
        result: Result<(), DownloadError>,
    },
}

/// Number of element IDs shown at once in the `@` autocomplete list.
const ASSISTANT_MENTION_LIMIT: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MentionKind {
    Dataset,
    Widget,
    View,
    Sql,
    Dashboard,
}

impl MentionKind {
    fn label(self) -> String {
        match self {
            Self::Dataset => t!("library.datasets").to_string(),
            Self::Widget => t!("assistant.mention.widget").to_string(),
            Self::View => t!("library.views").to_string(),
            Self::Sql => t!("library.sql").to_string(),
            Self::Dashboard => t!("dashboards.title").to_string(),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Dataset => IconName::FileSpreadsheet,
            Self::Widget | Self::Dashboard => IconName::ChartColumn,
            Self::View => IconName::Bookmark,
            Self::Sql => IconName::SquareTerminal,
        }
    }
}

#[derive(Debug, Clone)]
struct MentionCandidate {
    id: String,
    title: String,
    kind: MentionKind,
    context: String,
}

impl MentionCandidate {
    fn subtitle(&self) -> String {
        let mut subtitle = format!("{} · {}", self.kind.label(), self.id);
        if !self.context.is_empty() {
            subtitle.push_str(" · ");
            subtitle.push_str(&self.context);
        }
        subtitle
    }
}

/// Finds an unfinished `@query` at the cursor. The `@` must start a word and
/// the query ends at whitespace or the next `@`.
fn mention_span(text: &str, cursor: usize) -> Option<(Range<usize>, String)> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let before = &text[..cursor];
    let at = before.rfind('@')?;
    if let Some(previous) = text[..at].chars().next_back()
        && !previous.is_whitespace()
        && !matches!(previous, '(' | '[' | '{' | ',' | ';' | ':' | '"' | '\'')
    {
        return None;
    }
    let query = &text[at + 1..cursor];
    if query
        .chars()
        .any(|character| character.is_whitespace() || character == '@')
    {
        return None;
    }
    Some((at..cursor, query.to_string()))
}

fn mention_insertion(id: &str, next: Option<char>) -> String {
    let mut text = format!("@{id}");
    if next.is_none_or(|character| !character.is_whitespace()) {
        text.push(' ');
    }
    text
}

fn mention_score(candidate: &MentionCandidate, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let id = candidate.id.to_lowercase();
    let title = candidate.title.to_lowercase();
    if id == query || title == query {
        Some(0)
    } else if id.starts_with(query) || title.starts_with(query) {
        Some(1)
    } else if id.contains(query) || title.contains(query) {
        Some(2)
    } else if candidate.context.to_lowercase().contains(query)
        || candidate.kind.label().to_lowercase().contains(query)
    {
        Some(3)
    } else {
        None
    }
}

fn mention_candidates(
    tables: &[SavedTable],
    views: &[SavedView],
    dashboards: &[Dashboard],
    query: &str,
    limit: usize,
) -> Vec<MentionCandidate> {
    let query = query.trim().to_lowercase();
    let mut buckets: [Vec<MentionCandidate>; 5] = std::array::from_fn(|_| Vec::new());
    for table in tables {
        buckets[0].push(MentionCandidate {
            id: table.name.clone(),
            title: table.title.clone(),
            kind: MentionKind::Dataset,
            context: String::new(),
        });
    }
    for dashboard in dashboards {
        for widget in &dashboard.widgets {
            buckets[1].push(MentionCandidate {
                id: widget.id.clone(),
                title: widget.title.clone(),
                kind: MentionKind::Widget,
                context: dashboard.title.clone(),
            });
        }
    }
    for view in views {
        let (kind, context) = match &view.kind {
            SavedViewKind::Dataset { dataset, .. } => (MentionKind::View, dataset.clone()),
            SavedViewKind::Sql { .. } => (MentionKind::Sql, String::new()),
        };
        buckets[if kind == MentionKind::Sql { 3 } else { 2 }].push(MentionCandidate {
            id: view.id.clone(),
            title: view.title.clone(),
            kind,
            context,
        });
    }
    for dashboard in dashboards {
        buckets[4].push(MentionCandidate {
            id: dashboard.id.clone(),
            title: dashboard.title.clone(),
            kind: MentionKind::Dashboard,
            context: dashboard.dataset.clone(),
        });
    }
    for bucket in &mut buckets {
        bucket.retain(|candidate| mention_score(candidate, &query).is_some());
        bucket.sort_by_key(|candidate| mention_score(candidate, &query).unwrap_or(u8::MAX));
    }
    // Interleave the kinds so an empty query still shows datasets, widgets,
    // views, SQL queries, and dashboards.
    let mut result = Vec::new();
    let mut round = 0;
    while result.len() < limit {
        let mut added = false;
        for bucket in &buckets {
            if let Some(candidate) = bucket.get(round) {
                result.push(candidate.clone());
                added = true;
                if result.len() == limit {
                    break;
                }
            }
        }
        if !added {
            break;
        }
        round += 1;
    }
    result
}

const ASSISTANT_CHAT_VERSION: u32 = 1;
const ASSISTANT_CHAT_FILE: &str = "chat.json";

#[derive(Debug, Clone, Default)]
pub(super) struct AssistantChatSnapshot {
    pub(super) chat_id: String,
    pub(super) messages: Vec<ChatItem>,
    pub(super) trace: ChatTrace,
    pub(super) turns: Vec<Turn>,
}

pub(super) fn new_chat_id(previous: Option<&str>) -> String {
    let stamp = now_ms();
    let mut candidate = format!("chat_{stamp}");
    let mut suffix = 1;
    while previous == Some(candidate.as_str()) {
        candidate = format!("chat_{stamp}_{suffix}");
        suffix += 1;
    }
    candidate
}

fn export_chat_file_name(chat_id: &str) -> String {
    let safe = chat_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    let safe = if safe.is_empty() {
        "chat".to_string()
    } else {
        safe
    };
    format!("ask-ai-chat-{safe}.json")
}

fn assistant_chat_path() -> PathBuf {
    Settings::data_dir().join(ASSISTANT_CHAT_FILE)
}

pub(super) fn load_assistant_chat() -> Option<AssistantChatSnapshot> {
    load_assistant_chat_file(&assistant_chat_path())
}

fn load_assistant_chat_file(path: &Path) -> Option<AssistantChatSnapshot> {
    let text = std::fs::read_to_string(path).ok()?;
    let saved: SavedAssistantChat = match serde_json::from_str(&text) {
        Ok(saved) => saved,
        Err(error) => {
            tracing::warn!("failed to parse {}: {error}", path.display());
            return None;
        }
    };
    if saved.version > ASSISTANT_CHAT_VERSION {
        tracing::warn!(
            "Ask AI chat version {} is newer than {}; ignoring {}",
            saved.version,
            ASSISTANT_CHAT_VERSION,
            path.display()
        );
        return None;
    }
    let mut snapshot = snapshot_from_saved(saved);
    if snapshot.chat_id.trim().is_empty() {
        snapshot.chat_id = new_chat_id(None);
    }
    for turn in &mut snapshot.trace.turns {
        if turn.finished_at_ms.is_none() {
            turn.cancelled = true;
        }
    }
    Some(snapshot)
}

fn save_assistant_chat_file(path: &Path, snapshot: &AssistantChatSnapshot) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(&saved_from_snapshot(snapshot))
        .map_err(|error| error.to_string())?;
    crate::atomic::write_atomic(path, text.as_bytes()).map_err(|error| error.to_string())
}

fn remove_assistant_chat_file(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
struct SavedAssistantChat {
    version: u32,
    chat_id: String,
    session_started_at_ms: Option<u64>,
    system_prompt: Option<String>,
    messages: Vec<SavedChatItem>,
    turns: Vec<SavedTurnTrace>,
    model_turns: Vec<SavedModelTurn>,
}

impl Default for SavedAssistantChat {
    fn default() -> Self {
        Self {
            version: ASSISTANT_CHAT_VERSION,
            chat_id: String::new(),
            session_started_at_ms: None,
            system_prompt: None,
            messages: Vec::new(),
            turns: Vec::new(),
            model_turns: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SavedChatItem {
    User {
        content: String,
    },
    Assistant {
        content: String,
    },
    Tool {
        call_id: String,
        name: String,
        arguments: Value,
        #[serde(default)]
        requires_confirmation: bool,
        state: SavedToolState,
        #[serde(default)]
        result: Option<Value>,
    },
    Error {
        message: String,
    },
    Telemetry {
        #[serde(default)]
        elapsed_ms: u64,
        #[serde(default)]
        prompt_tokens: usize,
        #[serde(default)]
        generated_tokens: usize,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum SavedToolState {
    Pending,
    Running,
    Done { ok: bool },
    Cancelled,
}

impl From<&ChatItem> for SavedChatItem {
    fn from(item: &ChatItem) -> Self {
        match item {
            ChatItem::User(content) => Self::User {
                content: content.clone(),
            },
            ChatItem::Assistant { content, .. } => Self::Assistant {
                content: content.clone(),
            },
            ChatItem::Tool {
                call_id,
                name,
                arguments,
                requires_confirmation,
                state,
                result,
                ..
            } => Self::Tool {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
                requires_confirmation: *requires_confirmation,
                state: match state {
                    ToolState::Pending => SavedToolState::Pending,
                    ToolState::Running => SavedToolState::Running,
                    ToolState::Done { ok } => SavedToolState::Done { ok: *ok },
                    ToolState::Cancelled => SavedToolState::Cancelled,
                },
                result: result.clone(),
            },
            ChatItem::Error(message) => Self::Error {
                message: message.clone(),
            },
            ChatItem::Telemetry(telemetry) => Self::Telemetry {
                elapsed_ms: telemetry.elapsed_ms,
                prompt_tokens: telemetry.prompt_tokens,
                generated_tokens: telemetry.generated_tokens,
            },
        }
    }
}

impl From<SavedChatItem> for ChatItem {
    fn from(item: SavedChatItem) -> Self {
        match item {
            SavedChatItem::User { content } => Self::User(content),
            SavedChatItem::Assistant { content } => Self::Assistant {
                content,
                streaming: false,
            },
            SavedChatItem::Tool {
                call_id,
                name,
                arguments,
                requires_confirmation,
                state,
                result,
            } => Self::Tool {
                call_id,
                name,
                arguments,
                requires_confirmation,
                // A process that has exited cannot finish or confirm a call.
                state: match state {
                    SavedToolState::Done { ok } => ToolState::Done { ok },
                    SavedToolState::Pending
                    | SavedToolState::Running
                    | SavedToolState::Cancelled => ToolState::Cancelled,
                },
                result,
                expanded: false,
            },
            SavedChatItem::Error { message } => Self::Error(message),
            SavedChatItem::Telemetry {
                elapsed_ms,
                prompt_tokens,
                generated_tokens,
            } => Self::Telemetry(TurnTelemetry {
                elapsed_ms,
                prompt_tokens,
                generated_tokens,
            }),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedModelTurn {
    messages: Vec<ChatMessage>,
}

impl From<&Turn> for SavedModelTurn {
    fn from(turn: &Turn) -> Self {
        Self {
            messages: turn.messages.clone(),
        }
    }
}

impl From<SavedModelTurn> for Turn {
    fn from(turn: SavedModelTurn) -> Self {
        Self {
            messages: turn.messages,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedTurnTrace {
    started_at_ms: u64,
    finished_at_ms: Option<u64>,
    cancelled: bool,
    user: String,
    model_id: String,
    model_name: String,
    context_tokens: u32,
    max_output_tokens: u32,
    model_calls: Vec<SavedModelCallTrace>,
    error: Option<SavedErrorTrace>,
    telemetry: Option<SavedTelemetry>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedModelCallTrace {
    finished_at_ms: u64,
    step: usize,
    elapsed_ms: u64,
    prompt_tokens: usize,
    generated_tokens: usize,
    raw_output: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedErrorTrace {
    kind: String,
    detail: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct SavedTelemetry {
    elapsed_ms: u64,
    prompt_tokens: usize,
    generated_tokens: usize,
}

impl From<&TurnTrace> for SavedTurnTrace {
    fn from(turn: &TurnTrace) -> Self {
        Self {
            started_at_ms: turn.started_at_ms,
            finished_at_ms: turn.finished_at_ms,
            cancelled: turn.cancelled,
            user: turn.user.clone(),
            model_id: turn.model_id.clone(),
            model_name: turn.model_name.clone(),
            context_tokens: turn.context_tokens,
            max_output_tokens: turn.max_output_tokens,
            model_calls: turn
                .model_calls
                .iter()
                .map(|call| SavedModelCallTrace {
                    finished_at_ms: call.finished_at_ms,
                    step: call.diagnostics.step,
                    elapsed_ms: call.diagnostics.elapsed_ms,
                    prompt_tokens: call.diagnostics.prompt_tokens,
                    generated_tokens: call.diagnostics.generated_tokens,
                    raw_output: call.diagnostics.raw_output.clone(),
                })
                .collect(),
            error: turn.error.as_ref().map(|error| SavedErrorTrace {
                kind: error.kind.clone(),
                detail: error.detail.clone(),
            }),
            telemetry: turn.telemetry.map(|telemetry| SavedTelemetry {
                elapsed_ms: telemetry.elapsed_ms,
                prompt_tokens: telemetry.prompt_tokens,
                generated_tokens: telemetry.generated_tokens,
            }),
        }
    }
}

impl From<SavedTurnTrace> for TurnTrace {
    fn from(turn: SavedTurnTrace) -> Self {
        Self {
            started_at_ms: turn.started_at_ms,
            finished_at_ms: turn.finished_at_ms,
            cancelled: turn.cancelled,
            user: turn.user,
            model_id: turn.model_id,
            model_name: turn.model_name,
            context_tokens: turn.context_tokens,
            max_output_tokens: turn.max_output_tokens,
            model_calls: turn
                .model_calls
                .into_iter()
                .map(|call| ModelCallTrace {
                    finished_at_ms: call.finished_at_ms,
                    diagnostics: ModelCallDiagnostics {
                        step: call.step,
                        elapsed_ms: call.elapsed_ms,
                        prompt_tokens: call.prompt_tokens,
                        generated_tokens: call.generated_tokens,
                        raw_output: call.raw_output,
                    },
                })
                .collect(),
            error: turn.error.map(|error| ErrorTrace {
                kind: error.kind,
                detail: error.detail,
            }),
            telemetry: turn.telemetry.map(|telemetry| TurnTelemetry {
                elapsed_ms: telemetry.elapsed_ms,
                prompt_tokens: telemetry.prompt_tokens,
                generated_tokens: telemetry.generated_tokens,
            }),
        }
    }
}

fn saved_from_snapshot(snapshot: &AssistantChatSnapshot) -> SavedAssistantChat {
    SavedAssistantChat {
        version: ASSISTANT_CHAT_VERSION,
        chat_id: snapshot.chat_id.clone(),
        session_started_at_ms: snapshot.trace.session_started_at_ms,
        system_prompt: snapshot.trace.system_prompt.clone(),
        messages: snapshot.messages.iter().map(SavedChatItem::from).collect(),
        turns: snapshot
            .trace
            .turns
            .iter()
            .map(SavedTurnTrace::from)
            .collect(),
        model_turns: snapshot.turns.iter().map(SavedModelTurn::from).collect(),
    }
}

fn snapshot_from_saved(saved: SavedAssistantChat) -> AssistantChatSnapshot {
    AssistantChatSnapshot {
        chat_id: saved.chat_id,
        messages: saved.messages.into_iter().map(ChatItem::from).collect(),
        trace: ChatTrace {
            session_started_at_ms: saved.session_started_at_ms,
            system_prompt: saved.system_prompt,
            turns: saved.turns.into_iter().map(TurnTrace::from).collect(),
        },
        turns: saved.model_turns.into_iter().map(Turn::from).collect(),
    }
}

impl Workspace {
    fn selected_local_model(&self) -> Option<SelectedLocalModel> {
        if let Some(path) = self.settings.local_model_path.as_deref() {
            let path = PathBuf::from(path);
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| t!("settings.ai.custom_model").to_string());
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_lowercase())
                .filter(|stem| !stem.is_empty())
                .unwrap_or_else(|| "custom".to_string());
            let available = std::fs::metadata(&path)
                .ok()
                .filter(|metadata| metadata.is_file())
                .is_some_and(|metadata| {
                    csvx_assistant::fits_memory(
                        custom_model_memory_bytes(metadata.len()),
                        self.local_memory_bytes,
                    )
                });
            return Some(SelectedLocalModel {
                id: format!("file-{stem}"),
                name,
                available,
                path,
            });
        }
        let spec = self.settings.local_model_id.as_deref().and_then(model)?;
        let store = ModelStore::new(&Settings::data_dir());
        Some(SelectedLocalModel {
            id: spec.id.to_string(),
            name: spec.name.to_string(),
            path: store.path(spec.id),
            available: store.installed(spec.id) && spec.fits_memory(self.local_memory_bytes),
        })
    }

    pub(super) fn open_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.assistant_panel_open = true;
        self.assistant_mention_index = 0;
        self.assistant_mention_suppressed = false;
        self.assistant_input.update(cx, |input, cx| {
            input.set_placeholder(t!("assistant.input_placeholder").to_string(), window, cx)
        });
        self.assistant_input.focus_handle(cx).focus(window, cx);
        self.assistant_scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn close_assistant(&mut self, cx: &mut Context<Self>) {
        self.assistant_panel_open = false;
        cx.notify();
    }

    pub(super) fn toggle_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.assistant_panel_open {
            self.close_assistant(cx);
        } else {
            self.open_assistant(window, cx);
        }
    }

    fn assistant_mention_span(&self, cx: &App) -> Option<(Range<usize>, String)> {
        if !self.assistant_panel_open
            || self.assistant_running
            || self.assistant_mention_suppressed
            || !self.local_model_available()
        {
            return None;
        }
        let input = self.assistant_input.read(cx);
        mention_span(input.value().as_ref(), input.cursor())
    }

    fn assistant_mention_candidates(&self, query: &str) -> Vec<MentionCandidate> {
        mention_candidates(
            &self.library.tables,
            &self.views.views,
            &self.dashboards.dashboards,
            query,
            ASSISTANT_MENTION_LIMIT,
        )
    }

    fn cycle_assistant_mention(&mut self, delta: isize, query: &str, cx: &mut Context<Self>) {
        let count = self.assistant_mention_candidates(query).len();
        if count == 0 {
            return;
        }
        let current = self.assistant_mention_index.min(count - 1);
        let next = if delta < 0 {
            (current + count - 1) % count
        } else {
            (current + 1) % count
        };
        self.assistant_mention_index = next;
        self.assistant_mention_scroll.scroll_to_item(next);
        cx.notify();
    }

    /// Handles keys while the `@` autocomplete is open. Returns `true` when
    /// the key belongs to the mention list and must not reach the textarea.
    pub(super) fn handle_assistant_mention_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.assistant_panel_open
            || self.assistant_running
            || keystroke.modifiers.modified()
            || !self.assistant_input.focus_handle(cx).is_focused(window)
        {
            return false;
        }
        let Some((_, query)) = self.assistant_mention_span(cx) else {
            return false;
        };
        match keystroke.key.as_str() {
            "escape" => {
                self.assistant_mention_suppressed = true;
                cx.notify();
                true
            }
            "up" => {
                self.cycle_assistant_mention(-1, &query, cx);
                true
            }
            "down" => {
                self.cycle_assistant_mention(1, &query, cx);
                true
            }
            "enter" | "tab" => self.accept_assistant_mention(None, window, cx),
            "left" | "right" | "home" | "end" => {
                // The popup follows the cursor, and cursor movement does not
                // emit `InputEvent::Change`.
                cx.notify();
                false
            }
            _ => false,
        }
    }

    fn accept_assistant_mention(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((range, query)) = self.assistant_mention_span(cx) else {
            return false;
        };
        let candidates = self.assistant_mention_candidates(&query);
        if candidates.is_empty() {
            return false;
        }
        let index = index
            .unwrap_or(self.assistant_mention_index)
            .min(candidates.len() - 1);
        let id = candidates[index].id.clone();
        let text = self.assistant_input.read(cx).value().to_string();
        let next = text.get(range.end..).and_then(|rest| rest.chars().next());
        let insertion = mention_insertion(&id, next);
        self.assistant_input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            input.replace(insertion, window, cx);
        });
        self.assistant_mention_index = 0;
        self.assistant_mention_suppressed = false;
        self.assistant_mention_scroll.scroll_to_item(0);
        self.assistant_input.focus_handle(cx).focus(window, cx);
        cx.notify();
        true
    }

    pub(super) fn send_assistant_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.assistant_running {
            return;
        }
        let text = self.assistant_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(selected) = self.selected_local_model() else {
            self.assistant_messages.push(ChatItem::Error(
                t!("assistant.no_model_selected").to_string(),
            ));
            self.persist_assistant_chat();
            self.assistant_scroll.scroll_to_bottom();
            cx.notify();
            return;
        };
        if !selected.available {
            self.assistant_messages
                .push(ChatItem::Error(t!("assistant.not_installed").to_string()));
            self.persist_assistant_chat();
            self.assistant_scroll.scroll_to_bottom();
            cx.notify();
            return;
        }
        let context_tokens = self.settings.local_context_tokens;
        let max_output_tokens = self.settings.local_max_output_tokens;
        let config = AssistantConfig {
            context_tokens: context_tokens as usize,
            max_output_tokens: max_output_tokens as usize,
        };
        let started_at_ms = now_ms();
        if let Err(error) = self.assistant.run(selected.path, config, text.clone()) {
            self.assistant_messages.push(ChatItem::Error(
                t!("assistant.start_error", message = error).to_string(),
            ));
            self.persist_assistant_chat();
            self.assistant_scroll.scroll_to_bottom();
            cx.notify();
            return;
        }
        if self.assistant_trace.system_prompt.is_none() {
            self.assistant_trace.system_prompt = Some(system_prompt(&all_tools()));
        }
        if self.assistant_trace.session_started_at_ms.is_none() {
            self.assistant_trace.session_started_at_ms = Some(started_at_ms);
        }
        self.assistant_trace.turns.push(TurnTrace {
            started_at_ms,
            finished_at_ms: None,
            cancelled: false,
            user: text.clone(),
            model_id: selected.id,
            model_name: selected.name,
            context_tokens,
            max_output_tokens,
            model_calls: Vec::new(),
            error: None,
            telemetry: None,
        });
        self.assistant_messages.push(ChatItem::User(text));
        self.assistant_notice = None;
        self.assistant_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.assistant_running = true;
        self.assistant_state = RunState::LoadingModel;
        self.assistant_scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn stop_assistant(&mut self, cx: &mut Context<Self>) {
        if self.assistant_running {
            self.assistant.stop();
            cx.notify();
        }
    }

    fn persist_assistant_chat(&self) {
        if self.temporary_workspace || self.assistant_running {
            return;
        }
        let path = assistant_chat_path();
        if self.assistant_messages.is_empty() && self.assistant_trace.turns.is_empty() {
            if let Err(error) = remove_assistant_chat_file(&path) {
                tracing::warn!("failed to remove Ask AI chat: {error}");
            }
            return;
        }
        let snapshot = AssistantChatSnapshot {
            chat_id: self.assistant_chat_id.clone(),
            messages: self.assistant_messages.clone(),
            trace: self.assistant_trace.clone(),
            turns: self.assistant.turns(),
        };
        if let Err(error) = save_assistant_chat_file(&path, &snapshot) {
            tracing::warn!("failed to save Ask AI chat: {error}");
        }
    }

    fn discard_assistant_chat(&self) {
        if self.temporary_workspace {
            return;
        }
        if let Err(error) = remove_assistant_chat_file(&assistant_chat_path()) {
            tracing::warn!("failed to remove Ask AI chat: {error}");
        }
    }

    pub(super) fn clear_assistant_chat(&mut self, cx: &mut Context<Self>) {
        if self.assistant_running {
            return;
        }
        self.assistant_messages.clear();
        self.assistant_trace = ChatTrace::default();
        self.assistant_notice = None;
        self.discard_assistant_chat();
        self.assistant_chat_id = new_chat_id(Some(&self.assistant_chat_id));
        let _ = self.assistant.reset_history();
        self.assistant_state = RunState::Idle;
        cx.notify();
    }

    pub(super) fn export_assistant_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.assistant_running || self.assistant_exporting || self.assistant_messages.is_empty()
        {
            return;
        }
        self.assistant_exporting = true;
        self.assistant_notice = None;
        let selected_model = self.selected_local_model();
        let selected = selected_model
            .as_ref()
            .map(|selected| (selected.id.as_str(), selected.name.as_str()));
        let exported_at_ms = now_ms();
        let mut trace = self.assistant_trace.clone();
        if trace.system_prompt.is_none() {
            trace.system_prompt = Some(system_prompt(&all_tools()));
        }
        let export = build_chat_export(
            selected,
            self.settings.local_context_tokens,
            self.settings.local_max_output_tokens,
            &self.assistant_messages,
            &self.assistant.history(),
            &trace,
            exported_at_ms,
        );
        let json = serde_json::to_string_pretty(&export)
            .unwrap_or_else(|_| serde_json::to_string(&export).unwrap_or_default());
        let file_name = export_chat_file_name(&self.assistant_chat_id);
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("JSON", &["json"])
                .set_file_name(file_name)
                .save_file()
                .await;
            let result = match file {
                Some(file) => {
                    let path = file.path().to_path_buf();
                    let destination = path.clone();
                    let write = executor
                        .spawn(async move { std::fs::write(destination, json).map(|()| path) })
                        .await;
                    Some(write.map_err(|error| error.to_string()))
                }
                None => None,
            };
            let _ = this.update_in(cx, |this, _, cx| {
                this.assistant_exporting = false;
                match result {
                    Some(Ok(path)) => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        this.assistant_notice =
                            Some(t!("assistant.export_saved", file = name).to_string());
                    }
                    Some(Err(error)) => {
                        this.assistant_notice =
                            Some(t!("assistant.export_failed", message = error).to_string());
                    }
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn resolve_assistant_tool(
        &mut self,
        call_id: &str,
        approved: bool,
        cx: &mut Context<Self>,
    ) {
        self.assistant.confirm(call_id, approved);
        if let Some(ChatItem::Tool { state, .. }) =
            self.assistant_messages.iter_mut().rev().find(|item| {
                matches!(
                    item,
                    ChatItem::Tool {
                        call_id: id,
                        state: ToolState::Pending,
                        ..
                    } if id.as_str() == call_id
                )
            })
        {
            *state = ToolState::Running;
        }
        self.assistant_state = RunState::Generating;
        cx.notify();
    }

    fn toggle_assistant_tool(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.assistant_messages.get_mut(index)
            && item.toggle_expanded()
        {
            self.assistant_scroll.scroll_to_bottom();
            cx.notify();
        }
    }

    pub(super) fn apply_assistant_event(&mut self, event: AssistantEvent, cx: &mut Context<Self>) {
        let persist = matches!(&event, AssistantEvent::State(RunState::Idle));
        match event {
            AssistantEvent::State(state) => {
                self.assistant_state = state;
            }
            AssistantEvent::AssistantDelta { text } => {
                if let Some(ChatItem::Assistant {
                    content,
                    streaming: true,
                }) = self.assistant_messages.last_mut()
                {
                    content.push_str(&text);
                } else {
                    self.assistant_messages.push(ChatItem::Assistant {
                        content: text,
                        streaming: true,
                    });
                }
            }
            AssistantEvent::AssistantComplete {
                content,
                has_tool_calls: _,
            } => {
                let streaming_index = self.assistant_messages.iter().rposition(|item| {
                    matches!(
                        item,
                        ChatItem::Assistant {
                            streaming: true,
                            ..
                        }
                    )
                });
                if let Some(index) = streaming_index {
                    if content.is_empty() {
                        self.assistant_messages.remove(index);
                    } else if let Some(ChatItem::Assistant {
                        content: existing,
                        streaming,
                    }) = self.assistant_messages.get_mut(index)
                    {
                        *existing = content;
                        *streaming = false;
                    }
                } else if !content.is_empty() {
                    self.assistant_messages.push(ChatItem::Assistant {
                        content,
                        streaming: false,
                    });
                }
            }
            AssistantEvent::ModelCall(diagnostics) => {
                if let Some(turn) = self.assistant_trace.turns.last_mut() {
                    turn.model_calls.push(ModelCallTrace {
                        finished_at_ms: now_ms(),
                        diagnostics,
                    });
                }
            }
            AssistantEvent::ToolCall {
                call_id,
                name,
                arguments,
                requires_confirmation,
            } => {
                self.assistant_messages.push(ChatItem::Tool {
                    call_id,
                    name,
                    arguments,
                    requires_confirmation,
                    state: if requires_confirmation {
                        ToolState::Pending
                    } else {
                        ToolState::Running
                    },
                    result: None,
                    expanded: false,
                });
            }
            AssistantEvent::ToolResult {
                call_id,
                name: _,
                result,
                ok,
            } => {
                if let Some(ChatItem::Tool {
                    state,
                    result: slot,
                    ..
                }) = self.assistant_messages.iter_mut().rev().find(
                    |item| matches!(item, ChatItem::Tool { call_id: id, .. } if id == &call_id),
                ) {
                    *state = ToolState::Done { ok };
                    *slot = Some(result);
                }
            }
            AssistantEvent::TurnDone {
                cancelled,
                telemetry,
            } => {
                for item in &mut self.assistant_messages {
                    match item {
                        ChatItem::Assistant { streaming, .. } => *streaming = false,
                        ChatItem::Tool { state, .. }
                            if matches!(state, ToolState::Pending | ToolState::Running) =>
                        {
                            *state = ToolState::Cancelled;
                        }
                        _ => {}
                    }
                }
                if !cancelled && telemetry.total_tokens() > 0 {
                    self.assistant_messages.push(ChatItem::Telemetry(telemetry));
                }
                if let Some(turn) = self.assistant_trace.turns.last_mut() {
                    turn.finished_at_ms = Some(now_ms());
                    turn.cancelled = cancelled;
                    turn.telemetry = Some(telemetry);
                }
                self.assistant_running = false;
                self.assistant_state = RunState::Idle;
            }
            AssistantEvent::Error { kind, detail } => {
                let error_detail = detail.clone();
                let message = match kind {
                    AssistantErrorKind::ContextTooLong => {
                        t!("assistant.error.context_too_long").to_string()
                    }
                    AssistantErrorKind::OutputLimitTooLarge => {
                        t!("assistant.error.output_limit_too_large").to_string()
                    }
                    AssistantErrorKind::IncompleteToolCall => {
                        t!("assistant.error.incomplete_tool_call").to_string()
                    }
                    AssistantErrorKind::EmptyResponse => {
                        t!("assistant.error.empty_response").to_string()
                    }
                    AssistantErrorKind::ToolStepLimit => {
                        t!("assistant.error.too_many_tool_steps").to_string()
                    }
                    AssistantErrorKind::Engine => t!(
                        "assistant.error.engine",
                        message = detail.unwrap_or_default()
                    )
                    .to_string(),
                    AssistantErrorKind::ModelLoad => t!(
                        "assistant.error.model_load",
                        message = detail.unwrap_or_default()
                    )
                    .to_string(),
                };
                self.assistant_messages.push(ChatItem::Error(message));
                if let Some(turn) = self.assistant_trace.turns.last_mut() {
                    turn.error = Some(ErrorTrace {
                        kind: kind.as_str().to_string(),
                        detail: error_detail,
                    });
                }
            }
            AssistantEvent::HistoryReset => {
                // The chat clears its visible history immediately when the
                // button is pressed. This event can arrive after a new request
                // has already started, so do not clear the UI here.
            }
        }
        if persist {
            // The worker publishes its model history before emitting Idle, so
            // this snapshot contains the turn that just completed.
            self.persist_assistant_chat();
        }
        self.assistant_scroll.scroll_to_bottom();
        cx.notify();
    }

    pub(super) fn start_local_download(
        &mut self,
        spec: &'static csvx_assistant::ModelSpec,
        cx: &mut Context<Self>,
    ) {
        if self.local_download.is_some() || !spec.fits_memory(self.local_memory_bytes) {
            return;
        }
        let store = ModelStore::new(&Settings::data_dir());
        let cancel = Arc::new(AtomicBool::new(false));
        let thread_cancel = cancel.clone();
        let (tx, rx) = async_channel::unbounded();
        let id = spec.id.to_string();
        self.local_download = Some(LocalDownload {
            id: id.clone(),
            downloaded: 0,
            total: spec.size_bytes,
            cancel,
        });
        self.local_ai_notice = None;
        thread::Builder::new()
            .name("csvx-model-download".into())
            .spawn(move || {
                let result = download_model(spec, &store, &thread_cancel, |downloaded, total| {
                    let _ = tx.send_blocking(DownloadEvent::Progress { downloaded, total });
                })
                .map(|_| ());
                let _ = tx.send_blocking(DownloadEvent::Finished { id, result });
            })
            .expect("start model download");
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.apply_download_event(event);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    fn apply_download_event(&mut self, event: DownloadEvent) {
        match event {
            DownloadEvent::Progress { downloaded, total } => {
                if let Some(download) = &mut self.local_download {
                    download.downloaded = downloaded;
                    download.total = total;
                }
            }
            DownloadEvent::Finished { id, result } => {
                self.local_download = None;
                match result {
                    Ok(()) => {
                        let name = model(&id).map(|spec| spec.name).unwrap_or(&id);
                        self.local_ai_notice =
                            Some(t!("settings.ai.downloaded", model = name).to_string());
                        let needs_selection = self
                            .selected_local_model()
                            .is_none_or(|selected| !selected.available);
                        if needs_selection {
                            self.settings.local_model_id = Some(id);
                            self.settings.local_model_path = None;
                            self.settings.save();
                        }
                    }
                    Err(DownloadError::Cancelled) => {
                        self.local_ai_notice = Some(t!("settings.ai.cancelled").to_string());
                    }
                    Err(error) => {
                        self.local_ai_notice = Some(
                            t!("settings.ai.download_failed", message = error.to_string())
                                .to_string(),
                        );
                    }
                }
            }
        }
    }

    fn cancel_local_download(&mut self, cx: &mut Context<Self>) {
        if let Some(download) = &self.local_download {
            download.cancel.store(true, Ordering::SeqCst);
            cx.notify();
        }
    }

    pub(super) fn select_local_model(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings.local_model_id = Some(id.to_string());
        self.settings.local_model_path = None;
        self.settings.save();
        self.local_ai_notice = None;
        cx.notify();
    }

    pub(super) fn choose_custom_local_model(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant_running || self.local_download.is_some() {
            return;
        }
        let memory_bytes = self.local_memory_bytes;
        let executor = cx.background_executor().clone();
        let title = t!("settings.ai.choose_model_file").to_string();
        cx.spawn_in(window, async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .set_title(title)
                .add_filter("GGUF", &["gguf"])
                .pick_file()
                .await
            else {
                return;
            };
            let path = file.path().to_path_buf();
            let inspected = executor
                .spawn({
                    let path = path.clone();
                    async move { inspect_custom_model_file(&path, memory_bytes) }
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                match inspected {
                    Ok(_) => {
                        if let Some(stored) = path.to_str() {
                            let name = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| t!("settings.ai.custom_model").to_string());
                            this.settings.local_model_path = Some(stored.to_string());
                            this.settings.save();
                            this.local_ai_notice =
                                Some(t!("settings.ai.imported_selected", file = name).to_string());
                        } else {
                            this.local_ai_notice =
                                Some(t!("settings.ai.import_invalid").to_string());
                        }
                    }
                    Err(ModelFileError::NotEnoughMemory {
                        required_bytes,
                        physical_memory_bytes,
                    }) => {
                        this.local_ai_notice = Some(
                            t!(
                                "settings.ai.import_too_large",
                                memory = format_gigabytes(required_bytes),
                                available = format_system_memory(physical_memory_bytes),
                            )
                            .to_string(),
                        );
                    }
                    Err(_) => {
                        this.local_ai_notice = Some(t!("settings.ai.import_invalid").to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remove_custom_local_model(&mut self, cx: &mut Context<Self>) {
        if self.assistant_running || self.local_download.is_some() {
            return;
        }
        self.settings.local_model_path = None;
        self.settings.save();
        self.local_ai_notice = Some(t!("settings.ai.import_removed").to_string());
        cx.notify();
    }

    pub(super) fn delete_local_model(
        &mut self,
        spec: &'static csvx_assistant::ModelSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.assistant_running || self.local_download.is_some() {
            return;
        }
        let confirmation = window.prompt(
            PromptLevel::Warning,
            &t!("settings.ai.confirm_delete", model = spec.name),
            Some(&t!("settings.ai.delete_detail")),
            &[
                PromptButton::cancel(t!("app.cancel").to_string()),
                PromptButton::new(t!("settings.ai.delete").to_string()),
            ],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = matches!(confirmation.await, Ok(1));
            let _ = this.update(cx, |this, cx| {
                if !confirmed {
                    return;
                }
                let store = ModelStore::new(&Settings::data_dir());
                match store.remove(spec.id) {
                    Ok(()) => {
                        this.local_ai_notice =
                            Some(t!("settings.ai.deleted", model = spec.name).to_string());
                        if this.settings.local_model_id.as_deref() == Some(spec.id) {
                            this.settings.local_model_id = None;
                            this.settings.save();
                        }
                    }
                    Err(error) => {
                        this.local_ai_notice = Some(
                            t!("settings.ai.delete_failed", message = error.to_string())
                                .to_string(),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn local_model_available(&self) -> bool {
        self.selected_local_model()
            .is_some_and(|selected| selected.available)
    }

    fn assistant_status(&self) -> String {
        match self.assistant_state {
            RunState::Idle => String::new(),
            RunState::LoadingModel => t!("assistant.status.loading").to_string(),
            RunState::Generating => t!("assistant.status.generating").to_string(),
            RunState::WaitingForConfirmation => t!("assistant.status.confirming").to_string(),
        }
    }

    pub(super) fn render_assistant_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let available = self.local_model_available();
        let selected_name = self
            .selected_local_model()
            .map(|selected| selected.name)
            .unwrap_or_else(|| t!("assistant.no_model").to_string());
        let status = self.assistant_status();
        let messages = self
            .assistant_messages
            .iter()
            .enumerate()
            .map(|(index, item)| self.render_assistant_item(index, item, cx))
            .collect::<Vec<_>>();
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let input_has_text = !self.assistant_input.read(cx).value().trim().is_empty();
        let can_submit = self.assistant_running || (available && input_has_text);
        let submit_icon = if self.assistant_running {
            IconName::Square
        } else {
            IconName::ArrowUp
        };
        let submit_label = if self.assistant_running {
            t!("assistant.stop").to_string()
        } else {
            t!("assistant.send").to_string()
        };
        let panel_shadow = cx.theme().shadow_tokens().lg;
        let mention = if self.assistant_input.focus_handle(cx).is_focused(window) {
            self.assistant_mention_span(cx).map(|(_, query)| {
                let candidates = self.assistant_mention_candidates(&query);
                let selected = self
                    .assistant_mention_index
                    .min(candidates.len().saturating_sub(1));
                (candidates, selected)
            })
        } else {
            None
        };

        div()
            .id("assistant-panel")
            // The panel is an overlay over the current screen. Occluding the
            // hitbox keeps wheel and pointer input from reaching the scrollable
            // page behind it while the user is in the chat.
            .occlude()
            .absolute()
            .top(px(56.))
            .right(px(12.))
            .bottom(px(12.))
            .w(px(460.))
            .flex()
            .flex_col()
            .rounded(px(20.))
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .bg(cx.theme().background)
            .shadow(panel_shadow)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_4()
                    .pt_4()
                    .pb_3()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Sparkles).small().text_color(muted))
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t!("assistant.title").to_string()),
                            )
                            .child(div().flex_1())
                            .child(
                                Button::new("assistant-export")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Download)
                                    .accessibility_label(t!("assistant.export").to_string())
                                    .tooltip(t!("assistant.export").to_string())
                                    .disabled(
                                        self.assistant_messages.is_empty()
                                            || self.assistant_running
                                            || self.assistant_exporting,
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.export_assistant_chat(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("assistant-new-chat")
                                    .small()
                                    .ghost()
                                    .label(t!("assistant.new_chat").to_string())
                                    .disabled(self.assistant_running)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.clear_assistant_chat(cx)),
                                    ),
                            )
                            .when(!available, |this| {
                                this.child(
                                    Button::new("assistant-open-settings")
                                        .small()
                                        .outline()
                                        .label(t!("assistant.open_settings").to_string())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.settings_open = true;
                                            this.settings_section = SettingsSection::AskAi;
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("assistant-close")
                                    .small()
                                    .ghost()
                                    .icon(IconName::X)
                                    .accessibility_label(t!("app.close").to_string())
                                    .tooltip(t!("app.close").to_string())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.close_assistant(cx)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_xs().text_color(muted).child(selected_name))
                            .when(!status.is_empty(), |this| {
                                let status_text: AnyElement =
                                    if self.assistant_state == RunState::Generating {
                                        ShimmerText::new(status.clone())
                                            .id("assistant-status")
                                            .into_any_element()
                                    } else {
                                        div().child(status.clone()).into_any_element()
                                    };
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().warning)
                                        .child(status_text),
                                )
                            }),
                    )
                    .when_some(self.assistant_notice.clone(), |this, notice| {
                        this.child(div().text_xs().text_color(muted).child(notice))
                    }),
            )
            .when(!available, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .mx_4()
                        .mt_3()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(border)
                        .bg(cx.theme().muted.opacity(0.25))
                        .child(
                            div()
                                .text_sm()
                                .child(t!("assistant.not_installed").to_string()),
                        ),
                )
            })
            .child(
                div()
                    .id("assistant-chat")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .gap_3()
                    .px_4()
                    .pt_3()
                    .pb_2()
                    .track_scroll(&self.assistant_scroll)
                    .overflow_y_scrollbar()
                    .when(messages.is_empty(), |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(t!("assistant.empty").to_string()),
                        )
                    })
                    .children(messages),
            )
            .when_some(mention, |this, (candidates, selected)| {
                this.child(self.render_assistant_mentions(candidates, selected, cx))
            })
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_2()
                    .mx_4()
                    .my_3()
                    .px_3()
                    .py_2()
                    .rounded(px(26.))
                    .border_1()
                    .border_color(border)
                    .bg(cx.theme().input)
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(32.))
                            .items_center()
                            .child(
                                Textarea::new(&self.assistant_input)
                                    .w_full()
                                    .appearance(false)
                                    .bordered(false)
                                    .aria_label(t!("assistant.input_placeholder").to_string())
                                    .disabled(self.assistant_running || !available),
                            ),
                    )
                    .child(
                        Button::new("assistant-submit")
                            .small()
                            .primary()
                            .icon(submit_icon)
                            .rounded(px(999.))
                            .size(px(32.))
                            .accessibility_label(submit_label.clone())
                            .tooltip(submit_label)
                            .disabled(!can_submit)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.assistant_running {
                                    this.stop_assistant(cx)
                                } else {
                                    this.send_assistant_message(window, cx)
                                }
                            })),
                    ),
            )
            .when(available, |this| {
                this.child(
                    div()
                        .px_4()
                        .pb_2()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("assistant.mention.hint").to_string()),
                )
            })
    }

    fn render_assistant_mentions(
        &self,
        candidates: Vec<MentionCandidate>,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted = theme.muted_foreground;
        let mut list = div()
            .id("assistant-mentions")
            .mx_4()
            .mb_1()
            .flex()
            .flex_col()
            .p_1()
            .max_h(px(280.))
            .gap_1()
            .track_scroll(&self.assistant_mention_scroll)
            .overflow_y_scrollbar()
            .rounded_md()
            .border_1()
            .border_color(border)
            .bg(theme.background);
        if candidates.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("assistant.mention.no_results").to_string()),
            );
        } else {
            let rows = candidates
                .into_iter()
                .enumerate()
                .map(|(index, candidate)| {
                    let icon = candidate.kind.icon();
                    let subtitle = candidate.subtitle();
                    let title = candidate.title;
                    let id = candidate.id;
                    Button::new(("assistant-mention", index))
                        .xsmall()
                        .ghost()
                        .w_full()
                        .h(px(44.))
                        .px_2()
                        .justify_start()
                        .selected(index == selected)
                        .tooltip(id.clone())
                        .accessibility_label(format!("{title} · {id}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.accept_assistant_mention(Some(index), window, cx);
                        }))
                        .child(
                            div()
                                .flex()
                                .w_full()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .child(Icon::new(icon).small().text_color(muted))
                                .child(
                                    div()
                                        .flex()
                                        .flex_1()
                                        .min_w_0()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .truncate()
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .truncate()
                                                .child(subtitle),
                                        ),
                                ),
                        )
                });
            list = list.children(rows);
        }
        list.into_any_element()
    }

    fn render_assistant_item(
        &self,
        index: usize,
        item: &ChatItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        match item {
            ChatItem::User(text) => div()
                .flex()
                .justify_end()
                .child(
                    div()
                        .max_w(px(390.))
                        .rounded_md()
                        .bg(theme.table_active)
                        .px_3()
                        .py_2()
                        .text_sm()
                        .child(
                            TextView::html(
                                format!("assistant-user-{index}"),
                                plain_text_html(text),
                            )
                            .selectable(true)
                            .text_sm(),
                        ),
                )
                .into_any_element(),
            ChatItem::Assistant { content, streaming } => div()
                .flex()
                .justify_start()
                .child(
                    div()
                        .max_w(px(390.))
                        .rounded_md()
                        .bg(theme.muted.opacity(0.25))
                        .px_3()
                        .py_2()
                        .text_sm()
                        .child(
                            markdown_view(
                                format!("assistant-message-{index}"),
                                if *streaming {
                                    format!("{content}▍")
                                } else {
                                    content.clone()
                                },
                            )
                            .text_sm(),
                        ),
                )
                .into_any_element(),
            ChatItem::Error(text) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(
                    TextView::html(format!("assistant-error-{index}"), plain_text_html(text))
                        .selectable(true)
                        .text_sm(),
                )
                .into_any_element(),
            ChatItem::Telemetry(telemetry) => {
                let text = t!(
                    "assistant.telemetry",
                    time = format_seconds(telemetry.elapsed_ms),
                    tokens = format_count(telemetry.total_tokens()),
                )
                .to_string();
                div()
                    .flex()
                    .justify_start()
                    .child(
                        TextView::html(
                            format!("assistant-telemetry-{index}"),
                            plain_text_html(&text),
                        )
                        .selectable(true)
                        .text_xs()
                        .text_color(theme.muted_foreground),
                    )
                    .into_any_element()
            }
            ChatItem::Tool {
                call_id,
                name,
                arguments,
                requires_confirmation,
                state,
                result,
                expanded,
            } => {
                let (state_label, state_color) = match state {
                    ToolState::Pending => (t!("assistant.tool.pending").to_string(), theme.warning),
                    ToolState::Running => (
                        t!("assistant.tool.running").to_string(),
                        theme.muted_foreground,
                    ),
                    ToolState::Done { ok: true } => {
                        (t!("assistant.tool.done").to_string(), theme.success)
                    }
                    ToolState::Done { ok: false } => {
                        (t!("assistant.tool.failed").to_string(), theme.danger)
                    }
                    ToolState::Cancelled => (
                        t!("assistant.tool.cancelled").to_string(),
                        theme.muted_foreground,
                    ),
                };
                let chevron = if *expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                };
                let mut card = div()
                    .flex()
                    .flex_col()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(
                        div()
                            .id(format!("assistant-tool-{index}"))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_assistant_tool(index, cx)
                            }))
                            .child(
                                Icon::new(chevron)
                                    .small()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t!("assistant.tool.title").to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(name.clone()),
                            )
                            .child(div().flex_1())
                            .child(div().text_xs().text_color(state_color).child(state_label)),
                    );
                if *expanded {
                    let mut body = div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .px_3()
                        .pb_3()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t!("assistant.tool.arguments").to_string()),
                        )
                        .child(
                            markdown_view(
                                format!("assistant-tool-arguments-{index}"),
                                fenced_code(&preview_arguments(arguments, 20_000), ""),
                            )
                            .text_xs(),
                        );
                    if *requires_confirmation && matches!(state, ToolState::Pending) {
                        let call_id = call_id.clone();
                        body = body
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.warning)
                                    .child(t!("assistant.tool.confirm").to_string()),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        Button::new(format!("assistant-tool-allow-{index}"))
                                            .small()
                                            .primary()
                                            .label(t!("assistant.tool.allow").to_string())
                                            .on_click(cx.listener({
                                                let call_id = call_id.clone();
                                                move |this, _, _, cx| {
                                                    this.resolve_assistant_tool(&call_id, true, cx)
                                                }
                                            })),
                                    )
                                    .child(
                                        Button::new(format!("assistant-tool-reject-{index}"))
                                            .small()
                                            .outline()
                                            .label(t!("assistant.tool.reject").to_string())
                                            .on_click(cx.listener({
                                                let call_id = call_id.clone();
                                                move |this, _, _, cx| {
                                                    this.resolve_assistant_tool(&call_id, false, cx)
                                                }
                                            })),
                                    ),
                            );
                    }
                    if let Some(result) = result {
                        body = body
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(t!("assistant.tool.result").to_string()),
                            )
                            .child(
                                markdown_view(
                                    format!("assistant-tool-result-{index}"),
                                    fenced_code(&format_value(result), "json"),
                                )
                                .text_xs()
                                .text_color(
                                    if matches!(state, ToolState::Done { ok: false }) {
                                        theme.danger
                                    } else {
                                        theme.foreground
                                    },
                                ),
                            );
                    }
                    card = card.child(body);
                }
                card.into_any_element()
            }
        }
    }

    pub(super) fn render_ask_ai_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let store = ModelStore::new(&Settings::data_dir());
        let selected_name = self
            .selected_local_model()
            .map(|selected| selected.name)
            .unwrap_or_else(|| t!("settings.ai.no_model").to_string());
        let recommended_id = recommended_model(self.local_memory_bytes).map(|spec| spec.id);
        let downloads_busy = self.local_download.is_some();
        let custom_path = self.settings.local_model_path.as_deref().map(PathBuf::from);
        let custom_size = custom_path.as_deref().and_then(|path| {
            std::fs::metadata(path)
                .ok()
                .filter(|metadata| metadata.is_file())
                .map(|metadata| metadata.len())
        });
        let mut rows = Vec::new();

        if let Some(path) = custom_path.as_deref() {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| t!("settings.ai.custom_model").to_string());
            let details = custom_size.map(|size| {
                t!(
                    "settings.ai.imported_details",
                    size = format_gigabytes(size),
                    memory = format_gigabytes(custom_model_memory_bytes(size)),
                )
                .to_string()
            });
            let mut details_view = div().flex().flex_col().gap_1().min_w_0().child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(name))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().primary)
                            .child(t!("settings.ai.custom_badge").to_string()),
                    ),
            );
            if let Some(details) = details {
                details_view = details_view.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(details),
                );
            } else {
                details_view = details_view.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(t!("settings.ai.imported_missing").to_string()),
                );
            }
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_6()
                    .py_4()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(details_view)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().primary)
                                    .child(t!("settings.ai.selected").to_string()),
                            )
                            .child(
                                Button::new("settings-ai-remove-custom")
                                    .small()
                                    .outline()
                                    .label(t!("settings.ai.remove").to_string())
                                    .disabled(self.assistant_running || downloads_busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.remove_custom_local_model(cx)
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }

        for spec in csvx_assistant::MODELS {
            let installed = store.installed(spec.id);
            let selected = self.settings.local_model_path.is_none()
                && self.settings.local_model_id.as_deref() == Some(spec.id);
            let recommended = recommended_id == Some(spec.id);
            let fits = spec.fits_memory(self.local_memory_bytes);
            let downloading = self
                .local_download
                .as_ref()
                .is_some_and(|download| download.id == spec.id);
            let control: AnyElement = if downloading {
                let download = self.local_download.as_ref().expect("active download");
                let percent = if download.total == 0 {
                    0.0
                } else {
                    (download.downloaded as f64 / download.total as f64 * 100.0) as f32
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w(px(220.))
                    .child(
                        Progress::new(format!("settings-ai-progress-{}", spec.id)).value(percent),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                t!(
                                    "settings.ai.downloading",
                                    done = format_bytes(download.downloaded),
                                    total = format_bytes(download.total),
                                )
                                .to_string(),
                            ),
                    )
                    .child(
                        Button::new(format!("settings-ai-cancel-{}", spec.id))
                            .small()
                            .outline()
                            .label(t!("settings.ai.cancel").to_string())
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_local_download(cx))),
                    )
                    .into_any_element()
            } else if installed {
                let mut actions = div().flex().items_center().gap_1();
                if selected {
                    actions = actions.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().primary)
                            .child(t!("settings.ai.selected").to_string()),
                    );
                } else {
                    actions = actions.child(
                        Button::new(format!("settings-ai-use-{}", spec.id))
                            .small()
                            .outline()
                            .label(t!("settings.ai.use").to_string())
                            .disabled(self.assistant_running || downloads_busy || !fits)
                            .on_click(cx.listener({
                                let id = spec.id;
                                move |this, _, _, cx| this.select_local_model(id, cx)
                            })),
                    );
                }
                actions
                    .child(
                        Button::new(format!("settings-ai-delete-{}", spec.id))
                            .small()
                            .outline()
                            .label(t!("settings.ai.delete").to_string())
                            .disabled(self.assistant_running || downloads_busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.delete_local_model(spec, window, cx)
                            })),
                    )
                    .into_any_element()
            } else {
                Button::new(format!("settings-ai-download-{}", spec.id))
                    .small()
                    .primary()
                    .label(t!("settings.ai.download").to_string())
                    .disabled(downloads_busy || !fits)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.start_local_download(spec, cx)),
                    )
                    .into_any_element()
            };

            let mut title_row = div().flex().items_center().gap_2().flex_wrap().child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(spec.name.to_string()),
            );
            if recommended {
                title_row = title_row.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(cx.theme().primary)
                        .child(t!("settings.ai.recommended").to_string()),
                );
            }
            let mut model_details = div()
                .flex()
                .flex_col()
                .gap_1()
                .min_w_0()
                .child(title_row)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(model_description(spec.id)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            t!(
                                "settings.ai.model_details",
                                download = format_gigabytes(spec.size_bytes),
                                memory = format_gigabytes(spec.memory_bytes),
                            )
                            .to_string(),
                        ),
                );
            if spec.id == "qwen3.5-4b-q4_k_m" {
                model_details = model_details.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().warning)
                        .child(t!("settings.ai.below_minimum").to_string()),
                );
            }
            if !fits {
                model_details = model_details.child(
                    div().text_xs().text_color(cx.theme().danger).child(
                        t!(
                            "settings.ai.insufficient_memory",
                            needed = format_gigabytes(spec.memory_bytes),
                            available = format_system_memory(self.local_memory_bytes),
                        )
                        .to_string(),
                    ),
                );
            }
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_6()
                    .py_4()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(model_details)
                    .child(control)
                    .into_any_element(),
            );
        }

        let selected_subtitle = if self.local_model_available() {
            t!("settings.ai.selected_model_ready", model = selected_name).to_string()
        } else if self.settings.local_model_path.is_some() {
            t!("settings.ai.selected_custom_missing").to_string()
        } else {
            t!("settings.ai.selected_model_hint").to_string()
        };
        let mut import_controls = div().flex().items_center().gap_3().child(
            Button::new("settings-ai-choose-file")
                .small()
                .outline()
                .label(t!("settings.ai.choose_model_file").to_string())
                .disabled(self.assistant_running || downloads_busy)
                .on_click(
                    cx.listener(|this, _, window, cx| this.choose_custom_local_model(window, cx)),
                ),
        );
        if self.local_memory_bytes > 0 {
            import_controls = import_controls.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        t!(
                            "settings.ai.device_memory",
                            memory = format_system_memory(self.local_memory_bytes),
                        )
                        .to_string(),
                    ),
            );
        }

        let mut content = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.ai.description").to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.ai.privacy").to_string()),
            )
            .child(
                self.settings_row(
                    t!("settings.ai.selected_model").to_string(),
                    selected_subtitle,
                    Button::new("settings-ai-open-assistant")
                        .small()
                        .outline()
                        .label(t!("settings.ai.open_assistant").to_string())
                        .disabled(!self.local_model_available())
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_assistant(window, cx)),
                        ),
                    cx,
                ),
            )
            .children(rows)
            .child(import_controls)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.ai.choose_model_hint").to_string()),
            );
        content = content
            .when_some(self.local_ai_notice.clone(), |this, notice| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(notice),
                )
            })
            .child(
                self.settings_row(
                    t!("settings.ai.context").to_string(),
                    t!("settings.ai.context_hint").to_string(),
                    self.settings_choice_group(
                        cx,
                        [16384u32, 32768]
                            .into_iter()
                            .map(|tokens| {
                                (
                                    match tokens {
                                        16384 => "settings-ai-context-16384",
                                        _ => "settings-ai-context-32768",
                                    },
                                    format!("{tokens}"),
                                    self.settings.local_context_tokens == tokens,
                                    SettingsChoice::LocalContext(tokens),
                                )
                            })
                            .collect(),
                    ),
                    cx,
                ),
            )
            .child(
                self.settings_row(
                    t!("settings.ai.max_output").to_string(),
                    t!("settings.ai.max_output_hint").to_string(),
                    self.settings_choice_group(
                        cx,
                        [1024u32, 2048, 4096]
                            .into_iter()
                            .map(|tokens| {
                                (
                                    match tokens {
                                        1024 => "settings-ai-output-1024",
                                        2048 => "settings-ai-output-2048",
                                        _ => "settings-ai-output-4096",
                                    },
                                    format!("{tokens}"),
                                    self.settings.local_max_output_tokens == tokens,
                                    SettingsChoice::LocalMaxOutput(tokens),
                                )
                            })
                            .collect(),
                    ),
                    cx,
                ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("settings.ai.tools_hint").to_string()),
            );
        content
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.assistant.shutdown();
        if let Some(download) = &self.local_download {
            download.cancel.store(true, Ordering::SeqCst);
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn build_chat_export(
    model: Option<(&str, &str)>,
    context_tokens: u32,
    max_output_tokens: u32,
    messages: &[ChatItem],
    model_history: &[ChatMessage],
    trace: &ChatTrace,
    exported_at_ms: u64,
) -> Value {
    let last_turn = trace.turns.last();
    let model = last_turn
        .map(|turn| {
            json!({
                "id": turn.model_id,
                "name": turn.model_name,
            })
        })
        .or_else(|| model.map(|(id, name)| json!({"id": id, "name": name})));
    let context_tokens = last_turn.map_or(context_tokens, |turn| turn.context_tokens);
    let max_output_tokens = last_turn.map_or(max_output_tokens, |turn| turn.max_output_tokens);
    json!({
        "version": 2,
        "exported_at_ms": exported_at_ms,
        "app_version": env!("CARGO_PKG_VERSION"),
        "session_started_at_ms": trace.session_started_at_ms,
        "model": model,
        "context_tokens": context_tokens,
        "max_output_tokens": max_output_tokens,
        "system_prompt": trace.system_prompt.as_deref().unwrap_or_default(),
        "messages": messages.iter().map(chat_item_export).collect::<Vec<_>>(),
        "model_history": model_history,
        "turns": trace.turns.iter().map(turn_trace_export).collect::<Vec<_>>(),
    })
}

fn turn_trace_export(turn: &TurnTrace) -> Value {
    json!({
        "started_at_ms": turn.started_at_ms,
        "finished_at_ms": turn.finished_at_ms,
        "cancelled": turn.cancelled,
        "user": turn.user,
        "model": {
            "id": turn.model_id,
            "name": turn.model_name,
        },
        "context_tokens": turn.context_tokens,
        "max_output_tokens": turn.max_output_tokens,
        "error": turn.error.as_ref().map(|error| json!({
            "kind": error.kind,
            "detail": error.detail,
        })),
        "telemetry": turn.telemetry.map(|telemetry| json!({
            "elapsed_ms": telemetry.elapsed_ms,
            "prompt_tokens": telemetry.prompt_tokens,
            "generated_tokens": telemetry.generated_tokens,
        })),
        "model_calls": turn.model_calls.iter().map(|call| json!({
            "step": call.diagnostics.step,
            "finished_at_ms": call.finished_at_ms,
            "elapsed_ms": call.diagnostics.elapsed_ms,
            "prompt_tokens": call.diagnostics.prompt_tokens,
            "generated_tokens": call.diagnostics.generated_tokens,
            "raw_output": call.diagnostics.raw_output,
        })).collect::<Vec<_>>(),
    })
}

fn chat_item_export(item: &ChatItem) -> Value {
    match item {
        ChatItem::User(text) => json!({"type": "user", "content": text}),
        ChatItem::Assistant { content, streaming } => {
            json!({"type": "assistant", "content": content, "streaming": streaming})
        }
        ChatItem::Error(message) => json!({"type": "error", "message": message}),
        ChatItem::Telemetry(telemetry) => json!({
            "type": "telemetry",
            "elapsed_ms": telemetry.elapsed_ms,
            "prompt_tokens": telemetry.prompt_tokens,
            "generated_tokens": telemetry.generated_tokens,
        }),
        ChatItem::Tool {
            call_id,
            name,
            arguments,
            requires_confirmation,
            state,
            result,
            ..
        } => {
            let (state, ok) = match state {
                ToolState::Pending => ("pending", None),
                ToolState::Running => ("running", None),
                ToolState::Done { ok } => ("done", Some(*ok)),
                ToolState::Cancelled => ("cancelled", None),
            };
            let mut value = json!({
                "type": "tool_call",
                "call_id": call_id,
                "name": name,
                "arguments": arguments,
                "requires_confirmation": requires_confirmation,
                "state": state,
            });
            if let Some(ok) = ok {
                value["ok"] = json!(ok);
            }
            if let Some(result) = result {
                value["result"] = result.clone();
            }
            value
        }
    }
}

fn model_description(id: &str) -> String {
    match id {
        "qwen3.5-4b-q4_k_m" => t!("settings.ai.about.qwen_4b").to_string(),
        "qwen3.5-9b-q4_k_m" => t!("settings.ai.about.qwen_9b").to_string(),
        "qwen3.5-27b-q4_k_m" => t!("settings.ai.about.qwen_27b").to_string(),
        "qwen3.5-35b-a3b-q4_k_m" => t!("settings.ai.about.qwen_35b").to_string(),
        _ => String::new(),
    }
}

fn format_gigabytes(bytes: u64) -> String {
    let gigabytes = bytes as f64 / 1_000_000_000.0;
    let formatted = format!("{gigabytes:.1}");
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed} GB")
}

fn format_system_memory(bytes: u64) -> String {
    let gibibytes = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let rounded = gibibytes.round();
    if (gibibytes - rounded).abs() < 0.1 {
        format!("{rounded:.0} GB")
    } else {
        format!("{gibibytes:.1} GB")
    }
}

fn format_seconds(elapsed_ms: u64) -> String {
    format!("{:.1}", elapsed_ms as f64 / 1000.0)
}

fn format_count(value: usize) -> String {
    let text = value.to_string();
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    for (index, ch) in text.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn markdown_view(id: impl Into<ElementId>, source: impl Into<SharedString>) -> TextView {
    TextView::markdown(id, source)
        .selectable(true)
        // Model-authored Markdown must not load remote images: the app only
        // touches the network for a user-requested model download.
        .image_source(|_| {
            ImageSource::from(
                |_: &mut Window,
                 _: &mut App|
                 -> Option<Result<Arc<RenderImage>, ImageCacheError>> { None },
            )
        })
}

fn plain_text_html(text: &str) -> String {
    let mut html = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\n' => html.push_str("<br>"),
            '\r' => {}
            _ => html.push(ch),
        }
    }
    html
}

fn fenced_code(text: &str, language: &str) -> String {
    let mut longest = 0;
    let mut current = 0;
    for ch in text.chars() {
        if ch == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}{language}\n{text}\n{fence}")
}

fn format_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
    }
}

fn preview_value(value: &Value, max_chars: usize) -> String {
    truncate_preview(format_value(value), max_chars)
}

fn preview_arguments(value: &Value, max_chars: usize) -> String {
    let Value::Object(map) = value else {
        return preview_value(value, max_chars);
    };
    let text = map
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Value::String(text) => text.clone(),
                other => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
            };
            format!("{key}:\n{value}")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    truncate_preview(text, max_chars)
}

fn truncate_preview(text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text
    } else {
        let mut preview = text.chars().take(max_chars).collect::<String>();
        preview.push('…');
        preview
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use csvx_assistant::ModelCallDiagnostics;

    use super::{
        AssistantChatSnapshot, ChatItem, ChatMessage, ChatTrace, ErrorTrace, ModelCallTrace,
        ToolState, TurnTelemetry, TurnTrace, build_chat_export, export_chat_file_name, fenced_code,
        format_count, format_gigabytes, format_seconds, format_system_memory, format_value,
        load_assistant_chat_file, mention_candidates, mention_insertion, mention_span,
        model_description, new_chat_id, plain_text_html, remove_assistant_chat_file,
        save_assistant_chat_file,
    };

    #[test]
    fn every_catalogue_model_has_a_description() {
        for spec in csvx_assistant::MODELS {
            assert!(
                !model_description(spec.id).is_empty(),
                "missing description for {}",
                spec.id
            );
        }
    }

    #[test]
    fn tool_cards_start_collapsed_and_toggle() {
        let mut item = ChatItem::Tool {
            call_id: "call-1".into(),
            name: "execute_sql".into(),
            arguments: Value::Null,
            requires_confirmation: true,
            state: ToolState::Pending,
            result: None,
            expanded: false,
        };
        assert!(item.toggle_expanded());
        assert!(matches!(&item, ChatItem::Tool { expanded: true, .. }));
        assert!(item.toggle_expanded());
        assert!(matches!(
            &item,
            ChatItem::Tool {
                expanded: false,
                ..
            }
        ));
        assert!(!ChatItem::User("message".into()).toggle_expanded());
    }

    #[test]
    fn tool_results_are_rendered_in_full() {
        let rows = "x".repeat(5_000);
        let value = json!({"rows": rows});
        let text = format_value(&value);
        assert!(text.contains(&rows));
        assert_eq!(format_value(&json!("plain text")), "plain text");
    }

    #[test]
    fn code_fences_stay_intact_when_content_contains_backticks() {
        let markdown = fenced_code("```json\n{}\n```", "json");
        assert!(markdown.starts_with("````json\n"));
        assert!(markdown.ends_with("\n````"));
        assert!(markdown.contains("```json\n{}\n```"));

        let plain = fenced_code("{\"rows\": 1}", "json");
        assert!(plain.starts_with("```json\n"));
        assert!(plain.ends_with("\n```"));
    }

    #[test]
    fn plain_messages_escape_html_and_keep_line_breaks() {
        assert_eq!(
            plain_text_html("a <b> & \"c\"\nnext\r\nline"),
            "a &lt;b&gt; &amp; &quot;c&quot;<br>next<br>line"
        );
    }

    #[test]
    fn telemetry_values_are_compact() {
        assert_eq!(format_seconds(1_234), "1.2");
        assert_eq!(format_seconds(45), "0.0");
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(8_212), "8 212");
    }

    #[test]
    fn chat_history_export_contains_visible_and_model_history() {
        let messages = vec![
            ChatItem::User("Add a dashboard".into()),
            ChatItem::Assistant {
                content: "Done".into(),
                streaming: false,
            },
            ChatItem::Tool {
                call_id: "step0-call0".into(),
                name: "create_dashboard".into(),
                arguments: json!({"widgets": "[{\"kind\":\"chart\"}]"}),
                requires_confirmation: true,
                state: ToolState::Done { ok: false },
                result: Some(json!({"error": {"message": "bad widget"}})),
                expanded: false,
            },
            ChatItem::Telemetry(TurnTelemetry {
                elapsed_ms: 1234,
                prompt_tokens: 100,
                generated_tokens: 20,
            }),
            ChatItem::Error("failure".into()),
        ];
        let model_history = vec![
            ChatMessage::user("Add a dashboard"),
            ChatMessage::assistant("<tool_call><function=create_dashboard></function></tool_call>"),
        ];
        let trace = ChatTrace {
            system_prompt: Some("<tools>".into()),
            ..ChatTrace::default()
        };
        let export = build_chat_export(
            Some(("qwen", "Qwen")),
            16_384,
            2048,
            &messages,
            &model_history,
            &trace,
            42,
        );
        assert_eq!(export["version"], 2);
        assert_eq!(export["exported_at_ms"], 42);
        assert!(export["session_started_at_ms"].is_null());
        assert_eq!(export["model"]["id"], "qwen");
        assert_eq!(export["context_tokens"], 16_384);
        assert_eq!(export["system_prompt"], "<tools>");
        assert_eq!(export["messages"][0]["type"], "user");
        assert_eq!(export["messages"][1]["type"], "assistant");
        assert_eq!(export["messages"][2]["type"], "tool_call");
        assert_eq!(export["messages"][2]["state"], "done");
        assert_eq!(export["messages"][2]["ok"], false);
        assert_eq!(
            export["messages"][2]["result"]["error"]["message"],
            "bad widget"
        );
        assert_eq!(export["messages"][3]["prompt_tokens"], 100);
        assert_eq!(export["messages"][4]["type"], "error");
        assert_eq!(export["model_history"][0]["role"], "user");
        assert_eq!(export["model_history"][1]["role"], "assistant");
        assert_eq!(export["turns"], json!([]));
    }

    #[test]
    fn chat_history_export_captures_the_session_not_current_selection() {
        let messages = vec![
            ChatItem::User("Question".into()),
            ChatItem::Assistant {
                content: "Done".into(),
                streaming: false,
            },
        ];
        let trace = ChatTrace {
            session_started_at_ms: Some(1_000),
            system_prompt: Some("captured prompt".into()),
            turns: vec![TurnTrace {
                started_at_ms: 1_000,
                finished_at_ms: Some(5_000),
                cancelled: false,
                user: "Question".into(),
                model_id: "qwen3.5-9b-q4_k_m".into(),
                model_name: "Qwen3.5 9B · Q4_K_M".into(),
                context_tokens: 32_768,
                max_output_tokens: 4_096,
                model_calls: vec![ModelCallTrace {
                    finished_at_ms: 2_500,
                    diagnostics: ModelCallDiagnostics {
                        step: 0,
                        elapsed_ms: 1_500,
                        prompt_tokens: 7_000,
                        generated_tokens: 100,
                        raw_output: "<tool_call>raw</tool_call>".into(),
                    },
                }],
                error: Some(ErrorTrace {
                    kind: "tool_step_limit".into(),
                    detail: None,
                }),
                telemetry: Some(TurnTelemetry {
                    elapsed_ms: 4_000,
                    prompt_tokens: 7_000,
                    generated_tokens: 100,
                }),
            }],
        };
        let export = build_chat_export(
            Some(("current", "Current")),
            16_384,
            2048,
            &messages,
            &[],
            &trace,
            6_000,
        );
        assert_eq!(export["version"], 2);
        assert_eq!(export["session_started_at_ms"], 1_000);
        assert_eq!(export["model"]["id"], "qwen3.5-9b-q4_k_m");
        assert_eq!(export["context_tokens"], 32_768);
        assert_eq!(export["max_output_tokens"], 4_096);
        assert_eq!(export["system_prompt"], "captured prompt");
        assert_eq!(export["turns"][0]["started_at_ms"], 1_000);
        assert_eq!(export["turns"][0]["finished_at_ms"], 5_000);
        assert_eq!(export["turns"][0]["user"], "Question");
        assert_eq!(export["turns"][0]["model"]["name"], "Qwen3.5 9B · Q4_K_M");
        assert_eq!(export["turns"][0]["error"]["kind"], "tool_step_limit");
        assert_eq!(export["turns"][0]["telemetry"]["prompt_tokens"], 7_000);
        assert_eq!(export["turns"][0]["model_calls"][0]["step"], 0);
        assert_eq!(export["turns"][0]["model_calls"][0]["elapsed_ms"], 1_500);
        assert_eq!(
            export["turns"][0]["model_calls"][0]["raw_output"],
            "<tool_call>raw</tool_call>"
        );
    }

    #[test]
    fn mention_span_finds_an_at_query_at_the_cursor() {
        assert_eq!(mention_span("ask @ds", 7), Some((4..7, "ds".to_string())));
        assert_eq!(mention_span("@", 1), Some((0..1, String::new())));
        assert_eq!(
            mention_span("check (@sales title", 13),
            Some((7..13, "sales".to_string()))
        );
        assert_eq!(mention_span("email@example.com", 17), None);
        assert_eq!(mention_span("@ds sales", 9), None);
        assert_eq!(
            mention_span("@one @two", 4),
            Some((0..4, "one".to_string()))
        );
        let cyrillic = "Привет @вид";
        assert_eq!(
            mention_span(cyrillic, cyrillic.len()),
            Some((13..cyrillic.len(), "вид".to_string()))
        );
        assert_eq!(mention_span("@ds", 4), None);
    }

    #[test]
    fn mention_insertion_keeps_one_trailing_space() {
        assert_eq!(mention_insertion("ds_sales", None), "@ds_sales ");
        assert_eq!(mention_insertion("ds_sales", Some(' ')), "@ds_sales");
        assert_eq!(mention_insertion("widget_1", Some('\n')), "@widget_1");
        assert_eq!(mention_insertion("widget_1", Some('.')), "@widget_1 ");
    }

    fn mention_test_items() -> (
        Vec<csvx_engine::SavedTable>,
        Vec<crate::views::SavedView>,
        Vec<csvx_service::Dashboard>,
    ) {
        use crate::views::{SavedView, SavedViewKind};
        use csvx_engine::SavedTable;
        use csvx_service::{Dashboard, DashboardChart, DashboardWidget, DashboardWidgetKind};

        let tables = vec![
            SavedTable {
                name: "ds_sales".into(),
                title: "Sales".into(),
                description: String::new(),
            },
            SavedTable {
                name: "ds_other".into(),
                title: "Other".into(),
                description: String::new(),
            },
        ];
        let views = vec![
            SavedView {
                id: "view_1".into(),
                title: "Top regions".into(),
                kind: SavedViewKind::Dataset {
                    dataset: "ds_sales".into(),
                    columns: Vec::new(),
                    query: Default::default(),
                    analytics: None,
                },
            },
            SavedView {
                id: "sql_1".into(),
                title: "Big orders".into(),
                kind: SavedViewKind::Sql {
                    sql: "SELECT 1".into(),
                },
            },
        ];
        let dashboards = vec![Dashboard {
            id: "dash_1".into(),
            title: "Sales board".into(),
            dataset: "ds_sales".into(),
            columns: 2,
            filters: Vec::new(),
            widgets: vec![DashboardWidget {
                id: "widget_1".into(),
                kind: DashboardWidgetKind::Metric,
                title: "Revenue".into(),
                view: String::new(),
                analytics: None,
                measure: String::new(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: DashboardChart::default(),
                layout: None,
            }],
        }];
        (tables, views, dashboards)
    }

    #[test]
    fn mention_candidates_include_every_library_and_widget_id() {
        let (tables, views, dashboards) = mention_test_items();
        let all = mention_candidates(&tables, &views, &dashboards, "", 12);
        let ids: Vec<&str> = all.iter().map(|candidate| candidate.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "ds_sales", "widget_1", "view_1", "sql_1", "dash_1", "ds_other"
            ]
        );
        let limited = mention_candidates(&tables, &views, &dashboards, "", 2);
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].id, "ds_sales");
        assert_eq!(limited[1].id, "widget_1");
    }

    #[test]
    fn mention_candidates_filter_by_id_title_and_context() {
        let (tables, views, dashboards) = mention_test_items();
        let ids = |query: &str| {
            mention_candidates(&tables, &views, &dashboards, query, 12)
                .into_iter()
                .map(|candidate| candidate.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("widget"), ["widget_1"]);
        assert_eq!(ids("REVENUE"), ["widget_1"]);
        assert_eq!(ids("top"), ["view_1"]);
        assert_eq!(ids("ds_sales"), ["ds_sales", "view_1", "dash_1"]);
        assert_eq!(ids("board"), ["widget_1", "dash_1"]);
        assert!(ids("missing").is_empty());
    }

    fn tool_item(call_id: &str, state: ToolState) -> ChatItem {
        ChatItem::Tool {
            call_id: call_id.into(),
            name: "execute_sql".into(),
            arguments: json!({"sql": "SELECT 1"}),
            requires_confirmation: true,
            state,
            result: Some(json!({"rows": 1})),
            expanded: true,
        }
    }

    fn saved_chat_snapshot() -> AssistantChatSnapshot {
        AssistantChatSnapshot {
            chat_id: "chat_test".into(),
            messages: vec![
                ChatItem::User("Show sales".into()),
                tool_item("step0-call0", ToolState::Done { ok: true }),
                ChatItem::Assistant {
                    content: "Sales are ready.".into(),
                    streaming: false,
                },
                ChatItem::Telemetry(TurnTelemetry {
                    elapsed_ms: 1250,
                    prompt_tokens: 700,
                    generated_tokens: 30,
                }),
                ChatItem::Error("last error".into()),
            ],
            trace: ChatTrace {
                session_started_at_ms: Some(1_000),
                system_prompt: Some("captured prompt".into()),
                turns: vec![TurnTrace {
                    started_at_ms: 1_000,
                    finished_at_ms: Some(2_000),
                    cancelled: false,
                    user: "Show sales".into(),
                    model_id: "qwen3.5-4b-q4_k_m".into(),
                    model_name: "Qwen3.5 4B · Q4_K_M".into(),
                    context_tokens: 16_384,
                    max_output_tokens: 2048,
                    model_calls: vec![ModelCallTrace {
                        finished_at_ms: 1_500,
                        diagnostics: ModelCallDiagnostics {
                            step: 0,
                            elapsed_ms: 500,
                            prompt_tokens: 700,
                            generated_tokens: 30,
                            raw_output: "<raw>".into(),
                        },
                    }],
                    error: Some(ErrorTrace {
                        kind: "engine".into(),
                        detail: Some("boom".into()),
                    }),
                    telemetry: Some(TurnTelemetry {
                        elapsed_ms: 1250,
                        prompt_tokens: 700,
                        generated_tokens: 30,
                    }),
                }],
            },
            turns: vec![csvx_assistant::Turn {
                messages: vec![
                    ChatMessage::user("Show sales"),
                    ChatMessage::assistant("Sales are ready."),
                ],
            }],
        }
    }

    #[test]
    fn saved_chat_round_trips_messages_trace_and_model_history() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat.json");
        let snapshot = saved_chat_snapshot();
        save_assistant_chat_file(&path, &snapshot).expect("save");
        assert!(!dir.path().join("chat.json.tmp").exists());

        let loaded = load_assistant_chat_file(&path).expect("load");
        assert_eq!(loaded.chat_id, "chat_test");
        assert_eq!(loaded.turns, snapshot.turns);
        assert_eq!(loaded.trace.session_started_at_ms, Some(1_000));
        assert_eq!(
            loaded.trace.system_prompt.as_deref(),
            Some("captured prompt")
        );
        assert_eq!(loaded.trace.turns.len(), 1);
        let turn = &loaded.trace.turns[0];
        assert_eq!(turn.user, "Show sales");
        assert_eq!(turn.model_calls.len(), 1);
        assert_eq!(turn.model_calls[0].finished_at_ms, 1_500);
        assert_eq!(turn.model_calls[0].diagnostics.raw_output, "<raw>");
        assert_eq!(
            turn.error.as_ref().map(|error| error.kind.as_str()),
            Some("engine")
        );
        assert_eq!(turn.telemetry.expect("telemetry").elapsed_ms, 1250);

        assert_eq!(loaded.messages.len(), 5);
        assert!(matches!(&loaded.messages[0], ChatItem::User(text) if text == "Show sales"));
        assert!(matches!(
            &loaded.messages[1],
            ChatItem::Tool {
                call_id,
                requires_confirmation: true,
                state: ToolState::Done { ok: true },
                result: Some(Value::Object(_)),
                expanded: false,
                ..
            } if call_id == "step0-call0"
        ));
        assert!(matches!(
            &loaded.messages[2],
            ChatItem::Assistant {
                content,
                streaming: false
            } if content == "Sales are ready."
        ));
        assert!(matches!(
            &loaded.messages[3],
            ChatItem::Telemetry(telemetry)
                if telemetry.elapsed_ms == 1250
                    && telemetry.prompt_tokens == 700
                    && telemetry.generated_tokens == 30
        ));
        assert!(matches!(&loaded.messages[4], ChatItem::Error(message) if message == "last error"));
    }

    #[test]
    fn saved_chat_marks_interrupted_work_as_cancelled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat.json");
        let snapshot = AssistantChatSnapshot {
            chat_id: "chat_interrupted".into(),
            messages: vec![
                ChatItem::Assistant {
                    content: "partial".into(),
                    streaming: true,
                },
                tool_item("pending", ToolState::Pending),
                tool_item("running", ToolState::Running),
            ],
            trace: ChatTrace {
                session_started_at_ms: Some(1),
                system_prompt: None,
                turns: vec![TurnTrace {
                    started_at_ms: 1,
                    finished_at_ms: None,
                    cancelled: false,
                    user: "Question".into(),
                    model_id: "model".into(),
                    model_name: "Model".into(),
                    context_tokens: 16_384,
                    max_output_tokens: 2048,
                    model_calls: Vec::new(),
                    error: None,
                    telemetry: None,
                }],
            },
            turns: Vec::new(),
        };
        save_assistant_chat_file(&path, &snapshot).expect("save");
        let loaded = load_assistant_chat_file(&path).expect("load");
        assert!(matches!(
            &loaded.messages[0],
            ChatItem::Assistant {
                streaming: false,
                ..
            }
        ));
        assert!(matches!(
            &loaded.messages[1],
            ChatItem::Tool {
                state: ToolState::Cancelled,
                ..
            }
        ));
        assert!(matches!(
            &loaded.messages[2],
            ChatItem::Tool {
                state: ToolState::Cancelled,
                ..
            }
        ));
        assert!(loaded.trace.turns[0].cancelled);
    }

    #[test]
    fn missing_corrupt_and_newer_chat_files_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("chat.json");
        assert!(load_assistant_chat_file(&path).is_none());

        std::fs::write(&path, "not json").expect("write");
        assert!(load_assistant_chat_file(&path).is_none());

        std::fs::write(&path, r#"{"version": 99, "messages": []}"#).expect("write");
        assert!(load_assistant_chat_file(&path).is_none());

        // New fields default to an empty chat; an older file without the
        // version field still loads.
        std::fs::write(&path, "{}").expect("write");
        let loaded = load_assistant_chat_file(&path).expect("empty chat");
        assert!(!loaded.chat_id.is_empty());
        assert!(loaded.messages.is_empty());
        assert!(loaded.turns.is_empty());

        save_assistant_chat_file(&path, &saved_chat_snapshot()).expect("save");
        remove_assistant_chat_file(&path).expect("remove");
        assert!(!path.exists());
        remove_assistant_chat_file(&path).expect("remove missing");
    }

    #[test]
    fn chat_ids_are_unique_and_safe_in_export_names() {
        let first = new_chat_id(None);
        assert!(first.starts_with("chat_"));
        assert_ne!(new_chat_id(Some(&first)), first);
        assert_eq!(
            export_chat_file_name("chat_1765900000000"),
            "ask-ai-chat-chat_1765900000000.json"
        );
        assert_eq!(export_chat_file_name("a/b c"), "ask-ai-chat-a_b_c.json");
        assert_eq!(export_chat_file_name(""), "ask-ai-chat-chat.json");
    }

    #[test]
    fn model_sizes_and_device_memory_are_formatted_for_settings() {
        assert_eq!(format_gigabytes(5_680_522_464), "5.7 GB");
        assert_eq!(format_gigabytes(2_740_937_888), "2.7 GB");
        assert_eq!(format_gigabytes(7_500_000_000), "7.5 GB");
        assert_eq!(format_gigabytes(20_500_000_000), "20.5 GB");
        assert_eq!(format_gigabytes(24_000_000_000), "24 GB");
        assert_eq!(format_system_memory(16_u64 << 30), "16 GB");
        assert_eq!(format_system_memory(32_u64 << 30), "32 GB");
    }
}
