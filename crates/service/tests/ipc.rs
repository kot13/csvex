use std::path::PathBuf;
use std::sync::Arc;

use csvx_engine::EngineHandle;
use csvx_ipc::{
    DescribeDatasetParams, ExecuteSqlParams, HelloParams, HelloResult, ListDatasetsParams,
    OpenResultTabParams, Request, Response, codes, methods,
};
use csvx_service::{ActiveDatasetContext, DatasetKind, IpcServer, QueryService, TabHost, TabInfo};

struct FakeHost;

impl TabHost for FakeHost {
    fn active_dataset(&self) -> Result<Option<ActiveDatasetContext>, csvx_service::ServiceError> {
        Ok(Some(ActiveDatasetContext {
            dataset_id: "ds_basic".into(),
            kind: DatasetKind::Saved,
            title: "basic.csv".into(),
            columns: Vec::new(),
            row_count: 3,
            filtered_rows: 2,
            filters: Vec::new(),
            sort: None,
            view_sql: Some("SELECT 1".into()),
        }))
    }

    fn open_result(
        &self,
        result_id: &str,
        _table: Arc<csvx_engine::ResultTable>,
        title: String,
    ) -> Result<TabInfo, csvx_service::ServiceError> {
        Ok(TabInfo {
            result_id: result_id.to_string(),
            opened: true,
            tab_title: title,
        })
    }
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn service() -> Arc<QueryService> {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");
    pollster::block_on(engine.import(inspection.spec, "ds_basic".into())).expect("import");
    Arc::new(QueryService::new(engine))
}

fn call(
    stream: &mut std::os::unix::net::UnixStream,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Response {
    let request = Request::new(id, method, params);
    csvx_ipc::write_frame(stream, &request).expect("write");
    let frame = csvx_ipc::read_frame(&mut std::io::BufReader::new(
        stream.try_clone().expect("clone"),
    ))
    .expect("read")
    .expect("frame");
    serde_json::from_value(frame).expect("response")
}

#[test]
fn ipc_handshake_lists_describes_and_executes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = dir.path().join("run/mcp.sock");
    let query = service();
    let mut server =
        IpcServer::start(query.clone(), Arc::new(FakeHost), endpoint.clone()).expect("server");
    assert!(matches!(
        IpcServer::start(query, Arc::new(FakeHost), endpoint.clone()),
        Err(csvx_service::IpcStartError::AlreadyRunning)
    ));

    let mut stream = std::os::unix::net::UnixStream::connect(&endpoint).expect("connect");

    let hello = call(
        &mut stream,
        0,
        methods::HELLO,
        serde_json::to_value(HelloParams {
            protocol: 1,
            client: "test".into(),
            pid: None,
        })
        .expect("hello"),
    );
    assert!(hello.error.is_none());
    let hello: HelloResult =
        serde_json::from_value(hello.result.expect("hello result")).expect("hello");
    assert_eq!(hello.protocol, 1);
    assert!(hello.capabilities.iter().any(|value| value == "sql"));

    let list = call(
        &mut stream,
        1,
        methods::DATASETS_LIST,
        serde_json::to_value(ListDatasetsParams::default()).expect("list"),
    );
    assert!(list.error.is_none());
    let list = list.result.expect("list result");
    assert_eq!(list["total"], 1);
    assert_eq!(list["datasets"][0]["dataset_id"], "ds_basic");

    let active = call(
        &mut stream,
        20,
        methods::DATASETS_ACTIVE,
        serde_json::json!({}),
    );
    assert!(active.error.is_none());
    let active = active.result.expect("active result");
    assert_eq!(active["active"]["dataset_id"], "ds_basic");
    assert_eq!(active["active"]["filtered_rows"], 2);
    assert_eq!(active["active"]["view_sql"], "SELECT 1");

    let describe = call(
        &mut stream,
        2,
        methods::DATASETS_DESCRIBE,
        serde_json::to_value(DescribeDatasetParams {
            dataset_id: "ds_basic".into(),
            include_stats: Some(false),
        })
        .expect("describe"),
    );
    assert!(describe.error.is_none());
    assert_eq!(describe.result.expect("description")["row_count"], 3);

    let execute = call(
        &mut stream,
        3,
        methods::SQL_EXECUTE,
        serde_json::to_value(ExecuteSqlParams {
            sql: "SELECT i FROM range(100) AS t(i)".into(),
            max_rows: Some(100),
        })
        .expect("execute"),
    );
    assert!(execute.error.is_none());
    let execute = execute.result.expect("execute result");
    let result_id = execute["result_id"].as_str().expect("result id");
    assert_eq!(execute["row_count"], 100);

    let open = call(
        &mut stream,
        4,
        methods::RESULTS_OPEN_TAB,
        serde_json::to_value(OpenResultTabParams {
            result_id: result_id.to_string(),
        })
        .expect("open"),
    );
    assert!(open.error.is_none());
    assert_eq!(open.result.expect("tab")["opened"], true);

    let missing = call(
        &mut stream,
        5,
        methods::RESULTS_GET,
        serde_json::json!({"result_id": "result_missing"}),
    );
    assert_eq!(missing.error.expect("error").code, codes::RESULT_NOT_FOUND);

    server.stop();
    assert!(!endpoint.exists());
}

#[test]
fn stale_socket_is_replaced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = dir.path().join("run/mcp.sock");
    std::fs::create_dir_all(endpoint.parent().expect("parent")).expect("dir");
    let stale = std::os::unix::net::UnixListener::bind(&endpoint).expect("stale");
    drop(stale);
    assert!(endpoint.exists());

    let server = IpcServer::start(service(), Arc::new(FakeHost), endpoint.clone());
    let mut server = server.expect("replaces stale socket");
    let stream = std::os::unix::net::UnixStream::connect(&endpoint);
    assert!(stream.is_ok());
    server.stop();
}
