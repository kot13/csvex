use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use async_channel::Sender;
use serde_json::Value;

use crate::agent::{
    AgentConfig, AgentErrorKind, AgentEvent, Confirmation, ModelCallDiagnostics, RunControl, Turn,
    TurnTelemetry, run_turn,
};
use crate::engine::LlamaEngine;
use crate::prompt::ChatMessage;
use crate::tools::{ToolHost, all_tools};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Idle,
    LoadingModel,
    Generating,
    WaitingForConfirmation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantConfig {
    pub context_tokens: usize,
    pub max_output_tokens: usize,
}

#[derive(Debug, Clone)]
pub enum AssistantEvent {
    State(RunState),
    AssistantDelta {
        text: String,
    },
    AssistantComplete {
        content: String,
        has_tool_calls: bool,
    },
    ModelCall(ModelCallDiagnostics),
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
        requires_confirmation: bool,
    },
    ToolResult {
        call_id: String,
        name: String,
        result: Value,
        ok: bool,
    },
    TurnDone {
        cancelled: bool,
        telemetry: TurnTelemetry,
    },
    Error {
        kind: AssistantErrorKind,
        detail: Option<String>,
    },
    HistoryReset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssistantErrorKind {
    ContextTooLong,
    OutputLimitTooLarge,
    IncompleteToolCall,
    EmptyResponse,
    ToolStepLimit,
    Engine,
    ModelLoad,
}

impl AssistantErrorKind {
    /// Stable key used by the chat history export.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ContextTooLong => "context_too_long",
            Self::OutputLimitTooLarge => "output_limit_too_large",
            Self::IncompleteToolCall => "incomplete_tool_call",
            Self::EmptyResponse => "empty_response",
            Self::ToolStepLimit => "tool_step_limit",
            Self::Engine => "engine",
            Self::ModelLoad => "model_load",
        }
    }
}

enum Command {
    Run {
        model_path: PathBuf,
        context_tokens: usize,
        max_output_tokens: usize,
        user_message: String,
    },
    ResetHistory,
    RestoreHistory {
        turns: Vec<Turn>,
    },
    Shutdown,
}

struct WorkerControl {
    cancelled: AtomicBool,
    pending: Mutex<Option<(String, Confirmation)>>,
    ready: Condvar,
}

impl WorkerControl {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            pending: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    fn reset(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
        *self.pending.lock().expect("confirmation lock") = None;
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.ready.notify_all();
    }

    fn decide(&self, call_id: &str, decision: Confirmation) {
        *self.pending.lock().expect("confirmation lock") = Some((call_id.to_string(), decision));
        self.ready.notify_all();
    }
}

impl RunControl for WorkerControl {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn wait_for_confirmation(&self, call_id: &str) -> Confirmation {
        let mut pending = self.pending.lock().expect("confirmation lock");
        loop {
            if self.is_cancelled() {
                return Confirmation::Cancelled;
            }
            if let Some((id, decision)) = pending.take() {
                if id == call_id {
                    return decision;
                }
                *pending = Some((id, decision));
            }
            let (guard, _) = self
                .ready
                .wait_timeout(pending, Duration::from_millis(100))
                .expect("confirmation wait");
            pending = guard;
        }
    }
}

/// Handle to the local inference worker. The worker owns the loaded model and
/// full conversation history; the UI sends only user messages and control
/// signals.
pub struct LocalAssistant {
    commands: std::sync::mpsc::Sender<Command>,
    control: Arc<WorkerControl>,
    turns: Arc<Mutex<Vec<Turn>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LocalAssistant {
    pub fn new(host: Arc<dyn ToolHost>, events: Sender<AssistantEvent>) -> Self {
        let (commands, receiver) = std::sync::mpsc::channel::<Command>();
        let control = Arc::new(WorkerControl::new());
        let worker_control = control.clone();
        let turns = Arc::new(Mutex::new(Vec::new()));
        let worker_turns = turns.clone();
        let worker = thread::Builder::new()
            .name("csvx-local-ai".into())
            .spawn(move || worker_loop(receiver, host, events, worker_control, worker_turns))
            .expect("start Ask AI worker");
        Self {
            commands,
            control,
            turns,
            worker: Some(worker),
        }
    }

    pub fn run(
        &self,
        model_path: PathBuf,
        config: AssistantConfig,
        user_message: String,
    ) -> Result<(), String> {
        self.control.reset();
        self.commands
            .send(Command::Run {
                model_path,
                context_tokens: config.context_tokens,
                max_output_tokens: config.max_output_tokens,
                user_message,
            })
            .map_err(|_| "the Ask AI worker is not running".to_string())
    }

    pub fn reset_history(&self) -> Result<(), String> {
        self.commands
            .send(Command::ResetHistory)
            .map_err(|_| "the Ask AI worker is not running".to_string())
    }

    /// Replaces the model history, e.g. with a conversation restored from the
    /// Ask AI chat file. Must be called before a new turn is started.
    pub fn restore_history(&self, turns: Vec<Turn>) -> Result<(), String> {
        self.commands
            .send(Command::RestoreHistory { turns })
            .map_err(|_| "the Ask AI worker is not running".to_string())
    }

    pub fn stop(&self) {
        self.control.cancel();
    }

    /// Returns the messages currently kept as model history, after completed
    /// turns. It is used for the user-requested chat history export.
    pub fn history(&self) -> Vec<ChatMessage> {
        self.turns
            .lock()
            .expect("assistant history lock")
            .iter()
            .flat_map(|turn| turn.messages.iter().cloned())
            .collect()
    }

    /// Returns completed turns with their message grouping, for saving the
    /// conversation.
    pub fn turns(&self) -> Vec<Turn> {
        self.turns.lock().expect("assistant history lock").clone()
    }

    pub fn confirm(&self, call_id: &str, approved: bool) {
        self.control.decide(
            call_id,
            if approved {
                Confirmation::Approved
            } else {
                Confirmation::Rejected
            },
        );
    }

    /// Stop the worker, wait for any llama.cpp/Metal resources to be released,
    /// and join its thread. This must happen before the process exits: C++
    /// static destructors would otherwise free the global Metal registry while
    /// the worker is still using it. Calling it more than once is harmless.
    pub fn shutdown(&mut self) {
        self.control.cancel();
        let _ = self.commands.send(Command::Shutdown);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::warn!("Ask AI worker panicked during shutdown");
        }
    }
}

impl Drop for LocalAssistant {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    receiver: std::sync::mpsc::Receiver<Command>,
    host: Arc<dyn ToolHost>,
    events: Sender<AssistantEvent>,
    control: Arc<WorkerControl>,
    history: Arc<Mutex<Vec<Turn>>>,
) {
    let tools = all_tools();
    let mut turns: Vec<Turn> = Vec::new();
    let mut engine: Option<LlamaEngine> = None;
    let mut loaded_path: Option<PathBuf> = None;

    while let Ok(command) = receiver.recv() {
        match command {
            Command::ResetHistory => {
                turns.clear();
                publish_history(&history, &turns);
                send(&events, AssistantEvent::HistoryReset);
                send(&events, AssistantEvent::State(RunState::Idle));
            }
            Command::RestoreHistory { turns: restored } => {
                turns = restored;
                publish_history(&history, &turns);
            }
            Command::Shutdown => break,
            Command::Run {
                model_path,
                context_tokens,
                max_output_tokens,
                user_message,
            } => {
                if control.is_cancelled() {
                    send(
                        &events,
                        AssistantEvent::TurnDone {
                            cancelled: true,
                            telemetry: TurnTelemetry::default(),
                        },
                    );
                    send(&events, AssistantEvent::State(RunState::Idle));
                    continue;
                }
                let needs_load = loaded_path.as_ref() != Some(&model_path) || engine.is_none();
                if needs_load {
                    send(&events, AssistantEvent::State(RunState::LoadingModel));
                    match LlamaEngine::load(&model_path, context_tokens) {
                        Ok(loaded) => {
                            engine = Some(loaded);
                            loaded_path = Some(model_path.clone());
                        }
                        Err(error) => {
                            send(
                                &events,
                                AssistantEvent::Error {
                                    kind: AssistantErrorKind::ModelLoad,
                                    detail: Some(error.to_string()),
                                },
                            );
                            send(
                                &events,
                                AssistantEvent::TurnDone {
                                    cancelled: false,
                                    telemetry: TurnTelemetry::default(),
                                },
                            );
                            send(&events, AssistantEvent::State(RunState::Idle));
                            continue;
                        }
                    }
                }
                let Some(engine) = engine.as_mut() else {
                    continue;
                };
                engine.set_context_tokens(context_tokens);
                let config = AgentConfig {
                    max_output_tokens,
                    ..AgentConfig::default()
                };
                send(&events, AssistantEvent::State(RunState::Generating));
                turns.push(Turn {
                    messages: vec![ChatMessage::user(user_message)],
                });
                let mut emit = |event: AgentEvent| {
                    let state = match &event {
                        AgentEvent::ToolCall {
                            requires_confirmation: true,
                            ..
                        } => Some(RunState::WaitingForConfirmation),
                        AgentEvent::ToolResult { .. } => Some(RunState::Generating),
                        _ => None,
                    };
                    if let Some(state) = state {
                        send(&events, AssistantEvent::State(state));
                    }
                    send(&events, map_agent_event(event));
                };
                run_turn(
                    engine,
                    &tools,
                    host.as_ref(),
                    &mut turns,
                    &config,
                    control.as_ref(),
                    &mut emit,
                );
                publish_history(&history, &turns);
                send(&events, AssistantEvent::State(RunState::Idle));
            }
        }
    }
}

fn publish_history(history: &Mutex<Vec<Turn>>, turns: &[Turn]) {
    let mut guard = history.lock().expect("assistant history lock");
    *guard = turns.to_vec();
}

fn map_agent_event(event: AgentEvent) -> AssistantEvent {
    match event {
        AgentEvent::AssistantDelta { text } => AssistantEvent::AssistantDelta { text },
        AgentEvent::AssistantComplete {
            content,
            has_tool_calls,
        } => AssistantEvent::AssistantComplete {
            content,
            has_tool_calls,
        },
        AgentEvent::ModelCall(diagnostics) => AssistantEvent::ModelCall(diagnostics),
        AgentEvent::ToolCall {
            call_id,
            name,
            arguments,
            requires_confirmation,
        } => AssistantEvent::ToolCall {
            call_id,
            name,
            arguments,
            requires_confirmation,
        },
        AgentEvent::ToolResult {
            call_id,
            name,
            result,
            ok,
        } => AssistantEvent::ToolResult {
            call_id,
            name,
            result,
            ok,
        },
        AgentEvent::TurnDone {
            cancelled,
            telemetry,
        } => AssistantEvent::TurnDone {
            cancelled,
            telemetry,
        },
        AgentEvent::Error { kind, detail } => AssistantEvent::Error {
            kind: match kind {
                AgentErrorKind::ContextTooLong => AssistantErrorKind::ContextTooLong,
                AgentErrorKind::OutputLimitTooLarge => AssistantErrorKind::OutputLimitTooLarge,
                AgentErrorKind::IncompleteToolCall => AssistantErrorKind::IncompleteToolCall,
                AgentErrorKind::EmptyResponse => AssistantErrorKind::EmptyResponse,
                AgentErrorKind::ToolStepLimit => AssistantErrorKind::ToolStepLimit,
                AgentErrorKind::Engine => AssistantErrorKind::Engine,
            },
            detail,
        },
    }
}

fn send(events: &Sender<AssistantEvent>, event: AssistantEvent) {
    let _ = events.send_blocking(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_waits_for_the_matching_call_and_unblocks_on_cancel() {
        let control = Arc::new(WorkerControl::new());
        let waiter = {
            let control = control.clone();
            thread::spawn(move || control.wait_for_confirmation("call-1"))
        };
        thread::sleep(Duration::from_millis(10));
        control.decide("other", Confirmation::Rejected);
        assert!(!waiter.is_finished());
        control.decide("call-1", Confirmation::Approved);
        assert_eq!(waiter.join().unwrap(), Confirmation::Approved);

        let control = Arc::new(WorkerControl::new());
        let waiter = {
            let control = control.clone();
            thread::spawn(move || control.wait_for_confirmation("call-2"))
        };
        thread::sleep(Duration::from_millis(10));
        control.cancel();
        assert_eq!(waiter.join().unwrap(), Confirmation::Cancelled);
    }

    #[test]
    fn publishes_messages_from_completed_turns() {
        let history = Mutex::new(Vec::new());
        let turns = vec![Turn {
            messages: vec![
                ChatMessage::user("Question"),
                ChatMessage::assistant("Answer"),
            ],
        }];
        publish_history(&history, &turns);
        let published = history.lock().unwrap();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].messages.len(), 2);
        assert_eq!(published[0].messages[0], ChatMessage::user("Question"));
        assert_eq!(published[0].messages[1], ChatMessage::assistant("Answer"));
    }

    struct NoopHost;

    impl ToolHost for NoopHost {
        fn call(&self, _tool: &str, _args: &Value) -> Result<Value, crate::tools::ToolCallError> {
            Err(crate::tools::ToolCallError::new("unexpected tool call"))
        }
    }

    struct DropFlagHost(Arc<AtomicBool>);

    impl ToolHost for DropFlagHost {
        fn call(&self, _tool: &str, _args: &Value) -> Result<Value, crate::tools::ToolCallError> {
            Err(crate::tools::ToolCallError::new("unexpected tool call"))
        }
    }

    impl Drop for DropFlagHost {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn shutdown_waits_for_the_worker_and_releases_its_resources() {
        let released = Arc::new(AtomicBool::new(false));
        let (events, _receiver) = async_channel::unbounded();
        let mut assistant = LocalAssistant::new(Arc::new(DropFlagHost(released.clone())), events);

        assistant.shutdown();
        assert!(
            released.load(Ordering::SeqCst),
            "shutdown returned before the worker exited"
        );

        // A second shutdown, including the implicit one from Drop, is a no-op.
        assistant.shutdown();
        drop(assistant);
        assert!(released.load(Ordering::SeqCst));
    }

    #[test]
    fn dropping_the_assistant_also_joins_the_worker() {
        let released = Arc::new(AtomicBool::new(false));
        let (events, _receiver) = async_channel::unbounded();
        let assistant = LocalAssistant::new(Arc::new(DropFlagHost(released.clone())), events);

        drop(assistant);
        assert!(
            released.load(Ordering::SeqCst),
            "dropping LocalAssistant returned before the worker exited"
        );
    }

    #[test]
    fn restores_grouped_history_and_flattens_the_export() {
        let (events, _receiver) = async_channel::unbounded();
        let assistant = LocalAssistant::new(Arc::new(NoopHost), events);
        let turns = vec![
            Turn {
                messages: vec![
                    ChatMessage::user("Question"),
                    ChatMessage::assistant("Answer"),
                ],
            },
            Turn {
                messages: vec![ChatMessage::user("Follow-up")],
            },
        ];
        assistant.restore_history(turns.clone()).expect("restore");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while assistant.turns() != turns && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(assistant.turns(), turns);
        assert_eq!(
            assistant.history(),
            vec![
                ChatMessage::user("Question"),
                ChatMessage::assistant("Answer"),
                ChatMessage::user("Follow-up"),
            ]
        );
    }
}
