use std::sync::Arc;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;

use rmcp::handler::server::skill_catalog::SkillCatalog;
use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, GetSkillRequestParams, GetSkillResult, Implementation,
    ListResourcesResult, ListSkillsResult, PaginatedRequestParams,
    ReadResourceDirectoryRequestParams, ReadResourceDirectoryResult, ReadResourceRequestParams,
    ReadResourceResponse, ResourceContents, ServerCapabilities, ServerConfig,
};
use rmcp::schemars::JsonSchema;
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{ClientError, IpcClient};
use crate::skills;

#[derive(Clone)]
pub struct CsvExplorerMcp {
    client: Arc<IpcClient>,
    skills: Option<Arc<SkillCatalog>>,
    tool_router: ToolRouter<Self>,
}

impl CsvExplorerMcp {
    pub fn new(client: Arc<IpcClient>, skills: Option<Arc<SkillCatalog>>) -> Self {
        Self {
            client,
            skills,
            tool_router: Self::tool_router(),
        }
    }

    async fn call(
        &self,
        method: &str,
        params: &impl serde::Serialize,
    ) -> Result<Value, ClientError> {
        let params = serde_json::to_value(params).expect("IPC params serialize");
        self.client.call(method, params).await
    }

    fn success(value: Value, text: String) -> CallToolResult {
        let mut result = CallToolResult::structured(value);
        result.content = vec![ContentBlock::text(text)];
        result
    }

    fn failure(error: ClientError) -> CallToolResult {
        let code = error.code();
        let message = error.to_string();
        let hint = error.hint();
        let value = json!({
            "error": {
                "code": code,
                "message": message,
                "hint": hint,
            }
        });
        let mut result = CallToolResult::structured_error(value);
        result.content = vec![ContentBlock::text(format!("{message} {hint}"))];
        result
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListDatasetsArgs {
    /// Maximum number of datasets to return (1-200).
    #[serde(default)]
    limit: Option<usize>,
    /// Opaque cursor from a previous list_datasets call.
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DescribeDatasetArgs {
    /// Dataset id from list_datasets.
    dataset_id: String,
    /// Include per-column statistics. Defaults to true; can be expensive on large datasets.
    #[serde(default)]
    include_stats: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ProfileColumnArgs {
    /// Dataset or result id from list_datasets or get_active_dataset.
    dataset_id: String,
    /// Exact column name from the dataset schema.
    column: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RunAnalysisArgs {
    /// Dataset or result id from list_datasets or get_active_dataset.
    dataset_id: String,
    /// Analysis definition. You can reuse the analytics field from get_active_dataset or get_saved_view.
    query: AnalysisQueryArgs,
}

// Match the engine's serialized AnalyticsQuery without linking its crate into MCP.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnalysisQueryArgs {
    /// Up to 32 grouping columns. Supply at least one grouping column or aggregate.
    #[serde(default)]
    #[schemars(length(max = 32))]
    group_by: Vec<String>,
    /// Up to 32 aggregates. With no grouping columns, returns a single aggregate row.
    #[serde(default)]
    #[schemars(length(max = 32))]
    aggregates: Vec<AggregateArgs>,
    /// Filters and quick search applied before grouping. Omit for the entire dataset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<AnalysisSourceArgs>,
    /// Sort the analysis by a grouping column or aggregate alias.
    #[serde(default)]
    sort: Option<AnalysisSortArgs>,
    /// Maximum output rows. Defaults to 1,000.
    #[serde(default)]
    #[schemars(range(min = 1, max = 100000))]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AggregateArgs {
    function: AggregateFunction,
    /// Required except for count. Omit or leave empty for COUNT(*).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    column: Option<String>,
    /// Output column name. Omit to derive it from the function and input column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AggregateFunction {
    Count,
    CountDistinct,
    Sum,
    Avg,
    Min,
    Max,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnalysisSourceArgs {
    #[serde(default)]
    filters: Vec<AnalysisFilterArgs>,
    /// Case-insensitive quick search across dataset columns.
    #[serde(default)]
    search: String,
    /// Grid sort, accepted for compatibility with saved queries. Use query.sort to order groups.
    #[serde(default)]
    sort: Option<AnalysisSortArgs>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnalysisFilterArgs {
    /// Exact column name. An empty name applies a contains filter across columns.
    column: String,
    op: AnalysisFilterOp,
    /// Filter value as text. Use an empty string for is_null and is_not_null.
    value: String,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum AnalysisFilterOp {
    Eq,
    NotEq,
    Gt,
    Gte,
    Lt,
    Lte,
    Contains,
    StartsWith,
    EndsWith,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnalysisSortArgs {
    column: String,
    #[serde(default)]
    descending: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ListSavedViewsArgs {
    /// Zero-based offset. Use next_offset from the previous page.
    #[serde(default)]
    offset: Option<usize>,
    /// Views per page (1–200). Defaults to 50.
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetSavedViewArgs {
    /// View id returned by list_saved_views.
    view_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PreviewRowsArgs {
    /// Dataset id from list_datasets.
    dataset_id: String,
    /// Zero-based row offset.
    #[serde(default)]
    offset: Option<u64>,
    /// Rows to return (1-200). Defaults to 20.
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ExecuteSqlArgs {
    /// One DuckDB SQL statement. SELECT/WITH by default; writes need the app setting.
    sql: String,
    /// Reject the result if materialization exceeds this many rows. Defaults to 10,000,000.
    #[serde(default)]
    max_rows: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GetResultArgs {
    /// Result id returned by execute_sql or run_analysis.
    result_id: String,
    /// Zero-based row offset.
    #[serde(default)]
    offset: Option<u64>,
    /// Rows to return (1-200). Defaults to 20.
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct OpenResultTabArgs {
    /// Result id returned by execute_sql or run_analysis.
    result_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ExportCsvArgs {
    /// Dataset or result id to export.
    dataset_id: String,
    /// Optional CSV file name; the app writes into its export folder and never overwrites.
    #[serde(default)]
    file_name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReleaseResultArgs {
    /// Result id to release from memory.
    result_id: String,
}

#[tool_router]
impl CsvExplorerMcp {
    #[tool(
        description = "List datasets available in the running CSV Explorer: saved CSV imports and in-memory SQL results. Call this before other tools; never guess dataset ids.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_datasets(
        &self,
        Parameters(args): Parameters<ListDatasetsArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::ListDatasetsParams {
            limit: args.limit,
            cursor: args.cursor,
        };
        match self.call(csvx_ipc::methods::DATASETS_LIST, &params).await {
            Ok(value) => {
                let count = value["datasets"]
                    .as_array()
                    .map(|items| items.len())
                    .unwrap_or(0);
                let total = value["total"].as_u64().unwrap_or(count as u64);
                Self::success(value, format!("Listed {count} of {total} datasets."))
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Return the active dataset tab: id, schema, row counts, filters, quick search, sort, analysis definition, and SQL for the current slice. Call this when the user says 'this tab', 'current view', or 'this slice'.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn get_active_dataset(&self) -> CallToolResult {
        match self
            .call(csvx_ipc::methods::DATASETS_ACTIVE, &json!({}))
            .await
        {
            Ok(value) => {
                if value["active"].is_null() {
                    return Self::success(
                        value,
                        "No dataset tab is active. Call list_datasets to choose one.".into(),
                    );
                }
                let active = &value["active"];
                let id = active["dataset_id"]
                    .as_str()
                    .unwrap_or("dataset")
                    .to_string();
                let kind = active["kind"].as_str().unwrap_or("dataset").to_string();
                let rows = active["row_count"].as_u64().unwrap_or(0);
                let filtered = active["filtered_rows"].as_u64().unwrap_or(rows);
                let filters = active["filters"].as_array().map_or(0, Vec::len);
                Self::success(
                    value,
                    format!("Active {kind} {id}: {filtered} of {rows} rows, {filters} filters."),
                )
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Describe a dataset by id: columns, DuckDB types, exact row count, and per-column statistics. Use before writing SQL; statistics can be expensive on very large datasets.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn describe_dataset(
        &self,
        Parameters(args): Parameters<DescribeDatasetArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::DescribeDatasetParams {
            dataset_id: args.dataset_id,
            include_stats: args.include_stats,
        };
        match self
            .call(csvx_ipc::methods::DATASETS_DESCRIBE, &params)
            .await
        {
            Ok(value) => {
                let title = value["title"]
                    .as_str()
                    .unwrap_or(&params.dataset_id)
                    .to_string();
                let rows = value["row_count"].as_u64().unwrap_or(0);
                let columns = value["columns"]
                    .as_array()
                    .map(|items| items.len())
                    .unwrap_or(0);
                Self::success(
                    value,
                    format!("Dataset {title}: {rows} rows, {columns} columns."),
                )
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Profile a single column over its entire dataset or result. Returns exact null and non-null counts, up to 10 frequent values including NULL, and a histogram for numeric columns. Can scan large datasets.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn profile_column(
        &self,
        Parameters(args): Parameters<ProfileColumnArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::ProfileColumnParams {
            dataset_id: args.dataset_id,
            column: args.column,
        };
        match self
            .call(csvx_ipc::methods::DATASETS_PROFILE_COLUMN, &params)
            .await
        {
            Ok(value) => {
                let rows = value["rows"].as_u64().unwrap_or(0);
                let nulls = value["nulls"].as_u64().unwrap_or(0);
                Self::success(
                    value,
                    format!("Profiled {}: {rows} rows, {nulls} NULLs.", params.column),
                )
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Group and aggregate a dataset with the same structured query as the Analysis panel. Applies source filters and quick search before grouping. Creates a temporary result and returns its id, SQL, metadata and sample. If limit_reached is true, the result may have omitted groups. Use get_result or open_result_tab with the result id.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn run_analysis(&self, Parameters(args): Parameters<RunAnalysisArgs>) -> CallToolResult {
        let params = csvx_ipc::RunAnalysisParams {
            dataset_id: args.dataset_id,
            query: args.query,
        };
        match self.call(csvx_ipc::methods::ANALYSIS_RUN, &params).await {
            Ok(value) => {
                let result = value["result_id"].as_str().unwrap_or_default();
                let rows = value["row_count"].as_u64().unwrap_or(0);
                let limit = if value["limit_reached"].as_bool() == Some(true) {
                    " (at the requested row limit)"
                } else {
                    ""
                };
                let summary = format!("Analysis {result}: {rows} rows{limit}.");
                Self::success(value, summary)
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "List saved dataset views and named SQL queries from the CSV Explorer library. Returns view ids and titles. Use get_saved_view for a definition.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn list_saved_views(
        &self,
        Parameters(args): Parameters<ListSavedViewsArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::ListSavedViewsParams {
            offset: args.offset,
            limit: args.limit,
        };
        match self.call(csvx_ipc::methods::VIEWS_LIST, &params).await {
            Ok(value) => {
                let count = value["views"].as_array().map_or(0, Vec::len);
                let total = value["total"].as_u64().unwrap_or(count as u64);
                Self::success(
                    value,
                    format!("Listed {count} of {total} saved views and queries."),
                )
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Read a saved view by id. Dataset views return selected columns, filters, search, sort and any analysis definition. Named SQL queries return their stored SQL text. This tool only reads the definition.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn get_saved_view(
        &self,
        Parameters(args): Parameters<GetSavedViewArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::GetSavedViewParams {
            view_id: args.view_id,
        };
        match self.call(csvx_ipc::methods::VIEWS_GET, &params).await {
            Ok(value) => Self::success(value, format!("Read saved view {}.", params.view_id)),
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Return a small page of rows from a dataset. Default 20, maximum 200. Use for spot checks, not for paging through a large dataset.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn preview_rows(&self, Parameters(args): Parameters<PreviewRowsArgs>) -> CallToolResult {
        let params = csvx_ipc::PreviewRowsParams {
            dataset_id: args.dataset_id,
            offset: args.offset,
            limit: args.limit,
        };
        match self
            .call(csvx_ipc::methods::DATASETS_PREVIEW, &params)
            .await
        {
            Ok(value) => {
                let rows = value["rows"]
                    .as_array()
                    .map(|items| items.len())
                    .unwrap_or(0);
                let total = value["row_count"].as_u64().unwrap_or(0);
                Self::success(value, format!("Returned {rows} of {total} rows."))
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Run one analytical DuckDB SQL statement. SELECT/WITH results are materialized inside the app and returned as a result_id with metadata and a 20-row sample; the full result is never sent to the model. Use get_result for more rows and export_csv for the full file.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        )
    )]
    async fn execute_sql(&self, Parameters(args): Parameters<ExecuteSqlArgs>) -> CallToolResult {
        let params = csvx_ipc::ExecuteSqlParams {
            sql: args.sql,
            max_rows: args.max_rows,
        };
        match self.call(csvx_ipc::methods::SQL_EXECUTE, &params).await {
            Ok(value) => {
                let result_id = value["result_id"].as_str().unwrap_or("none").to_string();
                let rows = value["row_count"].as_u64().unwrap_or(0);
                let elapsed = value["elapsed_ms"].as_u64().unwrap_or(0);
                let truncated = value["truncated"].as_bool().unwrap_or(false);
                Self::success(
                    value,
                    format!(
                        "Result {result_id}: {rows} rows in {elapsed} ms{}.",
                        if truncated { " (truncated)" } else { "" }
                    ),
                )
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Get metadata and a page of a previously executed result by result_id. Use offset/limit; maximum 200 rows.",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn get_result(&self, Parameters(args): Parameters<GetResultArgs>) -> CallToolResult {
        let params = csvx_ipc::GetResultParams {
            result_id: args.result_id,
            offset: args.offset,
            limit: args.limit,
        };
        match self.call(csvx_ipc::methods::RESULTS_GET, &params).await {
            Ok(value) => {
                let rows = value["rows"]
                    .as_array()
                    .map(|items| items.len())
                    .unwrap_or(0);
                let total = value["row_count"].as_u64().unwrap_or(0);
                let result_id = value["result_id"].as_str().unwrap_or("result").to_string();
                Self::success(
                    value,
                    format!("Result {result_id}: returned {rows} of {total} rows."),
                )
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Open a result in a new dataset tab in the CSV Explorer GUI and focus it, so the user can inspect, filter, sort, and export it.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn open_result_tab(
        &self,
        Parameters(args): Parameters<OpenResultTabArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::OpenResultTabParams {
            result_id: args.result_id,
        };
        match self
            .call(csvx_ipc::methods::RESULTS_OPEN_TAB, &params)
            .await
        {
            Ok(value) => {
                let title = value["tab_title"].as_str().unwrap_or("result").to_string();
                Self::success(value, format!("Opened result tab {title}."))
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Export a dataset or result to a CSV file in the user's export folder. Returns the absolute path, row count, and byte size. Prefer this over sending large results through chat.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        )
    )]
    async fn export_csv(&self, Parameters(args): Parameters<ExportCsvArgs>) -> CallToolResult {
        let params = csvx_ipc::ExportCsvParams {
            dataset_id: args.dataset_id,
            file_name: args.file_name,
        };
        match self.call(csvx_ipc::methods::RESULTS_EXPORT, &params).await {
            Ok(value) => {
                let rows = value["rows"].as_u64().unwrap_or(0);
                let path = value["path"]
                    .as_str()
                    .unwrap_or("the export folder")
                    .to_string();
                Self::success(value, format!("Exported {rows} rows to {path}."))
            }
            Err(error) => Self::failure(error),
        }
    }

    #[tool(
        description = "Release an in-memory result when it is no longer needed. Results are also evicted automatically; a result open in a tab is protected until the tab closes.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn release_result(
        &self,
        Parameters(args): Parameters<ReleaseResultArgs>,
    ) -> CallToolResult {
        let params = csvx_ipc::ReleaseResultParams {
            result_id: args.result_id,
        };
        match self.call(csvx_ipc::methods::RESULTS_RELEASE, &params).await {
            Ok(value) => {
                let result_id = value["result_id"].as_str().unwrap_or("result").to_string();
                Self::success(value, format!("Released result {result_id}."))
            }
            Err(error) => Self::failure(error),
        }
    }
}

/// `.sql` is not a MIME type known to the SDK catalog, so it arrives as a
/// base64 blob. Agents read text more reliably; decode it and serve as text.
fn textify_sql(mut result: rmcp::model::ReadResourceResult) -> rmcp::model::ReadResourceResult {
    for content in &mut result.contents {
        if let ResourceContents::BlobResourceContents { uri, blob, .. } = content
            && uri.ends_with(".sql")
            && let Ok(bytes) = BASE64_STANDARD.decode(blob)
            && let Ok(text) = String::from_utf8(bytes)
        {
            *content = ResourceContents::text(text, uri.clone())
                .with_mime_type("text/plain; charset=utf-8");
        }
    }
    result
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for CsvExplorerMcp {
    fn get_info(&self) -> ServerConfig {
        let capabilities = if self.skills.is_some() {
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_skills_with_directory_read()
                .build()
        } else {
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build()
        };
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "csv-explorer",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(skills::instructions(self.skills.is_some()))
    }

    async fn list_skills(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListSkillsResult, McpError> {
        Ok(self
            .skills
            .as_ref()
            .map(|skills| skills.list_skills())
            .unwrap_or_else(|| ListSkillsResult::with_all_items(Vec::new())))
    }

    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetSkillResult, McpError> {
        match &self.skills {
            Some(skills) => skills.get_skill(&request.uri),
            None => Err(McpError::invalid_params(
                "skills are not available in this process",
                None,
            )),
        }
    }

    async fn read_resource_directory(
        &self,
        request: ReadResourceDirectoryRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceDirectoryResult, McpError> {
        match &self.skills {
            Some(skills) => skills.read_resource_directory(&request.uri),
            None => Err(McpError::invalid_params(
                "skills are not available in this process",
                None,
            )),
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(
            self.skills
                .as_ref()
                .map(|skills| skills.resources())
                .unwrap_or_default(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        if let Some(skills) = &self.skills
            && let Some(result) = skills.read_resource(&request.uri)
        {
            return Ok(textify_sql(result).into());
        }
        Err(McpError::resource_not_found(request.uri, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_thirteen_tools_and_resources() {
        let server = CsvExplorerMcp::new(Arc::new(IpcClient::new()), None);
        let names = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>();
        for expected in [
            "get_active_dataset",
            "list_datasets",
            "describe_dataset",
            "profile_column",
            "run_analysis",
            "list_saved_views",
            "get_saved_view",
            "preview_rows",
            "execute_sql",
            "get_result",
            "open_result_tab",
            "export_csv",
            "release_result",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "missing {expected}"
            );
        }
        assert_eq!(names.len(), 13);

        let info = server.get_info();
        assert!(info.capabilities.tools.is_some());
        assert!(info.capabilities.resources.is_some());
        assert!(!info.capabilities.supports_skills());
    }

    #[test]
    fn analysis_arguments_preserve_scope_and_allow_an_optional_count_column() {
        let args: RunAnalysisArgs = serde_json::from_value(json!({
            "dataset_id": "ds_orders",
            "query": {
                "group_by": ["region"],
                "aggregates": [{"function": "count"}],
                "source": {"search": "wholesale"},
                "sort": {"column": "count", "descending": true}
            }
        }))
        .expect("analysis arguments");
        let params = csvx_ipc::RunAnalysisParams {
            dataset_id: args.dataset_id,
            query: args.query,
        };
        let value = serde_json::to_value(params).expect("wire parameters");
        assert_eq!(value["query"]["source"]["search"], "wholesale");
        assert_eq!(value["query"]["aggregates"], json!([{"function": "count"}]));
        assert_eq!(value["query"]["sort"]["descending"], true);
    }
}
