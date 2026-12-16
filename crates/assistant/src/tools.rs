use csvx_service::LocalToolHost;
use serde_json::{Value, json};

/// A tool exposed to the local model. This mirrors an MCP tool definition.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub read_only: bool,
}

pub type ToolCatalog = Vec<ToolSpec>;

/// Builds tool definitions from the exact catalogue the MCP server exposes.
/// There is one source of truth for names, descriptions and input schemas.
pub fn all_tools() -> ToolCatalog {
    csvx_mcp::tool_catalog()
        .into_iter()
        .map(|tool| ToolSpec {
            name: tool.name.to_string(),
            description: tool
                .description
                .map(|text| text.to_string())
                .unwrap_or_default(),
            parameters: Value::Object((*tool.input_schema).clone()),
            read_only: tool
                .annotations
                .and_then(|annotations| annotations.read_only_hint)
                .unwrap_or(false),
        })
        .collect()
}

/// Maps an MCP tool name to the IPC method that implements it. The local
/// assistant calls the same dispatcher as the MCP server.
pub fn ipc_method(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "list_datasets" => csvx_ipc::methods::DATASETS_LIST,
        "get_active_dataset" => csvx_ipc::methods::DATASETS_ACTIVE,
        "describe_dataset" => csvx_ipc::methods::DATASETS_DESCRIBE,
        "preview_rows" => csvx_ipc::methods::DATASETS_PREVIEW,
        "execute_sql" => csvx_ipc::methods::SQL_EXECUTE,
        "get_result" => csvx_ipc::methods::RESULTS_GET,
        "open_result_tab" => csvx_ipc::methods::RESULTS_OPEN_TAB,
        "export_csv" => csvx_ipc::methods::RESULTS_EXPORT,
        "release_result" => csvx_ipc::methods::RESULTS_RELEASE,
        "profile_column" => csvx_ipc::methods::DATASETS_PROFILE_COLUMN,
        "run_analysis" => csvx_ipc::methods::ANALYSIS_RUN,
        "list_saved_views" => csvx_ipc::methods::VIEWS_LIST,
        "get_saved_view" => csvx_ipc::methods::VIEWS_GET,
        "list_dashboards" => csvx_ipc::methods::DASHBOARDS_LIST,
        "get_dashboard" => csvx_ipc::methods::DASHBOARDS_GET,
        "get_dashboard_data" => csvx_ipc::methods::DASHBOARDS_DATA,
        "validate_dashboard" => csvx_ipc::methods::DASHBOARDS_VALIDATE,
        "get_active_dashboard" => csvx_ipc::methods::DASHBOARDS_ACTIVE,
        "open_dashboard" => csvx_ipc::methods::DASHBOARDS_OPEN,
        "duplicate_dashboard" => csvx_ipc::methods::DASHBOARDS_DUPLICATE,
        "create_dashboard" => csvx_ipc::methods::DASHBOARDS_CREATE,
        "update_dashboard" => csvx_ipc::methods::DASHBOARDS_UPDATE,
        "delete_dashboard" => csvx_ipc::methods::DASHBOARDS_DELETE,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallError {
    pub code: Option<i32>,
    pub message: String,
}

impl ToolCallError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }

    fn from_ipc(error: csvx_ipc::IpcError) -> Self {
        Self {
            code: Some(error.code),
            message: error.message,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "error": {
                "code": self.code.unwrap_or(-32603),
                "message": self.message,
            }
        })
    }
}

/// Executes a tool call through the GUI's IPC dispatcher and therefore through
/// the single `QueryService`. It never opens DuckDB or a socket itself.
pub trait ToolHost: Send + Sync {
    fn call(&self, tool: &str, args: &Value) -> Result<Value, ToolCallError>;
}

pub fn call_tool_via_ipc(
    host: &LocalToolHost,
    tool: &str,
    args: &Value,
) -> Result<Value, ToolCallError> {
    let method =
        ipc_method(tool).ok_or_else(|| ToolCallError::new(format!("unknown tool: {tool}")))?;
    let params = match tool {
        "get_active_dataset" | "get_active_dashboard" => json!({}),
        _ => args.clone(),
    };
    host.call(method, params).map_err(ToolCallError::from_ipc)
}

impl ToolHost for LocalToolHost {
    fn call(&self, tool: &str, args: &Value) -> Result<Value, ToolCallError> {
        call_tool_via_ipc(self, tool, args)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_mcp_tool_has_an_ipc_route() {
        let tools = all_tools();
        assert_eq!(tools.len(), 23);
        let mut names = HashSet::new();
        for tool in &tools {
            assert!(names.insert(tool.name.clone()));
            assert!(ipc_method(&tool.name).is_some(), "{}", tool.name);
            assert!(!tool.description.is_empty(), "{}", tool.name);
            assert_eq!(tool.parameters["type"], "object");
        }
        assert!(ipc_method("not_a_tool").is_none());
    }

    #[test]
    fn read_only_hints_keep_write_tools_behind_confirmation() {
        let tools = all_tools();
        let read_only = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap()
                .read_only
        };
        assert!(read_only("list_datasets"));
        assert!(read_only("describe_dataset"));
        assert!(read_only("get_dashboard_data"));
        assert!(!read_only("execute_sql"));
        assert!(!read_only("export_csv"));
        assert!(!read_only("delete_dashboard"));
    }

    #[test]
    fn tool_prompt_stays_reasonably_compact() {
        let prompt = crate::prompt::build_prompt(&[], &all_tools());
        eprintln!("local AI tool prompt: {} chars", prompt.len());
        // The default context is 16k tokens. Tool schemas are kept compact so
        // that the instruction block leaves room for conversation. This is a
        // character-based guard; the real limit is checked by the tokenizer.
        assert!(
            prompt.len() < 50_000,
            "tool prompt grew to {} chars",
            prompt.len()
        );
    }
}
