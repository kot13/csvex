use std::collections::HashMap;
use std::io::BufReader;
use std::net::Shutdown;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use csvx_engine::{AnalyticsQuery, EngineError, ResultTable};
use csvx_ipc::{
    DescribeDatasetParams, ExecuteSqlParams, ExportCsvParams, GetResultParams, GetSavedViewParams,
    HelloParams, HelloResult, IpcError, Limits, ListDatasetsParams, ListSavedViewsParams,
    OpenResultTabParams, PROTOCOL_VERSION, PreviewRowsParams, ProfileColumnParams,
    ReleaseResultParams, Request, Response, RunAnalysisParams, codes, methods,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ActiveDatasetContext, ColumnDetail, MAX_CELL_CHARS, QueryService, ResultSource,
    SavedViewDetails, SavedViewPage, ServiceError, SqlOutcome,
};

const MAX_CONNECTIONS: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabInfo {
    pub result_id: String,
    pub opened: bool,
    pub tab_title: String,
}

/// Runs on a background thread and requests actions or snapshots from the GUI.
pub trait TabHost: Send + Sync {
    fn open_result(
        &self,
        result_id: &str,
        table: Arc<ResultTable>,
        title: String,
    ) -> Result<TabInfo, ServiceError>;

    /// Snapshot of the dataset tab the user is looking at, if any.
    fn active_dataset(&self) -> Result<Option<ActiveDatasetContext>, ServiceError>;

    fn list_saved_views(&self, offset: usize, limit: usize) -> Result<SavedViewPage, ServiceError>;

    fn get_saved_view(&self, view_id: &str) -> Result<SavedViewDetails, ServiceError>;
}

#[derive(Serialize)]
struct ColumnProfileResponse {
    #[serde(flatten)]
    profile: ColumnDetail,
    values_truncated: bool,
}

impl From<ColumnDetail> for ColumnProfileResponse {
    fn from(mut profile: ColumnDetail) -> Self {
        let mut values_truncated = false;
        for value in profile
            .top_values
            .iter_mut()
            .filter_map(|row| row.value.as_mut())
        {
            if let Some((end, _)) = value.char_indices().nth(MAX_CELL_CHARS) {
                value.truncate(end);
                values_truncated = true;
            }
        }
        Self {
            profile,
            values_truncated,
        }
    }
}

#[derive(Serialize)]
struct AnalysisResponse {
    #[serde(flatten)]
    outcome: SqlOutcome,
    limit: u32,
    limit_reached: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum IpcStartError {
    #[error("another CSV Explorer instance owns the MCP socket")]
    AlreadyRunning,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub struct IpcServer {
    endpoint: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    connections: Arc<Mutex<HashMap<u64, UnixStream>>>,
}

impl IpcServer {
    pub fn start(
        query: Arc<QueryService>,
        host: Arc<dyn TabHost>,
        endpoint: PathBuf,
    ) -> Result<Self, IpcStartError> {
        let socket_dir = csvx_ipc::socket_dir(&endpoint);
        csvx_ipc::ensure_socket_dir(&socket_dir)?;

        if endpoint.exists() {
            if UnixStream::connect(&endpoint).is_ok() {
                return Err(IpcStartError::AlreadyRunning);
            }
            std::fs::remove_file(&endpoint)?;
        }

        let listener = UnixListener::bind(&endpoint)?;
        csvx_ipc::restrict_socket(&endpoint)?;
        let stop = Arc::new(AtomicBool::new(false));
        let connections = Arc::new(Mutex::new(HashMap::new()));
        let next_id = Arc::new(AtomicU64::new(1));

        let thread = {
            let stop = stop.clone();
            let connections = connections.clone();
            let next_id = next_id.clone();
            thread::Builder::new()
                .name("csvx-ipc".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(stream) = stream else {
                            continue;
                        };
                        if connections.lock().expect("ipc connections").len() >= MAX_CONNECTIONS {
                            continue;
                        }
                        if !peer_is_current_user(&stream) {
                            tracing::warn!("rejected MCP IPC connection from another user");
                            continue;
                        }
                        let Ok(clone) = stream.try_clone() else {
                            continue;
                        };
                        let id = next_id.fetch_add(1, Ordering::Relaxed);
                        connections
                            .lock()
                            .expect("ipc connections")
                            .insert(id, clone);
                        let query = query.clone();
                        let host = host.clone();
                        let stop = stop.clone();
                        let connections = connections.clone();
                        let _ = thread::Builder::new().name("csvx-ipc-client".into()).spawn(
                            move || {
                                handle_connection(id, stream, query, host, stop, connections);
                            },
                        );
                    }
                })
                .map_err(IpcStartError::Io)?
        };

        Ok(Self {
            endpoint,
            stop,
            thread: Some(thread),
            connections,
        })
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept loop.
        let _ = UnixStream::connect(&self.endpoint);
        for connection in self.connections.lock().expect("ipc connections").values() {
            let _ = connection.shutdown(Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_connection(
    id: u64,
    stream: UnixStream,
    query: Arc<QueryService>,
    host: Arc<dyn TabHost>,
    stop: Arc<AtomicBool>,
    connections: Arc<Mutex<HashMap<u64, UnixStream>>>,
) {
    let Ok(reader_stream) = stream.try_clone() else {
        connections.lock().expect("ipc connections").remove(&id);
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut writer = stream;

    while !stop.load(Ordering::SeqCst) {
        let frame = match csvx_ipc::read_frame(&mut reader) {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(error) => {
                tracing::debug!("MCP IPC frame error: {error}");
                break;
            }
        };
        let request = match serde_json::from_value::<Request>(frame) {
            Ok(request) => request,
            Err(error) => {
                let response = Response::err(
                    0,
                    IpcError::new(codes::INVALID_REQUEST, format!("invalid request: {error}")),
                );
                let _ = csvx_ipc::write_frame(&mut writer, &response);
                continue;
            }
        };
        let response = handle_request(&query, &host, request);
        if csvx_ipc::write_frame(&mut writer, &response).is_err() {
            break;
        }
    }

    connections.lock().expect("ipc connections").remove(&id);
}

fn handle_request(query: &QueryService, host: &Arc<dyn TabHost>, request: Request) -> Response {
    let id = request.id;
    match request.method.as_str() {
        methods::HELLO => {
            let params = match decode::<HelloParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            if params.protocol != PROTOCOL_VERSION {
                return Response::err(
                    id,
                    IpcError::new(
                        codes::PROTOCOL_MISMATCH,
                        format!(
                            "unsupported IPC protocol {}; expected {PROTOCOL_VERSION}",
                            params.protocol
                        ),
                    )
                    .with_data(json!({
                        "expected": PROTOCOL_VERSION,
                        "received": params.protocol,
                    })),
                );
            }
            let _ = params.client;
            ok(
                id,
                &HelloResult {
                    protocol: PROTOCOL_VERSION,
                    app_version: env!("CARGO_PKG_VERSION").to_string(),
                    capabilities: vec![
                        "datasets".into(),
                        "sql".into(),
                        "results".into(),
                        "export".into(),
                        "open_tab".into(),
                        "analytics".into(),
                        "saved_views".into(),
                    ],
                    limits: Limits::default(),
                },
            )
        }
        methods::PING => ok(id, &json!({ "ok": true })),
        methods::DATASETS_LIST => {
            let params = match decode::<ListDatasetsParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(
                query.list_datasets(params.limit.unwrap_or(50), params.cursor.as_deref()),
            ) {
                Ok(page) => ok(id, &page),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::DATASETS_DESCRIBE => {
            let params = match decode::<DescribeDatasetParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(
                query.describe_dataset(&params.dataset_id, params.include_stats.unwrap_or(true)),
            ) {
                Ok(description) => ok(id, &description),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::DATASETS_ACTIVE => match host.active_dataset() {
            Ok(Some(context)) => ok(id, &json!({ "active": context })),
            Ok(None) => ok(id, &json!({ "active": null })),
            Err(error) => service_error_response(id, error),
        },
        methods::DATASETS_PROFILE_COLUMN => {
            let params = match decode::<ProfileColumnParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(query.profile_column(&params.dataset_id, &params.column)) {
                Ok(profile) => ok(id, &ColumnProfileResponse::from(profile)),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::ANALYSIS_RUN => {
            let params = match decode::<RunAnalysisParams<AnalyticsQuery>>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            let limit = params.query.limit();
            if params
                .query
                .limit
                .is_some_and(|requested| requested != limit)
            {
                return service_error_response(
                    id,
                    ServiceError::InvalidInput(format!(
                        "analysis limit must be between 1 and {}",
                        csvx_engine::analytics::MAX_LIMIT
                    )),
                );
            }
            match pollster::block_on(query.run_analytics(&params.dataset_id, &params.query, "")) {
                Ok(outcome) => ok(
                    id,
                    &AnalysisResponse {
                        limit_reached: outcome.row_count == u64::from(limit),
                        outcome,
                        limit,
                    },
                ),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::VIEWS_LIST => {
            let params = match decode::<ListSavedViewsParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            let limit = params.limit.unwrap_or(50).clamp(1, 200);
            match host.list_saved_views(params.offset.unwrap_or(0), limit) {
                Ok(views) => ok(id, &views),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::VIEWS_GET => {
            let params = match decode::<GetSavedViewParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match host.get_saved_view(&params.view_id) {
                Ok(view) => ok(id, &view),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::DATASETS_PREVIEW => {
            let params = match decode::<PreviewRowsParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(query.preview_rows(
                &params.dataset_id,
                params.offset.unwrap_or(0),
                params.limit.unwrap_or(20),
            )) {
                Ok(page) => ok(id, &page),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::SQL_EXECUTE => {
            let params = match decode::<ExecuteSqlParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(query.execute_sql(
                &params.sql,
                params.max_rows.unwrap_or(10_000_000),
                ResultSource::Mcp,
            )) {
                Ok(outcome) => ok(id, &outcome),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::RESULTS_GET => {
            let params = match decode::<GetResultParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(query.get_result(
                &params.result_id,
                params.offset.unwrap_or(0),
                params.limit.unwrap_or(20),
            )) {
                Ok(page) => ok(id, &page),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::RESULTS_OPEN_TAB => {
            let params = match decode::<OpenResultTabParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            let Some((table, title)) = query.result_for_tab(&params.result_id) else {
                return service_error_response(id, ServiceError::ResultNotFound(params.result_id));
            };
            match host.open_result(&params.result_id, table, title) {
                Ok(info) => ok(id, &info),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::RESULTS_EXPORT => {
            let params = match decode::<ExportCsvParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match pollster::block_on(
                query.export_csv(&params.dataset_id, params.file_name.as_deref()),
            ) {
                Ok(info) => ok(id, &info),
                Err(error) => service_error_response(id, error),
            }
        }
        methods::RESULTS_RELEASE => {
            let params = match decode::<ReleaseResultParams>(id, request.params) {
                Ok(params) => params,
                Err(response) => return response,
            };
            match query.release_result(&params.result_id) {
                Ok(()) => ok(
                    id,
                    &json!({ "released": true, "result_id": params.result_id }),
                ),
                Err(error) => service_error_response(id, error),
            }
        }
        other => Response::err(
            id,
            IpcError::new(codes::METHOD_NOT_FOUND, format!("unknown method: {other}")),
        ),
    }
}

fn ok<T: Serialize>(id: u64, value: &T) -> Response {
    match serde_json::to_value(value) {
        Ok(value) => Response::ok(id, value),
        Err(error) => Response::err(
            id,
            IpcError::new(codes::INTERNAL_ERROR, format!("serialize: {error}")),
        ),
    }
}

#[allow(clippy::result_large_err)] // A Response is the natural error for an IPC request.
fn decode<T: serde::de::DeserializeOwned>(id: u64, value: Value) -> Result<T, Response> {
    serde_json::from_value(value).map_err(|error| {
        Response::err(
            id,
            IpcError::new(codes::INVALID_PARAMS, format!("invalid params: {error}")),
        )
    })
}

fn service_error_response(id: u64, error: ServiceError) -> Response {
    let (code, message) = match error {
        ServiceError::DatasetNotFound(dataset) => (
            codes::DATASET_NOT_FOUND,
            format!("dataset not found: {dataset}"),
        ),
        ServiceError::ResultNotFound(result) => (
            codes::RESULT_NOT_FOUND,
            format!("result not found: {result}"),
        ),
        ServiceError::ViewNotFound(view) => (
            codes::VIEW_NOT_FOUND,
            format!("saved view not found: {view}"),
        ),
        ServiceError::ResultTooLarge { rows, max_rows } => (
            codes::RESULT_TOO_LARGE,
            format!("result too large: {rows} rows (max {max_rows})"),
        ),
        ServiceError::ResultStoreFull => (codes::RESULT_STORE_FULL, "result store is full".into()),
        ServiceError::ResultInUse => (codes::RESULT_IN_USE, "result is in use".into()),
        ServiceError::SqlNotAllowed => (
            codes::SQL_NOT_ALLOWED,
            "only read-only SQL is allowed".into(),
        ),
        ServiceError::InvalidInput(message)
        | ServiceError::Engine(EngineError::InvalidInput(message)) => {
            (codes::INVALID_PARAMS, message)
        }
        ServiceError::Export(message) => (codes::EXPORT_FAILED, message),
        ServiceError::TabUnavailable => (codes::TAB_UNAVAILABLE, "tab is unavailable".into()),
        ServiceError::Engine(EngineError::Cancelled) => {
            (codes::QUERY_CANCELLED, "query cancelled".into())
        }
        ServiceError::Engine(error) => (codes::QUERY_FAILED, error.to_string()),
    };
    Response::err(id, IpcError::new(code, message))
}

#[cfg(unix)]
fn peer_is_current_user(stream: &UnixStream) -> bool {
    let mut uid = 0;
    let mut gid = 0;
    // SAFETY: getpeereid writes to the two provided pointers and does not
    // retain them.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    result == 0 && uid == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn peer_is_current_user(_stream: &UnixStream) -> bool {
    true
}
