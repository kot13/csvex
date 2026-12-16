use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use csvx_engine::{
    Aggregate, AggregateFn, AnalyticsQuery, EngineHandle, Filter, FilterOp, GridQuery,
};
use csvx_ipc::{
    DescribeDatasetParams, ExecuteSqlParams, HelloParams, HelloResult, ListDatasetsParams,
    OpenResultTabParams, Request, Response, codes, methods,
};
use csvx_service::{
    ActiveDatasetContext, DashboardDetails, DashboardExecution, DashboardPage, DashboardSummary,
    DashboardWidgetDetails, DashboardWidgetKind, DatasetKind, IpcServer, LocalToolHost,
    QueryService, SavedViewDetails, SavedViewKind, SavedViewPage, SavedViewSummary, ServiceError,
    TabHost, TabInfo,
};
use serde_json::json;

struct FakeHost;

impl TabHost for FakeHost {
    fn active_dataset(&self) -> Result<Option<ActiveDatasetContext>, csvx_service::ServiceError> {
        let filters = vec![Filter {
            column: "amount".into(),
            op: FilterOp::Gt,
            value: "0".into(),
        }];
        Ok(Some(ActiveDatasetContext {
            dataset_id: "ds_basic".into(),
            kind: DatasetKind::Saved,
            title: "basic.csv".into(),
            columns: Vec::new(),
            row_count: 3,
            filtered_rows: 1,
            filters: filters.clone(),
            search: "m".into(),
            sort: None,
            analytics: Some(AnalyticsQuery {
                group_by: vec!["name".into()],
                aggregates: vec![Aggregate {
                    function: AggregateFn::Count,
                    column: String::new(),
                    alias: "rows".into(),
                }],
                source: GridQuery {
                    filters,
                    search: "m".into(),
                    sort: None,
                },
                ..AnalyticsQuery::default()
            }),
            view_sql: Some("SELECT 1".into()),
        }))
    }

    fn list_saved_views(&self, offset: usize, limit: usize) -> Result<SavedViewPage, ServiceError> {
        assert_eq!((offset, limit), (0, 1));
        Ok(SavedViewPage {
            views: vec![SavedViewSummary {
                view_id: "view_1".into(),
                title: "Report".into(),
                kind: SavedViewKind::Sql,
                dataset_id: None,
            }],
            total: 2,
            next_offset: Some(1),
        })
    }

    fn get_saved_view(&self, view_id: &str) -> Result<SavedViewDetails, ServiceError> {
        if view_id == "view_total" {
            return Ok(self
                .dashboard_execution("dash_1")?
                .views
                .remove(view_id)
                .unwrap());
        }
        if view_id == "view_1" {
            Ok(SavedViewDetails::Sql {
                view_id: view_id.into(),
                title: "Report".into(),
                sql: "SELECT count(*) FROM ds_basic".into(),
            })
        } else {
            Err(ServiceError::ViewNotFound(view_id.into()))
        }
    }

    fn list_dashboards(
        &self,
        _offset: usize,
        _limit: usize,
    ) -> Result<DashboardPage, ServiceError> {
        Ok(DashboardPage {
            dashboards: vec![DashboardSummary {
                dashboard_id: "dash_1".into(),
                title: "Sales".into(),
                dataset_id: "ds_basic".into(),
                widget_count: 2,
                filter_count: 0,
                sources: vec!["analytics".into(), "view".into()],
                available: true,
            }],
            total: 1,
            next_offset: None,
        })
    }

    fn get_dashboard(&self, dashboard_id: &str) -> Result<DashboardDetails, ServiceError> {
        if dashboard_id == "dash_1" {
            Ok(dashboard_details())
        } else {
            Err(ServiceError::DashboardNotFound(dashboard_id.into()))
        }
    }

    fn dashboard_execution(&self, dashboard_id: &str) -> Result<DashboardExecution, ServiceError> {
        if dashboard_id != "dash_1" {
            return Err(ServiceError::DashboardNotFound(dashboard_id.into()));
        }
        Ok(DashboardExecution {
            dashboard: dashboard_details(),
            views: HashMap::from([(
                "view_total".into(),
                SavedViewDetails::Dataset {
                    view_id: "view_total".into(),
                    title: "Total".into(),
                    dataset_id: "ds_basic".into(),
                    columns: Vec::new(),
                    query: GridQuery::default(),
                    analytics: Some(Box::new(AnalyticsQuery {
                        group_by: Vec::new(),
                        aggregates: vec![Aggregate {
                            function: AggregateFn::Sum,
                            column: "amount".into(),
                            alias: "sum_amount".into(),
                        }],
                        ..AnalyticsQuery::default()
                    })),
                },
            )]),
        })
    }

    fn check_dashboard(
        &self,
        _title: &str,
        _except: Option<&str>,
        _write: bool,
    ) -> Result<(), ServiceError> {
        Ok(())
    }
    fn commit_dashboard(
        &self,
        mut edit: csvx_service::DashboardCommit,
    ) -> Result<DashboardDetails, ServiceError> {
        if edit.dashboard.id.is_empty() {
            edit.dashboard.id = "dash_1".into();
        }
        Ok(edit.dashboard.details())
    }
    fn active_dashboard(&self) -> Result<Option<DashboardDetails>, ServiceError> {
        Ok(Some(dashboard_details()))
    }
    fn open_dashboard(&self, id: &str) -> Result<DashboardDetails, ServiceError> {
        self.get_dashboard(id)
    }
    fn delete_dashboard(&self, _dashboard_id: &str) -> Result<(), ServiceError> {
        Ok(())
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

fn dashboard_details() -> DashboardDetails {
    DashboardDetails {
        dashboard_id: "dash_1".into(),
        title: "Sales".into(),
        dataset_id: "ds_basic".into(),
        columns: 2,
        filters: Vec::new(),
        widgets: vec![
            DashboardWidgetDetails {
                widget_id: "widget_total".into(),
                analytics: None,
                kind: DashboardWidgetKind::Metric,
                title: "Total".into(),
                view_id: "view_total".into(),
                measure: "sum_amount".into(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: Default::default(),
                layout: None,
            },
            DashboardWidgetDetails {
                widget_id: "widget_rows".into(),
                kind: DashboardWidgetKind::Metric,
                title: "Orders".into(),
                view_id: String::new(),
                measure: "rows".into(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                analytics: Some(Box::new(AnalyticsQuery {
                    aggregates: vec![Aggregate {
                        function: AggregateFn::Count,
                        column: String::new(),
                        alias: "rows".into(),
                    }],
                    ..Default::default()
                })),
                chart: Default::default(),
                layout: None,
            },
        ],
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
    stream: &csvx_ipc::transport::Stream,
    id: u64,
    method: &str,
    params: serde_json::Value,
) -> Response {
    let request = Request::new(id, method, params);
    let mut writer = stream;
    csvx_ipc::write_frame(&mut writer, &request).expect("write");
    let frame = csvx_ipc::read_frame(&mut std::io::BufReader::new(stream))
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

    let stream = csvx_ipc::transport::Stream::connect(&endpoint).expect("connect");

    let hello = call(
        &stream,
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
        &stream,
        1,
        methods::DATASETS_LIST,
        serde_json::to_value(ListDatasetsParams::default()).expect("list"),
    );
    assert!(list.error.is_none());
    let list = list.result.expect("list result");
    assert_eq!(list["total"], 1);
    assert_eq!(list["datasets"][0]["dataset_id"], "ds_basic");

    let active = call(&stream, 20, methods::DATASETS_ACTIVE, serde_json::json!({}));
    assert!(active.error.is_none());
    let active = active.result.expect("active result");
    assert_eq!(active["active"]["dataset_id"], "ds_basic");
    assert_eq!(active["active"]["filtered_rows"], 1);
    assert_eq!(active["active"]["view_sql"], "SELECT 1");

    let describe = call(
        &stream,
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
        &stream,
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
        &stream,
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
        &stream,
        5,
        methods::RESULTS_GET,
        serde_json::json!({"result_id": "result_missing"}),
    );
    assert_eq!(missing.error.expect("error").code, codes::RESULT_NOT_FOUND);

    server.stop();
    assert!(!endpoint.exists());
}

#[test]
fn local_tool_host_uses_the_same_dispatcher_and_marks_assistant_results() {
    let query = service();
    let host = LocalToolHost::new(query, Arc::new(FakeHost));
    let outcome = host
        .call(methods::SQL_EXECUTE, json!({"sql": "SELECT 1 AS value"}))
        .expect("execute");
    let result_id = outcome["result_id"].as_str().expect("result id");
    let result = host
        .call(
            methods::RESULTS_GET,
            json!({"result_id": result_id, "limit": 20}),
        )
        .expect("get result");
    assert_eq!(result["source"], "assistant");
    assert!(host.call(methods::DATASETS_ACTIVE, json!({})).is_ok());
}

#[test]
fn ipc_profiles_runs_analysis_and_reads_saved_views() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = dir.path().join("run/mcp.sock");
    let query = service();
    assert!(!query.allow_write());
    let _server = IpcServer::start(query, Arc::new(FakeHost), endpoint.clone()).expect("server");
    let stream = csvx_ipc::transport::Stream::connect(&endpoint).expect("connect");

    let active = call(&stream, 1, methods::DATASETS_ACTIVE, json!({}))
        .result
        .expect("active dataset");
    assert_eq!(active["active"]["search"], "m");
    assert_eq!(active["active"]["analytics"]["source"]["search"], "m");

    let profile = call(
        &stream,
        2,
        methods::DATASETS_PROFILE_COLUMN,
        json!({
            "dataset_id": "ds_basic", "column": "note"
        }),
    )
    .result
    .expect("column profile");
    assert_eq!(profile["rows"], 3);
    assert_eq!(profile["nulls"], 1);
    assert_eq!(profile["non_null"], 2);
    assert!(
        profile["top_values"]
            .as_array()
            .expect("values")
            .iter()
            .any(|row| row["value"].is_null())
    );
    assert_eq!(profile["histogram"], json!([]));

    let analysis = call(
        &stream,
        3,
        methods::ANALYSIS_RUN,
        json!({
            "dataset_id": "ds_basic", "query": active["active"]["analytics"]
        }),
    )
    .result
    .expect("analysis");
    assert_eq!(analysis["row_count"], 1);
    assert_eq!(analysis["sample"]["rows"], json!([["ACME", "1"]]));
    assert_eq!(analysis["limit_reached"], false);
    let page = call(
        &stream,
        4,
        methods::RESULTS_GET,
        json!({
            "result_id": analysis["result_id"]
        }),
    )
    .result
    .expect("result page");
    assert_eq!(page["source"], "analysis");
    assert_eq!(page["rows"], analysis["sample"]["rows"]);

    let capped = call(
        &stream,
        9,
        methods::ANALYSIS_RUN,
        json!({
            "dataset_id": "ds_basic", "query": {"group_by": ["name"], "limit": 1}
        }),
    )
    .result
    .expect("capped result");
    assert_eq!(capped["row_count"], 1);
    assert_eq!(capped["limit_reached"], true);

    let invalid = call(
        &stream,
        5,
        methods::ANALYSIS_RUN,
        json!({
            "dataset_id": "ds_basic", "query": {"group_by": ["missing"]}
        }),
    );
    assert_eq!(
        invalid.error.expect("invalid analysis").code,
        codes::INVALID_PARAMS
    );

    let views = call(&stream, 6, methods::VIEWS_LIST, json!({"limit": 1}))
        .result
        .expect("views page");
    assert_eq!(views["views"][0]["view_id"], "view_1");
    assert_eq!(views["next_offset"], 1);
    let view = call(&stream, 7, methods::VIEWS_GET, json!({"view_id": "view_1"}))
        .result
        .expect("saved view");
    assert_eq!(view["kind"], "sql");
    assert_eq!(view["sql"], "SELECT count(*) FROM ds_basic");
    let missing = call(
        &stream,
        8,
        methods::VIEWS_GET,
        json!({"view_id": "missing"}),
    );
    assert_eq!(
        missing.error.expect("missing view").code,
        codes::VIEW_NOT_FOUND
    );
}

#[test]
fn ipc_lists_reads_and_runs_dashboards() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = dir.path().join("run/mcp.sock");
    let _server =
        IpcServer::start(service(), Arc::new(FakeHost), endpoint.clone()).expect("server");
    let stream = csvx_ipc::transport::Stream::connect(&endpoint).expect("connect");

    let hello = call(
        &stream,
        0,
        methods::HELLO,
        serde_json::to_value(HelloParams {
            protocol: 1,
            client: "test".into(),
            pid: None,
        })
        .expect("hello"),
    );
    let hello: HelloResult =
        serde_json::from_value(hello.result.expect("hello result")).expect("hello");
    assert!(hello.capabilities.iter().any(|value| value == "dashboards"));

    let list = call(&stream, 1, methods::DASHBOARDS_LIST, json!({"limit": 1}))
        .result
        .expect("dashboards");
    assert_eq!(list["total"], 1);
    assert_eq!(list["dashboards"][0]["dashboard_id"], "dash_1");

    let details = call(
        &stream,
        2,
        methods::DASHBOARDS_GET,
        json!({"dashboard_id": "dash_1"}),
    )
    .result
    .expect("dashboard");
    assert_eq!(details["widgets"][0]["measure"], "sum_amount");
    assert_eq!(
        details["widgets"][1]["analytics"]["aggregates"][0]["function"],
        "count"
    );
    assert!(details["widgets"][1].get("view_id").is_none());

    let data = call(
        &stream,
        3,
        methods::DASHBOARDS_DATA,
        json!({"dashboard_id": "dash_1"}),
    )
    .result
    .expect("dashboard data");
    assert_eq!(data["widgets"][0]["kind"], "metric");
    assert_eq!(data["widgets"][1]["value"], "3");
    assert!(data["widgets"][1].get("view_id").is_none());
    let value = data["widgets"][0]["value"]
        .as_str()
        .expect("metric value")
        .parse::<f64>()
        .expect("number");
    assert!((value - 2230.5).abs() < 0.001);

    let missing = call(
        &stream,
        4,
        methods::DASHBOARDS_GET,
        json!({"dashboard_id": "missing"}),
    );
    assert_eq!(
        missing.error.expect("missing dashboard").code,
        codes::DASHBOARD_NOT_FOUND
    );

    let bad_sql = call(
        &stream,
        5,
        methods::DASHBOARDS_CREATE,
        json!({"title": "Bad", "dataset_id": "ds_basic", "widgets": [
            {"kind": "metric", "title": "Bad", "sql": "DELETE FROM ds_basic", "column": "amount"}
        ]}),
    );
    assert_eq!(bad_sql.error.expect("bad SQL").code, codes::INVALID_PARAMS);
    let created = call(
        &stream,
        6,
        methods::DASHBOARDS_CREATE,
        json!({"title": "Sales", "dataset_id": "ds_basic", "widgets": []}),
    );
    assert_eq!(
        created.result.expect("created dashboard")["dashboard_id"],
        "dash_1"
    );
    let updated = call(
        &stream,
        7,
        methods::DASHBOARDS_UPDATE,
        json!({"dashboard_id": "dash_1", "title": "Renamed"}),
    );
    assert_eq!(
        updated.result.expect("updated dashboard")["dashboard_id"],
        "dash_1"
    );
    let deleted = call(
        &stream,
        8,
        methods::DASHBOARDS_DELETE,
        json!({"dashboard_id": "dash_1"}),
    );
    assert_eq!(deleted.result.expect("deleted")["deleted"], true);
}

#[cfg(unix)]
#[test]
fn stale_socket_is_replaced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let endpoint = dir.path().join("run/mcp.sock");
    std::fs::create_dir_all(endpoint.parent().expect("parent")).expect("dir");
    let stale = csvx_ipc::transport::Listener::bind(&endpoint).expect("stale");
    drop(stale);
    assert!(endpoint.exists());

    let server = IpcServer::start(service(), Arc::new(FakeHost), endpoint.clone());
    let mut server = server.expect("replaces stale socket");
    let stream = csvx_ipc::transport::Stream::connect(&endpoint);
    assert!(stream.is_ok());
    server.stop();
}

#[test]
fn dashboard_edits_preview_and_validate_before_commit() {
    let dir = tempfile::tempdir().unwrap();
    let endpoint = dir.path().join("run/mcp.sock");
    let _server = IpcServer::start(service(), Arc::new(FakeHost), endpoint.clone()).unwrap();
    let stream = csvx_ipc::transport::Stream::connect(&endpoint).unwrap();
    let hello = HelloParams {
        protocol: 1,
        client: "test".into(),
        pid: None,
    };
    call(
        &stream,
        0,
        methods::HELLO,
        serde_json::to_value(hello).unwrap(),
    )
    .result
    .unwrap();
    let patch = json!({
        "dashboard_id":"dash_1",
        "filters":[{"column":"amount","op":"gte","value":"1000"}],
        "update_widgets":[{"widget_id":"widget_rows","title":"Filtered orders"}],
        "add_widgets":[{"kind":"metric","title":"SQL","sql":"SELECT SUM(amount) AS total FROM ds_basic","column":"total"}]
    });
    let preview = call(&stream, 1, methods::DASHBOARDS_VALIDATE, patch.clone())
        .result
        .unwrap();
    let widgets = &preview["preview"]["widgets"];
    assert_eq!(widgets[0]["applied_filters"], patch["filters"]);
    assert_eq!(widgets[0]["ignored_filters"], json!([]));
    assert_eq!(widgets[1]["value"], "1");
    assert_eq!(widgets[2]["ignored_filters"], patch["filters"]);
    assert_eq!(widgets[2]["applied_filters"], json!([]));
    assert_eq!(widgets[2]["value"], "2230.5");
    let result = call(&stream, 2, methods::DASHBOARDS_UPDATE, patch)
        .result
        .unwrap();
    assert_eq!(result["widgets"].as_array().unwrap().len(), 3);
    assert_eq!(result["widgets"][0]["widget_id"], "widget_total");
    assert_eq!(result["widgets"][1]["widget_id"], "widget_rows");
    assert_eq!(result["widgets"][1]["title"], "Filtered orders");
    assert_eq!(result["widgets"][1]["measure"], "rows");
    let result = call(
        &stream,
        3,
        methods::DASHBOARDS_UPDATE,
        json!({"dashboard_id":"dash_1","remove_widget_ids":["widget_rows"]}),
    )
    .result
    .unwrap();
    assert_eq!(result["widgets"].as_array().unwrap().len(), 1);
    assert_eq!(result["widgets"][0]["widget_id"], "widget_total");
    let line = json!({
        "dashboard_id":"dash_1",
        "add_widgets":[{"kind":"chart","title":"Trend","sql":"SELECT i AS day, i AS n, i * 2 AS total FROM range(20) t(i) ORDER BY i",
            "label":"day","value":"n","chart":{"kind":"line","limit":18,"extra_series":["total"]}}]
    });
    let preview = call(&stream, 4, methods::DASHBOARDS_VALIDATE, line.clone())
        .result
        .unwrap();
    assert_eq!(preview["preview"]["widgets"][2]["shown"], 18);
    assert_eq!(
        preview["preview"]["widgets"][2]["line"]["series"],
        json!(["n", "total"])
    );
    let updated = call(&stream, 5, methods::DASHBOARDS_UPDATE, line)
        .result
        .unwrap();
    assert_eq!(updated["widgets"][2]["chart"]["limit"], 18);
    for bad in [
        json!({"columns":4}),
        json!({"filters":[{"column":"gone","op":"eq","value":"1"}]}),
        json!({"widgets":[],"remove_widget_ids":["widget_total"]}),
        json!({"remove_widget_ids":["missing"]}),
        json!({"remove_widget_ids":["widget_rows"],"update_widgets":[{"widget_id":"widget_rows","title":"test"}]}),
        json!({"add_widgets":[{"title":"broken","kind":"metric","sql":"SELECT 1 AS correct","column":"wrong"}]}),
        json!({"update_widgets":[{"widget_id":"widget_total","measure":"missing"}]}),
        json!({"add_widgets":[{"title":"broken","kind":"chart","sql":"SELECT 1 AS n, 'x' AS label","label":"n","value":"label"}]}),
        json!({"add_widgets":[{"title":"bad limit","kind":"chart","sql":"SELECT 1 AS n, 'x' AS label","label":"label","value":"n","chart":{"limit":101}}]}),
        json!({"add_widgets":[{"title":"bad series","kind":"chart","sql":"SELECT 1 AS n, 'x' AS label","label":"label","value":"n","chart":{"kind":"line","extra_series":["N"]}}]}),
    ] {
        let mut payload = bad;
        payload["dashboard_id"] = json!("dash_1");
        assert_eq!(
            call(&stream, 4, methods::DASHBOARDS_UPDATE, payload)
                .error
                .unwrap()
                .code,
            codes::INVALID_PARAMS
        );
    }
    let copy = call(
        &stream,
        5,
        methods::DASHBOARDS_DUPLICATE,
        json!({"dashboard_id":"dash_1","title":"Copy"}),
    )
    .result
    .unwrap();
    assert_eq!(copy["title"], "Copy");
    let opened = call(
        &stream,
        6,
        methods::DASHBOARDS_OPEN,
        json!({"dashboard_id":"dash_1"}),
    )
    .result
    .unwrap();
    assert_eq!(
        call(&stream, 7, methods::DASHBOARDS_ACTIVE, json!({}))
            .result
            .unwrap()["active"],
        opened
    );
}

#[test]
fn dashboard_analytics_widget_defaults_measure_to_the_first_numeric_aggregate() {
    let host = LocalToolHost::new(service(), Arc::new(FakeHost));
    let created = host
        .call(
            methods::DASHBOARDS_CREATE,
            json!({
                "title": "Users per day",
                "dataset_id": "ds_basic",
                "widgets": [{
                    "kind": "chart",
                    "title": "Users",
                    "analytics": {
                        "group_by": ["name"],
                        "aggregates": [{"function": "count", "alias": "User count"}]
                    }
                }]
            }),
        )
        .expect("create dashboard");
    assert_eq!(created["widgets"][0]["measure"], "User count");
    assert_eq!(created["widgets"][0]["kind"], "chart");

    let derived_alias = host
        .call(
            methods::DASHBOARDS_CREATE,
            json!({
                "title": "Derived alias",
                "dataset_id": "ds_basic",
                "widgets": [{
                    "kind": "chart",
                    "title": "Users",
                    "analytics": {
                        "group_by": ["name"],
                        "aggregates": [{"function": "count"}]
                    }
                }]
            }),
        )
        .expect("create dashboard with a derived alias");
    assert_eq!(derived_alias["widgets"][0]["measure"], "count");
    assert_eq!(
        derived_alias["widgets"][0]["analytics"]["aggregates"][0]["alias"],
        "count"
    );

    let error = host
        .call(
            methods::DASHBOARDS_CREATE,
            json!({
                "title": "Non-numeric aggregate",
                "dataset_id": "ds_basic",
                "widgets": [{
                    "kind": "chart",
                    "title": "Note",
                    "analytics": {
                        "group_by": ["name"],
                        "aggregates": [{"function": "min", "column": "note"}]
                    }
                }]
            }),
        )
        .expect_err("non-numeric aggregate");
    assert!(
        error.message.contains("no numeric aggregate"),
        "{}",
        error.message
    );
}
