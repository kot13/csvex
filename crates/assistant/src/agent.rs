use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::engine::{ChatEngine, EngineError};
use crate::prompt::{ChatMessage, build_prompt};
use crate::stream::{StreamFilter, parse_output, render_tool_call, render_tool_response};
use crate::tools::{ToolHost, ToolSpec};

const TOKEN_SAFETY_MARGIN: usize = 32;
const MAX_TOOL_CALLS_PER_STEP: usize = 8;

#[derive(Debug, Clone)]
pub struct AgentConfig {
    /// Upper bound for one model response.
    pub max_output_tokens: usize,
    /// Maximum number of model calls that may request tools in one user turn.
    pub max_tool_steps: usize,
    /// Upper bound for one serialized tool result sent back to the model.
    pub max_tool_result_chars: usize,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_output_tokens: 2048,
            max_tool_steps: 8,
            max_tool_result_chars: 6000,
        }
    }
}

/// One user request and all model/tool messages produced while answering it.
/// Trimming the context drops whole completed turns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Turn {
    pub messages: Vec<ChatMessage>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnTelemetry {
    /// Active time spent producing the turn, excluding pauses while waiting
    /// for the user to approve a tool call.
    pub elapsed_ms: u64,
    /// Prompt tokens processed across all model calls in the turn.
    pub prompt_tokens: usize,
    /// Tokens emitted across all model calls in the turn.
    pub generated_tokens: usize,
}

impl TurnTelemetry {
    /// All prompt and generated tokens consumed by the turn.
    pub fn total_tokens(&self) -> usize {
        self.prompt_tokens.saturating_add(self.generated_tokens)
    }
}

/// One model response, kept for the user-requested chat history export.
/// It includes the raw output before reasoning and tool-call markup are
/// stripped, so a failed tool call can be inspected exactly as the model
/// produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCallDiagnostics {
    /// Zero-based step within the user turn.
    pub step: usize,
    /// Time spent generating the response, excluding tool confirmations.
    pub elapsed_ms: u64,
    pub prompt_tokens: usize,
    pub generated_tokens: usize,
    /// Unmodified model output, including `<think>` and tool-call markup.
    pub raw_output: String,
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    /// Visible assistant text, safe to append to the streaming bubble.
    AssistantDelta { text: String },
    /// The authoritative text of the completed assistant message.
    AssistantComplete {
        content: String,
        has_tool_calls: bool,
    },
    /// A model response finished. This is diagnostic data for the chat export,
    /// not visible chat content.
    ModelCall(ModelCallDiagnostics),
    /// A tool call is about to run. Non-read-only calls wait for the user.
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
        requires_confirmation: bool,
    },
    /// A tool call finished, failed, or was rejected by the user.
    ToolResult {
        call_id: String,
        name: String,
        result: Value,
        ok: bool,
    },
    /// The user turn is over. `cancelled` means the partial turn was dropped
    /// from model history.
    TurnDone {
        cancelled: bool,
        telemetry: TurnTelemetry,
    },
    /// A fatal error. The current turn is not kept in model history.
    Error {
        kind: AgentErrorKind,
        detail: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentErrorKind {
    ContextTooLong,
    OutputLimitTooLarge,
    IncompleteToolCall,
    EmptyResponse,
    ToolStepLimit,
    Engine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmation {
    Approved,
    Rejected,
    Cancelled,
}

/// The worker provides cancellation and the answer to a pending tool
/// confirmation while the agent loop is blocked.
pub trait RunControl: Send + Sync {
    fn is_cancelled(&self) -> bool;
    fn wait_for_confirmation(&self, call_id: &str) -> Confirmation;
}

#[derive(Clone, Copy)]
struct TurnClock {
    started: Instant,
    paused: Duration,
}

impl TurnClock {
    fn start() -> Self {
        Self {
            started: Instant::now(),
            paused: Duration::ZERO,
        }
    }

    fn pause_since(&mut self, since: Instant) {
        self.paused = self.paused.saturating_add(since.elapsed());
    }

    fn elapsed_ms(&self) -> u64 {
        self.started
            .elapsed()
            .saturating_sub(self.paused)
            .as_millis()
            .min(u128::from(u64::MAX)) as u64
    }
}

/// Runs one user turn against a local model and a tool host. History is kept
/// only for the current conversation and is trimmed by whole turns.
pub fn run_turn<E, H, C, F>(
    engine: &mut E,
    tools: &[ToolSpec],
    host: &H,
    turns: &mut Vec<Turn>,
    config: &AgentConfig,
    control: &C,
    emit: &mut F,
) where
    E: ChatEngine + ?Sized,
    H: ToolHost + ?Sized,
    C: RunControl + ?Sized,
    F: FnMut(AgentEvent),
{
    let mut clock = TurnClock::start();
    let mut telemetry = TurnTelemetry::default();
    for step in 0..=config.max_tool_steps {
        if control.is_cancelled() {
            cancel_turn(turns, emit, clock, telemetry);
            return;
        }
        let prompt = match prepare_prompt(engine, tools, turns, config) {
            Ok(prompt) => prompt,
            Err(kind) => {
                turns.pop();
                emit(AgentEvent::Error { kind, detail: None });
                finish_turn(emit, clock, telemetry, false);
                return;
            }
        };

        let mut filter = StreamFilter::new();
        let call_started = Instant::now();
        let generated = engine.generate(
            &prompt,
            config.max_output_tokens,
            &|| control.is_cancelled(),
            &mut |chunk| {
                let delta = filter.push(chunk);
                if !delta.is_empty() {
                    emit(AgentEvent::AssistantDelta { text: delta });
                }
            },
        );
        let (raw, model_call) = match generated {
            Ok(generated) => {
                telemetry.prompt_tokens = telemetry
                    .prompt_tokens
                    .saturating_add(generated.usage.prompt_tokens);
                telemetry.generated_tokens = telemetry
                    .generated_tokens
                    .saturating_add(generated.usage.generated_tokens);
                let model_call = ModelCallDiagnostics {
                    step,
                    elapsed_ms: u64::try_from(call_started.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                    prompt_tokens: generated.usage.prompt_tokens,
                    generated_tokens: generated.usage.generated_tokens,
                    raw_output: generated.text.clone(),
                };
                (generated.text, Some(model_call))
            }
            Err(EngineError::Cancelled) => {
                let tail = filter.finish(tools);
                if !tail.is_empty() {
                    emit(AgentEvent::AssistantDelta { text: tail });
                }
                cancel_turn(turns, emit, clock, telemetry);
                return;
            }
            Err(EngineError::Failed(message)) => {
                turns.pop();
                emit(AgentEvent::Error {
                    kind: AgentErrorKind::Engine,
                    detail: Some(message),
                });
                finish_turn(emit, clock, telemetry, false);
                return;
            }
        };
        let tail = filter.finish(tools);
        if !tail.is_empty() {
            emit(AgentEvent::AssistantDelta { text: tail });
        }
        let parsed = parse_output(&raw, tools);
        let malformed_call = raw.contains("<tool_call>") && parsed.tool_calls.is_empty();
        let mut assistant_content = parsed.text.clone();
        if !parsed.tool_calls.is_empty() {
            for call in &parsed.tool_calls {
                if !assistant_content.is_empty() {
                    assistant_content.push('\n');
                }
                assistant_content.push_str(&render_tool_call(&call.name, &call.arguments));
            }
        }
        if let Some(turn) = turns.last_mut()
            && !assistant_content.is_empty()
        {
            turn.messages
                .push(ChatMessage::assistant(assistant_content));
        }
        emit(AgentEvent::AssistantComplete {
            content: parsed.text.clone(),
            has_tool_calls: !parsed.tool_calls.is_empty(),
        });
        if let Some(model_call) = model_call {
            emit(AgentEvent::ModelCall(model_call));
        }
        if malformed_call {
            turns.pop();
            emit(AgentEvent::Error {
                kind: AgentErrorKind::IncompleteToolCall,
                detail: None,
            });
            finish_turn(emit, clock, telemetry, false);
            return;
        }
        if parsed.tool_calls.is_empty() {
            if parsed.text.is_empty() {
                turns.pop();
                emit(AgentEvent::Error {
                    kind: AgentErrorKind::EmptyResponse,
                    detail: None,
                });
                finish_turn(emit, clock, telemetry, false);
            } else {
                finish_turn(emit, clock, telemetry, false);
            }
            return;
        }
        if step == config.max_tool_steps {
            turns.pop();
            emit(AgentEvent::Error {
                kind: AgentErrorKind::ToolStepLimit,
                detail: None,
            });
            finish_turn(emit, clock, telemetry, false);
            return;
        }

        let call_count = parsed.tool_calls.len();
        let mut responses = Vec::with_capacity(call_count);
        for (index, call) in parsed.tool_calls.iter().enumerate() {
            if index >= MAX_TOOL_CALLS_PER_STEP {
                responses.push(json!({
                    "error": "Too many tool calls in one model response."
                }));
                continue;
            }
            let call_id = format!("step{step}-call{index}");
            let tool = tools.iter().find(|tool| tool.name == call.name);
            let requires_confirmation = tool.is_none_or(|tool| !tool.read_only);
            emit(AgentEvent::ToolCall {
                call_id: call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                requires_confirmation,
            });
            if control.is_cancelled() {
                cancel_turn(turns, emit, clock, telemetry);
                return;
            }
            if requires_confirmation {
                let wait_started = Instant::now();
                let decision = control.wait_for_confirmation(&call_id);
                clock.pause_since(wait_started);
                match decision {
                    Confirmation::Approved => {}
                    Confirmation::Rejected => {
                        let result =
                            crate::tools::ToolCallError::new("The user rejected this tool call.")
                                .to_json();
                        emit(AgentEvent::ToolResult {
                            call_id,
                            name: call.name.clone(),
                            result: result.clone(),
                            ok: false,
                        });
                        responses.push(result);
                        continue;
                    }
                    Confirmation::Cancelled => {
                        cancel_turn(turns, emit, clock, telemetry);
                        return;
                    }
                }
            }
            let result = match host.call(&call.name, &call.arguments) {
                Ok(result) => {
                    // The chat should show the complete result. Only the copy
                    // sent back to the model is capped to protect the context.
                    let model_result = limit_result(result.clone(), config.max_tool_result_chars);
                    emit(AgentEvent::ToolResult {
                        call_id,
                        name: call.name.clone(),
                        result,
                        ok: true,
                    });
                    model_result
                }
                Err(error) => {
                    let result = error.to_json();
                    emit(AgentEvent::ToolResult {
                        call_id,
                        name: call.name.clone(),
                        result: result.clone(),
                        ok: false,
                    });
                    result
                }
            };
            responses.push(result);
        }

        let tool_response = responses
            .iter()
            .map(render_tool_response)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(turn) = turns.last_mut() {
            turn.messages.push(ChatMessage::user(tool_response));
        }
    }
}

fn finish_turn<F>(emit: &mut F, clock: TurnClock, telemetry: TurnTelemetry, cancelled: bool)
where
    F: FnMut(AgentEvent),
{
    emit(AgentEvent::TurnDone {
        cancelled,
        telemetry: TurnTelemetry {
            elapsed_ms: clock.elapsed_ms(),
            ..telemetry
        },
    });
}

fn cancel_turn<F>(turns: &mut Vec<Turn>, emit: &mut F, clock: TurnClock, telemetry: TurnTelemetry)
where
    F: FnMut(AgentEvent),
{
    turns.pop();
    finish_turn(emit, clock, telemetry, true);
}

fn prepare_prompt<E: ChatEngine + ?Sized>(
    engine: &E,
    tools: &[ToolSpec],
    turns: &[Turn],
    config: &AgentConfig,
) -> Result<String, AgentErrorKind> {
    let context = engine.context_tokens();
    let budget = context
        .checked_sub(config.max_output_tokens + TOKEN_SAFETY_MARGIN)
        .ok_or(AgentErrorKind::OutputLimitTooLarge)?;
    let mut skip = 0;
    loop {
        let history = turns
            .iter()
            .skip(skip)
            .flat_map(|turn| turn.messages.iter().cloned())
            .collect::<Vec<_>>();
        let prompt = build_prompt(&history, tools);
        let tokens = engine.tokenize_len(&prompt);
        if tokens <= budget {
            return Ok(prompt);
        }
        if turns.len().saturating_sub(skip) <= 1 {
            return Err(AgentErrorKind::ContextTooLong);
        }
        skip += 1;
    }
}

fn limit_result(result: Value, max_chars: usize) -> Value {
    let serialized = result.to_string();
    if serialized.chars().count() <= max_chars {
        return result;
    }
    let preview = serialized.chars().take(max_chars).collect::<String>();
    json!({
        "truncated": true,
        "preview": preview,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use super::*;
    use crate::engine::{Generation, GenerationUsage};
    use crate::tools::ToolCallError;

    struct FakeEngine {
        outputs: Mutex<Vec<Result<String, EngineError>>>,
        context: usize,
    }

    impl FakeEngine {
        fn new(outputs: Vec<Result<String, EngineError>>) -> Self {
            Self {
                outputs: Mutex::new(outputs),
                context: 8192,
            }
        }
    }

    impl ChatEngine for FakeEngine {
        fn context_tokens(&self) -> usize {
            self.context
        }

        fn tokenize_len(&self, prompt: &str) -> usize {
            prompt.chars().count() / 4
        }

        fn generate(
            &mut self,
            _prompt: &str,
            _max_tokens: usize,
            _cancelled: &dyn Fn() -> bool,
            on_token: &mut dyn FnMut(&str),
        ) -> Result<Generation, EngineError> {
            let output = self.outputs.lock().unwrap().remove(0);
            match output {
                Ok(text) => {
                    on_token(&text);
                    Ok(Generation {
                        text,
                        usage: GenerationUsage {
                            prompt_tokens: 128,
                            generated_tokens: 32,
                        },
                    })
                }
                Err(EngineError::Cancelled) => {
                    on_token("partial");
                    Err(EngineError::Cancelled)
                }
                Err(error) => Err(error),
            }
        }
    }

    #[derive(Default)]
    struct FakeHost {
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl ToolHost for FakeHost {
        fn call(&self, tool: &str, args: &Value) -> Result<Value, ToolCallError> {
            self.calls
                .lock()
                .unwrap()
                .push((tool.to_string(), args.clone()));
            if tool == "fails" {
                return Err(ToolCallError::new("nope"));
            }
            if tool == "large" {
                return Ok(json!({"rows": "x".repeat(7_000)}));
            }
            Ok(json!({"rows": 2}))
        }
    }

    struct FakeControl {
        cancelled: AtomicBool,
        decisions: Mutex<Vec<Confirmation>>,
    }

    impl Default for FakeControl {
        fn default() -> Self {
            Self {
                cancelled: AtomicBool::new(false),
                decisions: Mutex::new(Vec::new()),
            }
        }
    }

    impl RunControl for FakeControl {
        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::Relaxed)
        }

        fn wait_for_confirmation(&self, _call_id: &str) -> Confirmation {
            self.decisions.lock().unwrap().remove(0)
        }
    }

    fn spec(name: &str, read_only: bool) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: name.into(),
            parameters: json!({"type": "object", "properties": {}}),
            read_only,
        }
    }

    fn run(
        engine: &mut FakeEngine,
        host: &FakeHost,
        control: &FakeControl,
        tools: &[ToolSpec],
    ) -> (Vec<AgentEvent>, Vec<Turn>) {
        let mut events = Vec::new();
        let mut turns = vec![Turn {
            messages: vec![ChatMessage::user("question")],
        }];
        run_turn(
            engine,
            tools,
            host,
            &mut turns,
            &AgentConfig::default(),
            control,
            &mut |event| events.push(event),
        );
        (events, turns)
    }

    #[test]
    fn read_only_tool_runs_without_confirmation_and_model_finishes() {
        let mut engine = FakeEngine::new(vec![
            Ok("<tool_call>\n<function=count>\n</function>\n</tool_call>".into()),
            Ok("There are two rows.".into()),
        ]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("count", true)];
        let (events, turns) = run(&mut engine, &host, &control, &tools);
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCall {
                requires_confirmation: false,
                ..
            }
        )));
        assert_eq!(host.calls.lock().unwrap().len(), 1);
        assert_eq!(turns.len(), 1);
        assert!(
            turns[0]
                .messages
                .iter()
                .any(|message| { message.content.contains("<tool_response>") })
        );
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnDone {
                cancelled: false,
                ..
            })
        ));
    }

    #[test]
    fn turn_telemetry_sums_model_calls() {
        let mut engine = FakeEngine::new(vec![
            Ok("<tool_call>\n<function=count>\n</function>\n</tool_call>".into()),
            Ok("There are two rows.".into()),
        ]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("count", true)];
        let (events, _) = run(&mut engine, &host, &control, &tools);
        let telemetry = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::TurnDone { telemetry, .. } => Some(*telemetry),
                _ => None,
            })
            .expect("turn telemetry");
        assert_eq!(telemetry.prompt_tokens, 256);
        assert_eq!(telemetry.generated_tokens, 64);
        assert_eq!(telemetry.total_tokens(), 320);
    }

    #[test]
    fn model_call_diagnostics_keep_raw_output_and_usage() {
        let first = "<tool_call>\n<function=count>\n</function>\n</tool_call>";
        let mut engine = FakeEngine::new(vec![Ok(first.into()), Ok("There are two rows.".into())]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("count", true)];
        let (events, _) = run(&mut engine, &host, &control, &tools);
        let calls = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ModelCall(diagnostics) => Some(diagnostics),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].step, 0);
        assert_eq!(calls[0].prompt_tokens, 128);
        assert_eq!(calls[0].generated_tokens, 32);
        assert_eq!(calls[0].raw_output, first);
        assert_eq!(calls[1].step, 1);
        assert_eq!(calls[1].raw_output, "There are two rows.");
    }

    #[test]
    fn tool_step_limit_still_reports_the_discarded_model_call() {
        let raw = "<tool_call>\n<function=count>\n</function>\n</tool_call>";
        let mut engine = FakeEngine::new(vec![Ok(raw.into())]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("count", true)];
        let mut events = Vec::new();
        let mut turns = vec![Turn {
            messages: vec![ChatMessage::user("question")],
        }];
        run_turn(
            &mut engine,
            &tools,
            &host,
            &mut turns,
            &AgentConfig {
                max_tool_steps: 0,
                ..AgentConfig::default()
            },
            &control,
            &mut |event| events.push(event),
        );
        assert!(turns.is_empty());
        assert!(events.iter().any(
            |event| matches!(event, AgentEvent::ModelCall(diagnostics) if diagnostics.raw_output == raw)
        ));
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::Error {
                kind: AgentErrorKind::ToolStepLimit,
                ..
            }
        )));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolCall { .. }))
        );
    }

    #[test]
    fn write_tool_waits_and_rejection_is_reported_to_the_model() {
        let mut engine = FakeEngine::new(vec![
            Ok("<tool_call>\n<function=write>\n<parameter=sql>\nDROP TABLE x\n</parameter>\n</function>\n</tool_call>".into()),
            Ok("I did not run it.".into()),
        ]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        control
            .decisions
            .lock()
            .unwrap()
            .push(Confirmation::Rejected);
        let tools = vec![spec("write", false)];
        let (events, turns) = run(&mut engine, &host, &control, &tools);
        assert!(host.calls.lock().unwrap().is_empty());
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolResult { ok: false, .. }))
        );
        assert!(turns[0].messages.iter().any(|message| {
            message
                .content
                .contains("The user rejected this tool call.")
        }));
    }

    #[test]
    fn cancellation_drops_the_partial_turn() {
        let mut engine = FakeEngine::new(vec![Err(EngineError::Cancelled)]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("count", true)];
        let (events, turns) = run(&mut engine, &host, &control, &tools);
        assert!(turns.is_empty());
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnDone {
                cancelled: true,
                ..
            })
        ));
    }

    #[test]
    fn tool_errors_are_returned_to_the_model() {
        let mut engine = FakeEngine::new(vec![
            Ok("<tool_call>\n<function=fails>\n</function>\n</tool_call>".into()),
            Ok("The tool failed.".into()),
        ]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("fails", true)];
        let (events, turns) = run(&mut engine, &host, &control, &tools);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::ToolResult { ok: false, .. }))
        );
        assert!(
            turns[0]
                .messages
                .iter()
                .any(|message| { message.content.contains("nope") })
        );
    }

    #[test]
    fn full_tool_result_is_emitted_while_model_context_is_capped() {
        let mut engine = FakeEngine::new(vec![
            Ok("<tool_call>\n<function=large>\n</function>\n</tool_call>".into()),
            Ok("Done.".into()),
        ]);
        let host = FakeHost::default();
        let control = FakeControl::default();
        let tools = vec![spec("large", true)];
        let (events, turns) = run(&mut engine, &host, &control, &tools);

        let result = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::ToolResult {
                    name,
                    result,
                    ok: true,
                    ..
                } if name == "large" => Some(result),
                _ => None,
            })
            .expect("tool result event");
        assert_eq!(
            result["rows"].as_str().map(str::len),
            Some(7_000),
            "the chat event must carry the complete tool result"
        );
        assert!(
            turns[0]
                .messages
                .iter()
                .any(|message| message.content.contains("\"truncated\":true")),
            "the model response must still be capped"
        );
    }

    #[test]
    fn context_trimming_drops_whole_old_turns() {
        let engine = FakeEngine::new(Vec::new());
        let old = "old".repeat(10_000);
        let recent = "recent".repeat(1_500);
        let turns = vec![
            Turn {
                messages: vec![ChatMessage::user(old.clone())],
            },
            Turn {
                messages: vec![ChatMessage::user(recent.clone())],
            },
            Turn {
                messages: vec![ChatMessage::user("current question")],
            },
        ];
        let prompt = prepare_prompt(
            &engine,
            &[],
            &turns,
            &AgentConfig {
                max_output_tokens: 10,
                ..AgentConfig::default()
            },
        )
        .expect("trimmed prompt");
        assert!(!prompt.contains(&old));
        assert!(prompt.contains(&recent));
        assert!(prompt.contains("current question"));
    }

    #[test]
    fn impossible_context_reports_the_specific_error() {
        let engine = FakeEngine::new(Vec::new());
        let turns = vec![Turn {
            messages: vec![ChatMessage::user("x".repeat(40_000))],
        }];
        let error = prepare_prompt(&engine, &[], &turns, &AgentConfig::default())
            .expect_err("context is too small");
        assert_eq!(error, AgentErrorKind::ContextTooLong);

        let error = prepare_prompt(
            &engine,
            &[],
            &[Turn {
                messages: vec![ChatMessage::user("question")],
            }],
            &AgentConfig {
                max_output_tokens: 9_000,
                ..AgentConfig::default()
            },
        )
        .expect_err("output limit is too large");
        assert_eq!(error, AgentErrorKind::OutputLimitTooLarge);
    }
}
