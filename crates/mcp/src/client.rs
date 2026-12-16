use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use csvx_ipc::transport::{AsyncStream, connect_async};
use csvx_ipc::{
    HelloParams, HelloResult, IpcError, MAX_FRAME_BYTES, PROTOCOL_VERSION, Request, Response,
    methods,
};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf, split};
use tokio::sync::Mutex;

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("Cannot connect to CSV Explorer MCP socket at {endpoint:?}: {source}")]
    Connect {
        endpoint: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("Timed out connecting to CSV Explorer MCP socket at {endpoint:?}")]
    ConnectTimeout { endpoint: PathBuf },
    #[error("Timed out waiting for CSV Explorer to respond to the IPC handshake at {endpoint:?}")]
    HandshakeTimeout { endpoint: PathBuf },
    #[error("IPC protocol error: {0}")]
    Protocol(String),
    #[error("CSV Explorer error {code}: {message}")]
    Ipc { code: i32, message: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

impl ClientError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Connect { .. } | Self::ConnectTimeout { .. } | Self::HandshakeTimeout { .. } => {
                "app_unavailable"
            }
            Self::Protocol(_) => "protocol_mismatch",
            Self::Ipc { code, .. } => match *code {
                csvx_ipc::codes::MCP_DISABLED => "mcp_disabled",
                csvx_ipc::codes::PROTOCOL_MISMATCH => "protocol_mismatch",
                csvx_ipc::codes::DATASET_NOT_FOUND => "dataset_not_found",
                csvx_ipc::codes::RESULT_NOT_FOUND => "result_not_found",
                csvx_ipc::codes::VIEW_NOT_FOUND => "view_not_found",
                csvx_ipc::codes::DASHBOARD_NOT_FOUND => "dashboard_not_found",
                csvx_ipc::codes::DASHBOARD_WRITE_NOT_ALLOWED => "dashboard_write_not_allowed",
                csvx_ipc::codes::RESULT_TOO_LARGE => "result_too_large",
                csvx_ipc::codes::EXPORT_DENIED | csvx_ipc::codes::EXPORT_FAILED => "export_failed",
                csvx_ipc::codes::QUERY_CANCELLED => "query_cancelled",
                csvx_ipc::codes::QUERY_FAILED => "query_failed",
                csvx_ipc::codes::TAB_UNAVAILABLE => "tab_unavailable",
                csvx_ipc::codes::RESULT_STORE_FULL => "result_store_full",
                csvx_ipc::codes::SQL_NOT_ALLOWED => "sql_not_allowed",
                csvx_ipc::codes::RESULT_IN_USE => "result_in_use",
                csvx_ipc::codes::INVALID_PARAMS => "invalid_params",
                _ => "ipc_error",
            },
            Self::Io(_) | Self::Json(_) => "ipc_error",
        }
    }

    pub(crate) fn connection_reason(&self) -> Option<&'static str> {
        match self {
            Self::Connect { source, .. } => Some(match source.kind() {
                ErrorKind::NotFound => "socket_missing",
                ErrorKind::PermissionDenied => "permission_denied",
                ErrorKind::ConnectionRefused => "connection_refused",
                _ => "connect_failed",
            }),
            Self::ConnectTimeout { .. } => Some("connect_timeout"),
            Self::HandshakeTimeout { .. } => Some("handshake_timeout"),
            _ => None,
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Self::Connect { source, .. } => match source.kind() {
                ErrorKind::NotFound => {
                    "Open the intended CSV Explorer workspace and check the MCP status in Settings."
                }
                ErrorKind::PermissionDenied => {
                    "Check that the MCP host has permission to connect to the local IPC endpoint."
                }
                ErrorKind::ConnectionRefused => {
                    "Check the MCP status in CSV Explorer. If the socket is left over from a previous run, restart the app."
                }
                _ => "Check the socket path and the MCP status in CSV Explorer.",
            },
            Self::ConnectTimeout { .. } | Self::HandshakeTimeout { .. } => {
                "Check whether CSV Explorer is responsive, then retry."
            }
            Self::Protocol(_)
            | Self::Ipc {
                code: csvx_ipc::codes::PROTOCOL_MISMATCH,
                ..
            } => "Restart the MCP client using the launcher from the open CSV Explorer build.",
            Self::Ipc {
                code: csvx_ipc::codes::DATASET_NOT_FOUND,
                ..
            } => "Call list_datasets and use a current dataset_id.",
            Self::Ipc {
                code: csvx_ipc::codes::RESULT_NOT_FOUND,
                ..
            } => "The result expired or was released. Run the query again.",
            Self::Ipc {
                code: csvx_ipc::codes::VIEW_NOT_FOUND,
                ..
            } => "Call list_saved_views and use a current view_id.",
            Self::Ipc {
                code: csvx_ipc::codes::DASHBOARD_NOT_FOUND,
                ..
            } => "Call list_dashboards and use a current dashboard_id.",
            Self::Ipc {
                code: csvx_ipc::codes::DASHBOARD_WRITE_NOT_ALLOWED,
                ..
            } => "Enable dashboard writes in Settings → MCP.",
            Self::Ipc {
                code: csvx_ipc::codes::RESULT_TOO_LARGE,
                ..
            } => "Aggregate or add LIMIT; the oversized result was discarded.",
            Self::Ipc {
                code: csvx_ipc::codes::SQL_NOT_ALLOWED,
                ..
            } => "Only read-only SQL is enabled. The user can enable writes in Settings → MCP.",
            Self::Ipc {
                code: csvx_ipc::codes::RESULT_IN_USE,
                ..
            } => "Close the result tab or keep the result for later.",
            Self::Ipc {
                code: csvx_ipc::codes::RESULT_STORE_FULL,
                ..
            } => "Close a result tab or release an old result, then retry.",
            Self::Ipc {
                code: csvx_ipc::codes::INVALID_PARAMS,
                ..
            } => {
                "Correct the indicated fields. Use describe_dataset for columns and validate_dashboard to preview dashboard changes."
            }
            Self::Ipc {
                code: csvx_ipc::codes::QUERY_FAILED,
                ..
            } => "Check the query, column names and types against describe_dataset.",
            _ => "Retry the call; if it persists, check the CSV Explorer MCP status.",
        }
    }
}

impl From<IpcError> for ClientError {
    fn from(value: IpcError) -> Self {
        Self::Ipc {
            code: value.code,
            message: value.message,
        }
    }
}

struct Connection {
    reader: BufReader<ReadHalf<AsyncStream>>,
    writer: WriteHalf<AsyncStream>,
    next_id: u64,
}

impl Connection {
    async fn connect(endpoint: &Path) -> Result<Self, ClientError> {
        let stream = tokio::time::timeout(CONNECTION_TIMEOUT, connect_async(endpoint))
            .await
            .map_err(|_| ClientError::ConnectTimeout {
                endpoint: endpoint.to_owned(),
            })?
            .map_err(|source| ClientError::Connect {
                endpoint: endpoint.to_owned(),
                source,
            })?;
        let (read, write) = split(stream);
        let mut connection = Self {
            reader: BufReader::new(read),
            writer: write,
            next_id: 0,
        };
        let hello = tokio::time::timeout(
            CONNECTION_TIMEOUT,
            connection.request(
                methods::HELLO,
                serde_json::to_value(HelloParams {
                    protocol: PROTOCOL_VERSION,
                    client: "csv-explorer-mcp".into(),
                    pid: Some(std::process::id()),
                })?,
            ),
        )
        .await
        .map_err(|_| ClientError::HandshakeTimeout {
            endpoint: endpoint.to_owned(),
        })??;
        let hello: HelloResult = serde_json::from_value(hello)?;
        if hello.protocol != PROTOCOL_VERSION {
            return Err(ClientError::Protocol(format!(
                "app speaks IPC protocol {}, expected {PROTOCOL_VERSION}",
                hello.protocol
            )));
        }
        Ok(connection)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let request = Request::new(id, method, params);
        let mut line = serde_json::to_vec(&request)?;
        if line.len() > MAX_FRAME_BYTES {
            return Err(ClientError::Protocol("request frame is too large".into()));
        }
        line.push(b'\n');
        self.writer.write_all(&line).await?;
        self.writer.flush().await?;

        let mut response = String::new();
        let read = self.reader.read_line(&mut response).await?;
        if read == 0 {
            return Err(ClientError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "CSV Explorer closed the IPC connection",
            )));
        }
        if response.len() > MAX_FRAME_BYTES {
            return Err(ClientError::Protocol("response frame is too large".into()));
        }
        let response: Response = serde_json::from_str(&response)?;
        if response.id != id {
            return Err(ClientError::Protocol(format!(
                "response id {} does not match request id {id}",
                response.id
            )));
        }
        if let Some(error) = response.error {
            return Err(error.into());
        }
        response
            .result
            .ok_or_else(|| ClientError::Protocol("empty IPC response".into()))
    }
}

pub struct IpcClient {
    connection: Mutex<Option<Connection>>,
    endpoint: PathBuf,
}

impl IpcClient {
    pub fn new() -> Self {
        Self::with_endpoint(csvx_ipc::endpoint_path(&csvx_ipc::data_dir()))
    }

    /// Explicit endpoint for tests and diagnostics.
    pub fn with_endpoint(endpoint: PathBuf) -> Self {
        Self {
            connection: Mutex::new(None),
            endpoint,
        }
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, ClientError> {
        let mut guard = self.connection.lock().await;
        if guard.is_none() {
            *guard = Some(Connection::connect(&self.endpoint).await?);
        }
        let connection = guard.as_mut().expect("connection");
        match connection.request(method, params).await {
            Ok(value) => Ok(value),
            Err(error) => {
                if matches!(
                    error,
                    ClientError::Io(_) | ClientError::Json(_) | ClientError::Protocol(_)
                ) {
                    *guard = None;
                }
                Err(error)
            }
        }
    }
}

impl Default for IpcClient {
    fn default() -> Self {
        Self::new()
    }
}
