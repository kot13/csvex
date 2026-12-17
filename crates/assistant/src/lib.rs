//! Local LLM assistant shared by the desktop app.
//!
//! The assistant runs llama.cpp in-process, downloads models only from an
//! explicit user action in Settings, and talks to the same [`csvx_service::QueryService`]
//! as the user interface and MCP through the IPC request dispatcher.

mod agent;
mod catalog;
mod engine;
mod hardware;
mod prompt;
mod store;
mod stream;
mod tools;
mod worker;

pub use agent::{
    AgentConfig, AgentErrorKind, AgentEvent, Confirmation, ModelCallDiagnostics, RunControl, Turn,
    TurnTelemetry,
};
pub use catalog::{
    MODELS, ModelSpec, custom_model_memory_bytes, fits_memory, model, recommended_model,
};
pub use engine::{ChatEngine, EngineError, Generation, GenerationUsage, LlamaEngine};
pub use hardware::total_memory_bytes;
pub use prompt::{ChatMessage, Role, build_prompt, system_prompt};
pub use store::{
    DownloadError, ModelFileError, ModelFileInfo, ModelStore, download_model,
    inspect_custom_model_file,
};
pub use stream::{
    ParsedOutput, ParsedToolCall, StreamFilter, parse_output, render_tool_call,
    render_tool_response,
};
pub use tools::{
    ToolCallError, ToolCatalog, ToolHost, ToolSpec, all_tools, call_tool_via_ipc, ipc_method,
};
pub use worker::{AssistantConfig, AssistantErrorKind, AssistantEvent, LocalAssistant, RunState};
