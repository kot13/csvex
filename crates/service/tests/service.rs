use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use csvx_engine::analytics::{Aggregate, AggregateFn, AnalyticsQuery, AnalyticsSort};
use csvx_engine::{EngineHandle, Filter, FilterOp, GridQuery};
use csvx_service::{
    DashboardChart, DashboardChartKind, DashboardDetails, DashboardExecution, DashboardWidgetData,
    DashboardWidgetDetails, DashboardWidgetKind, QueryService, ResultSource, SavedViewDetails,
    ServiceError,
};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn imported() -> QueryService {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");
    pollster::block_on(engine.import(inspection.spec, "ds_basic".into())).expect("import");
    QueryService::new(engine)
}

#[test]
fn lists_describes_previews_and_materializes() {
    let service = imported();
    pollster::block_on(async {
        let page = service.list_datasets(50, None).await.expect("list");
        assert_eq!(page.total, 1);
        assert_eq!(page.datasets[0].dataset_id, "ds_basic");
        assert_eq!(page.datasets[0].kind, csvx_service::DatasetKind::Saved);
        assert_eq!(page.datasets[0].column_count, Some(5));
        assert_eq!(page.datasets[0].row_count, None);

        let description = service
            .describe_dataset("ds_basic", true)
            .await
            .expect("describe");
        assert_eq!(description.row_count, 3);
        assert_eq!(description.columns.len(), 5);
        assert_eq!(description.columns[0].name, "id");
        assert!(description.stats_error.is_none());

        let preview = service
            .preview_rows("ds_basic", 0, 2)
            .await
            .expect("preview");
        assert_eq!(preview.rows.len(), 2);
        assert_eq!(preview.row_count, 3);
        assert_eq!(preview.next_offset, Some(2));

        assert!(matches!(
            service
                .execute_sql("SELECT * FROM range(10)", 5, ResultSource::Mcp)
                .await,
            Err(ServiceError::ResultTooLarge {
                rows: 6,
                max_rows: 5
            })
        ));

        let outcome = service
            .execute_sql("SELECT i FROM range(1000) AS t(i)", 1000, ResultSource::Mcp)
            .await
            .expect("sql");
        let result_id = outcome.result_id.expect("result id");
        assert_eq!(outcome.row_count, 1000);
        assert_eq!(outcome.sample.expect("sample").rows.len(), 20);

        let result = service.get_result(&result_id, 0, 20).await.expect("result");
        assert_eq!(result.row_count, 1000);
        assert_eq!(result.rows.len(), 20);
        assert_eq!(result.source, ResultSource::Mcp);

        service.mark_open(&result_id);
        assert!(matches!(
            service.release_result(&result_id),
            Err(ServiceError::ResultInUse)
        ));
        service.mark_closed(&result_id);
        service.release_result(&result_id).expect("release");
        assert!(matches!(
            service.get_result(&result_id, 0, 20).await,
            Err(ServiceError::ResultNotFound(_))
        ));
    });
}

#[test]
fn read_only_gate_rejects_writes_until_enabled() {
    let service = imported();
    pollster::block_on(async {
        assert!(matches!(
            service
                .execute_sql("CREATE TABLE hacked AS SELECT 1", 10, ResultSource::Mcp)
                .await,
            Err(ServiceError::SqlNotAllowed)
        ));
        assert!(matches!(
            service
                .execute_sql("EXPLAIN SELECT 1", 10, ResultSource::Mcp)
                .await,
            Err(ServiceError::SqlNotAllowed)
        ));

        service.set_allow_write(true);
        let outcome = service
            .execute_sql("CREATE TABLE hacked AS SELECT 1", 10, ResultSource::Mcp)
            .await
            .expect("write");
        assert!(outcome.ok);
        assert!(outcome.result_id.is_none());
        let page = service.list_datasets(50, None).await.expect("list");
        assert!(
            page.datasets
                .iter()
                .any(|dataset| dataset.dataset_id == "hacked")
        );
    });
}

#[test]
fn exports_saved_dataset_and_result() {
    let service = imported();
    let dir = tempfile::tempdir().expect("tempdir");
    // SAFETY: this test is the only one that reads the export directory.
    unsafe { std::env::set_var("CSVX_EXPORT_DIR", dir.path()) };

    pollster::block_on(async {
        let saved = service
            .export_csv("ds_basic", Some("basic copy.csv"))
            .await
            .expect("saved export");
        assert_eq!(saved.rows, 3);
        assert!(saved.path.ends_with("basic copy.csv"));
        assert!(std::fs::metadata(&saved.path).expect("file").len() > 0);

        let outcome = service
            .execute_sql("SELECT i FROM range(10) AS t(i)", 10, ResultSource::Console)
            .await
            .expect("sql");
        let result_id = outcome.result_id.expect("result id");
        let exported = service
            .export_csv(&result_id, Some("result.csv"))
            .await
            .expect("result export");
        assert_eq!(exported.rows, 10);
        let csv = std::fs::read_to_string(&exported.path).expect("read csv");
        assert_eq!(csv.lines().count(), 11);
    });

    unsafe { std::env::remove_var("CSVX_EXPORT_DIR") };
}

#[test]
fn result_store_keeps_at_most_eight_results() {
    let service = Arc::new(imported());
    pollster::block_on(async {
        for index in 0..9 {
            service
                .execute_sql(&format!("SELECT {index} AS n"), 10, ResultSource::Mcp)
                .await
                .expect("sql");
        }
        let page = service.list_datasets(50, None).await.expect("list");
        let results = page
            .datasets
            .iter()
            .filter(|dataset| dataset.kind == csvx_service::DatasetKind::Result)
            .count();
        assert_eq!(results, 8);
    });
}

#[test]
fn analytics_groups_filters_and_keeps_the_result() {
    let service = imported();
    pollster::block_on(async {
        let query = AnalyticsQuery {
            group_by: vec!["name".into()],
            aggregates: vec![
                Aggregate {
                    function: AggregateFn::Sum,
                    column: "amount".into(),
                    alias: "total".into(),
                },
                Aggregate {
                    function: AggregateFn::Count,
                    column: String::new(),
                    alias: "rows".into(),
                },
            ],
            sort: Some(AnalyticsSort {
                column: "total".into(),
                descending: true,
            }),
            limit: Some(10),
            ..AnalyticsQuery::default()
        };
        let outcome = service
            .run_analytics("ds_basic", &query, "analysis")
            .await
            .expect("analytics");
        assert!(outcome.ok);
        assert_eq!(outcome.row_count, 3);
        assert_eq!(outcome.columns.len(), 3);
        assert_eq!(outcome.columns[0].name, "name");
        assert_eq!(outcome.columns[1].name, "total");
        assert_eq!(outcome.columns[2].name, "rows");
        assert!(
            outcome
                .sql
                .starts_with("SELECT \"name\", SUM(\"amount\") AS \"total\""),
            "generated SQL is returned for inspection: {}",
            outcome.sql
        );
        assert_eq!(outcome.sample.as_ref().expect("sample").rows.len(), 3);

        let result_id = outcome.result_id.clone().expect("result id");
        let page = service
            .get_result(&result_id, 0, 10)
            .await
            .expect("result page");
        let total = |row: usize| -> f64 {
            page.rows[row][1]
                .as_deref()
                .expect("total")
                .parse()
                .expect("number")
        };
        assert_eq!(page.rows[0][0].as_deref(), Some("ACME"));
        assert!((total(0) - 1250.0).abs() < 0.001);
        assert_eq!(page.rows[1][0].as_deref(), Some("Beta LLC"));
        assert_eq!(page.rows[2][2].as_deref(), Some("1"));

        service.release_result(&result_id).expect("release");

        let filtered = AnalyticsQuery {
            source: GridQuery {
                filters: vec![Filter {
                    column: "amount".into(),
                    op: FilterOp::Gte,
                    value: "1000".into(),
                }],
                ..GridQuery::default()
            },
            ..query.clone()
        };
        let outcome = service
            .run_analytics("ds_basic", &filtered, "filtered")
            .await
            .expect("filtered analytics");
        assert_eq!(outcome.row_count, 1);
        assert_eq!(
            outcome.sample.expect("sample").rows[0][0].as_deref(),
            Some("ACME")
        );

        let global = AnalyticsQuery {
            aggregates: vec![Aggregate {
                function: AggregateFn::Count,
                column: String::new(),
                alias: String::new(),
            }],
            ..AnalyticsQuery::default()
        };
        let outcome = service
            .run_analytics("ds_basic", &global, "")
            .await
            .expect("global aggregate");
        assert_eq!(outcome.row_count, 1);
        assert_eq!(
            outcome.sample.expect("sample").rows[0][0].as_deref(),
            Some("3")
        );

        let invalid = AnalyticsQuery {
            aggregates: vec![Aggregate {
                function: AggregateFn::Sum,
                column: "name".into(),
                alias: String::new(),
            }],
            ..AnalyticsQuery::default()
        };
        assert!(matches!(
            service.run_analytics("ds_basic", &invalid, "").await,
            Err(ServiceError::Engine(
                csvx_engine::EngineError::InvalidInput(_)
            ))
        ));
        assert!(matches!(
            service.run_analytics("missing", &query, "").await,
            Err(ServiceError::DatasetNotFound(_))
        ));

        // Result snapshots are datasets too: analysis and profiling use the
        // same temporary relation as the grid.
        let snapshot = service
            .execute_sql(
                "SELECT i % 2 AS bucket, i AS value FROM range(6) t(i)",
                10,
                ResultSource::Console,
            )
            .await
            .expect("result snapshot");
        let result_id = snapshot.result_id.expect("result id");
        let query = AnalyticsQuery {
            group_by: vec!["bucket".into()],
            aggregates: vec![Aggregate {
                function: AggregateFn::Count,
                column: String::new(),
                alias: "rows".into(),
            }],
            ..AnalyticsQuery::default()
        };
        let outcome = service
            .run_analytics(&result_id, &query, "result analysis")
            .await
            .expect("result analytics");
        assert_eq!(outcome.row_count, 2);
        let profile = service
            .profile_dataset(&result_id)
            .await
            .expect("result profile");
        assert_eq!(profile.columns.len(), 2);
        let detail = service
            .profile_column(&result_id, "value")
            .await
            .expect("result detail");
        assert_eq!(detail.rows, 6);
        assert_eq!(detail.histogram.len(), 10);
    });
}

#[test]
fn profile_summarizes_columns_and_loads_detail() {
    let service = imported();
    pollster::block_on(async {
        let profile = service
            .profile_dataset("ds_basic")
            .await
            .expect("dataset profile");
        assert_eq!(profile.rows, 3);
        assert_eq!(profile.columns.len(), 5);
        let column = |name: &str| {
            profile
                .columns
                .iter()
                .find(|column| column.name == name)
                .unwrap_or_else(|| panic!("missing column {name}"))
        };
        let note = column("note");
        assert_eq!(note.nulls, 1);
        assert_eq!(note.non_null, 2);
        assert!((note.null_percentage - 33.333).abs() < 1.0);
        let amount = column("amount");
        assert_eq!(amount.nulls, 0);
        assert_eq!(amount.approx_unique, Some(3));
        assert!(amount.min.is_some());
        assert!(amount.max.is_some());

        let detail = service
            .profile_column("ds_basic", "amount")
            .await
            .expect("column detail");
        assert_eq!(detail.column, "amount");
        assert_eq!(detail.top_values.len(), 3);
        assert_eq!(detail.histogram.len(), 10);
        let total: u64 = detail.histogram.iter().map(|bin| bin.count).sum();
        assert_eq!(total, 3);
        assert!(detail.histogram_error.is_none());

        let note_detail = service
            .profile_column("ds_basic", "note")
            .await
            .expect("text detail");
        assert!(
            note_detail
                .top_values
                .iter()
                .any(|value| value.value.is_none() && value.count == 1)
        );
        assert!(note_detail.histogram.is_empty());

        assert!(matches!(
            service.profile_column("ds_basic", "missing").await,
            Err(ServiceError::InvalidInput(_))
        ));
    });
}

#[test]
fn dataset_and_column_notes_reach_describe_list_and_profile() {
    let service = imported();
    pollster::block_on(async {
        service
            .set_dataset_description("ds_basic", "Orders from basic.csv")
            .await
            .expect("dataset description");
        service
            .set_column_description("ds_basic", "amount", "Order total in USD")
            .await
            .expect("column description");

        let page = service.list_datasets(50, None).await.expect("list");
        assert_eq!(page.datasets[0].description, "Orders from basic.csv");
        let description = service
            .describe_dataset("ds_basic", false)
            .await
            .expect("describe");
        assert_eq!(description.description, "Orders from basic.csv");
        assert_eq!(
            description
                .columns
                .iter()
                .find(|column| column.name == "amount")
                .map(|column| column.description.as_str()),
            Some("Order total in USD")
        );
        let profile = service.profile_dataset("ds_basic").await.expect("profile");
        assert_eq!(profile.description, "Orders from basic.csv");
        assert_eq!(
            profile
                .columns
                .iter()
                .find(|column| column.name == "amount")
                .map(|column| column.description.as_str()),
            Some("Order total in USD")
        );
        let detail = service
            .profile_column("ds_basic", "amount")
            .await
            .expect("detail");
        assert_eq!(detail.description, "Order total in USD");

        service
            .set_dataset_description("ds_basic", "  ")
            .await
            .expect("clear description");
        service
            .set_column_description("ds_basic", "amount", "")
            .await
            .expect("clear column description");
        let page = service.list_datasets(50, None).await.expect("list");
        assert_eq!(page.datasets[0].description, "");
        let detail = service
            .profile_column("ds_basic", "amount")
            .await
            .expect("detail");
        assert_eq!(detail.description, "");

        let outcome = service
            .execute_sql("SELECT 1 AS value", 10, ResultSource::Mcp)
            .await
            .expect("result");
        let result_id = outcome.result_id.expect("result id");
        assert!(matches!(
            service.set_dataset_description(&result_id, "x").await,
            Err(ServiceError::InvalidInput(_))
        ));
        assert!(matches!(
            service
                .set_column_description("ds_basic", "missing", "x")
                .await,
            Err(ServiceError::InvalidInput(_))
        ));
    });
}

#[test]
fn renaming_a_dataset_updates_list_describe_and_rejects_results() {
    let service = imported();
    pollster::block_on(async {
        service
            .rename_dataset("ds_basic", "  Продажи  ")
            .await
            .expect("rename");
        let page = service.list_datasets(50, None).await.expect("list");
        assert_eq!(page.datasets[0].dataset_id, "ds_basic");
        assert_eq!(page.datasets[0].title, "Продажи");
        let description = service
            .describe_dataset("ds_basic", false)
            .await
            .expect("describe");
        assert_eq!(description.title, "Продажи");
        assert_eq!(description.dataset_id, "ds_basic");
        assert!(matches!(
            service.rename_dataset("ds_basic", " ").await,
            Err(ServiceError::InvalidInput(_))
        ));
        assert!(matches!(
            service.rename_dataset("ds_basic", &"я".repeat(201)).await,
            Err(ServiceError::InvalidInput(_))
        ));

        let outcome = service
            .execute_sql("SELECT 1 AS value", 10, ResultSource::Mcp)
            .await
            .expect("result");
        let result_id = outcome.result_id.expect("result id");
        assert!(matches!(
            service.rename_dataset(&result_id, "Renamed").await,
            Err(ServiceError::InvalidInput(_))
        ));
        assert!(matches!(
            service.rename_dataset("ds_missing", "Renamed").await,
            Err(ServiceError::DatasetNotFound(_))
        ));
    });
}

#[test]
fn pinned_dashboard_combines_local_and_shared_filters_without_a_view() {
    let service = imported();
    let mut definition = AnalyticsQuery {
        aggregates: vec![Aggregate {
            function: AggregateFn::Count,
            column: String::new(),
            alias: "rows".into(),
        }],
        source: GridQuery {
            filters: vec![Filter {
                column: "id".into(),
                op: FilterOp::Gte,
                value: "2".into(),
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut widgets = Vec::new();
    for kind in [DashboardWidgetKind::Metric, DashboardWidgetKind::Chart] {
        if kind == DashboardWidgetKind::Chart {
            definition.group_by.push("name".into());
        }
        widgets.push(DashboardWidgetDetails {
            widget_id: format!("widget_{}", widgets.len()),
            title: "Orders".into(),
            view_id: String::new(),
            measure: "rows".into(),
            sql: None,
            column: String::new(),
            label: String::new(),
            value: String::new(),
            analytics: Some(Box::new(definition.clone())),
            kind,
            chart: Default::default(),
            layout: None,
        });
    }
    let execution = DashboardExecution {
        dashboard: DashboardDetails {
            dashboard_id: "dash_1".into(),
            title: "Orders".into(),
            dataset_id: "ds_basic".into(),
            columns: 2,
            filters: vec![Filter {
                column: "amount".into(),
                op: FilterOp::Gt,
                value: "0".into(),
            }],
            widgets,
        },
        views: HashMap::new(),
    };
    let details = serde_json::to_value(&execution.dashboard).expect("definition");
    assert!(details["widgets"][0].get("view_id").is_none());
    assert_eq!(details["widgets"][1]["analytics"]["group_by"][0], "name");
    let data = pollster::block_on(service.run_dashboard(&execution)).expect("dashboard");
    assert!(
        matches!(&data.widgets[0], DashboardWidgetData::Metric { value: Some(v), .. } if v == "1")
    );
    assert!(
        matches!(&data.widgets[1], DashboardWidgetData::Chart { points, .. } if points.len() == 1 && points[0].full == "Beta LLC")
    );
}

#[test]
fn dashboard_runs_widgets_with_filters_without_registering_results() {
    let service = imported();
    let dashboard = DashboardDetails {
        dashboard_id: "dash_1".into(),
        title: "Sales".into(),
        dataset_id: "ds_basic".into(),
        columns: 2,
        filters: vec![Filter {
            column: "amount".into(),
            op: FilterOp::Gte,
            value: "1000".into(),
        }],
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
                widget_id: "widget_chart".into(),
                analytics: None,
                kind: DashboardWidgetKind::Chart,
                title: "By name".into(),
                view_id: "view_by_name".into(),
                measure: "sum_amount".into(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: Default::default(),
                layout: None,
            },
            DashboardWidgetDetails {
                widget_id: "widget_count".into(),
                analytics: None,
                kind: DashboardWidgetKind::Metric,
                title: "Rows".into(),
                view_id: "view_all".into(),
                measure: String::new(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: Default::default(),
                layout: None,
            },
            DashboardWidgetDetails {
                widget_id: "widget_missing".into(),
                analytics: None,
                kind: DashboardWidgetKind::Metric,
                title: "Missing".into(),
                view_id: "view_missing".into(),
                measure: "sum_amount".into(),
                sql: None,
                column: String::new(),
                label: String::new(),
                value: String::new(),
                chart: Default::default(),
                layout: None,
            },
        ],
    };
    let total = SavedViewDetails::Dataset {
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
    };
    let by_name = SavedViewDetails::Dataset {
        view_id: "view_by_name".into(),
        title: "By name".into(),
        dataset_id: "ds_basic".into(),
        columns: Vec::new(),
        query: GridQuery::default(),
        analytics: Some(Box::new(AnalyticsQuery {
            group_by: vec!["name".into()],
            aggregates: vec![Aggregate {
                function: AggregateFn::Sum,
                column: "amount".into(),
                alias: "sum_amount".into(),
            }],
            sort: Some(AnalyticsSort {
                column: "sum_amount".into(),
                descending: true,
            }),
            ..AnalyticsQuery::default()
        })),
    };
    let all = SavedViewDetails::Dataset {
        view_id: "view_all".into(),
        title: "All".into(),
        dataset_id: "ds_basic".into(),
        columns: Vec::new(),
        query: GridQuery::default(),
        analytics: None,
    };
    let execution = DashboardExecution {
        dashboard,
        views: HashMap::from([
            ("view_total".into(), total),
            ("view_by_name".into(), by_name),
            ("view_all".into(), all),
        ]),
    };

    pollster::block_on(async {
        let data = service.run_dashboard(&execution).await.expect("dashboard");
        assert_eq!(data.widgets.len(), 4);

        let DashboardWidgetData::Metric { value, is_null, .. } = &data.widgets[0] else {
            panic!("expected total metric");
        };
        assert!(!is_null);
        let total = value
            .as_deref()
            .expect("metric value")
            .parse::<f64>()
            .expect("number");
        assert!((total - 1250.0).abs() < 0.001);

        let DashboardWidgetData::Chart {
            points, truncated, ..
        } = &data.widgets[1]
        else {
            panic!("expected chart");
        };
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].full, "ACME");
        assert!((points[0].value - 1250.0).abs() < 0.001);
        assert!(!truncated);

        let DashboardWidgetData::Metric { value, .. } = &data.widgets[2] else {
            panic!("expected count metric");
        };
        assert_eq!(value.as_deref(), Some("1"));

        assert_eq!(
            data.widgets[3].error().map(|error| error.code.as_str()),
            Some("view_not_found")
        );

        let page = service.list_datasets(50, None).await.expect("datasets");
        assert_eq!(page.total, 1);

        let missing = DashboardExecution {
            dashboard: DashboardDetails {
                dashboard_id: "dash_missing".into(),
                title: "Missing".into(),
                dataset_id: "ds_missing".into(),
                columns: 2,
                filters: Vec::new(),
                widgets: Vec::new(),
            },
            views: HashMap::new(),
        };
        assert!(matches!(
            service.run_dashboard(&missing).await,
            Err(ServiceError::DatasetNotFound(_))
        ));
    });
}

#[test]
fn dashboard_sql_widgets_read_result_columns_and_filters() {
    let service = imported();
    let sql = "SELECT name AS label, amount FROM ds_basic ORDER BY amount DESC";
    pollster::block_on(async {
        let columns = service.widget_sql_schema(sql).await.expect("schema");
        assert_eq!(
            columns
                .iter()
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>(),
            ["label", "amount"]
        );
        assert!(matches!(
            service.widget_sql_schema("DELETE FROM ds_basic").await,
            Err(ServiceError::InvalidInput(_))
        ));

        let execution = DashboardExecution {
            dashboard: DashboardDetails {
                dashboard_id: "dash_sql_widgets".into(),
                title: "SQL widgets".into(),
                dataset_id: "ds_basic".into(),
                columns: 2,
                filters: vec![Filter {
                    column: "label".into(),
                    op: FilterOp::Eq,
                    value: "ACME".into(),
                }],
                widgets: vec![
                    DashboardWidgetDetails {
                        widget_id: "widget_value".into(),
                        kind: DashboardWidgetKind::Metric,
                        title: "Value".into(),
                        view_id: String::new(),
                        analytics: None,
                        measure: String::new(),
                        sql: Some(sql.into()),
                        column: "amount".into(),
                        label: String::new(),
                        value: String::new(),
                        chart: Default::default(),
                        layout: None,
                    },
                    DashboardWidgetDetails {
                        widget_id: "widget_chart".into(),
                        kind: DashboardWidgetKind::Chart,
                        title: "Chart".into(),
                        view_id: String::new(),
                        analytics: None,
                        measure: String::new(),
                        sql: Some(sql.into()),
                        column: String::new(),
                        label: "label".into(),
                        value: "amount".into(),
                        chart: Default::default(),
                        layout: None,
                    },
                ],
            },
            views: HashMap::new(),
        };
        let data = service.run_dashboard(&execution).await.expect("dashboard");
        let DashboardWidgetData::Metric { value, .. } = &data.widgets[0] else {
            panic!("expected metric");
        };
        assert_eq!(
            value
                .as_deref()
                .expect("value")
                .parse::<f64>()
                .expect("number"),
            1250.0
        );
        let DashboardWidgetData::Chart { points, .. } = &data.widgets[1] else {
            panic!("expected chart");
        };
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].full, "ACME");
        assert_eq!(
            service
                .list_datasets(50, None)
                .await
                .expect("datasets")
                .total,
            1
        );
    });
}

#[test]
fn dashboard_charts_bound_categories_and_keep_line_series_aligned() {
    let service = imported();
    let sql = "SELECT 'Day ' || i AS day, CASE WHEN i = 3 THEN NULL ELSE i END AS clients,
        CASE WHEN i > 3 THEN i * 2 END AS visits FROM range(1, 26) t(i) ORDER BY i";
    let mut execution = DashboardExecution {
        dashboard: serde_json::from_value(serde_json::json!({
            "dashboard_id": "dash_calendar", "title": "Calendar", "dataset_id": "ds_basic",
            "columns": 1, "filters": [], "widgets": [{
                "widget_id": "widget_calendar", "kind": "chart", "title": "Days",
                "sql": sql, "label": "day", "value": "clients"
            }]
        }))
        .expect("legacy dashboard"),
        views: HashMap::new(),
    };
    pollster::block_on(async {
        let legacy = service
            .run_dashboard(&execution)
            .await
            .expect("legacy dashboard");
        assert!(
            matches!(&legacy.widgets[0], DashboardWidgetData::Chart { points, line: None, truncated: true, .. }
            if points.len() == 11 && points.last().unwrap().label == "Day 12")
        );

        execution.dashboard.widgets[0].chart = DashboardChart {
            kind: DashboardChartKind::VerticalBar,
            limit: 26,
            ..DashboardChart::default()
        };
        let data = service.run_dashboard(&execution).await.expect("columns");
        assert!(
            matches!(&data.widgets[0], DashboardWidgetData::Chart { points, truncated: false, .. }
            if points.len() == 24 && points.last().unwrap().label == "Day 25")
        );

        execution.dashboard.widgets[0].chart = DashboardChart {
            kind: DashboardChartKind::Line,
            limit: 20,
            extra_series: vec!["visits".to_owned()],
        };
        let data = service.run_dashboard(&execution).await.expect("lines");
        let DashboardWidgetData::Chart {
            line: Some(line),
            shown,
            truncated,
            ..
        } = &data.widgets[0]
        else {
            panic!("expected line chart");
        };
        assert_eq!(line.series, ["clients", "visits"]);
        assert_eq!((*shown, *truncated), (20, true));
        assert_eq!(line.points[1].values, [Some(2.), None]);
        assert_eq!(line.points[2].values, [None, None]);
        assert_eq!(line.points[3].values, [Some(4.), Some(8.)]);
        assert_eq!(line.points.last().unwrap().label, "Day 20");

        let widget = &mut execution.dashboard.widgets[0];
        widget.chart = DashboardChart {
            kind: DashboardChartKind::Pie,
            ..DashboardChart::default()
        };
        widget.sql = Some("SELECT i AS day, i AS clients FROM range(3) t(i)".into());
        let data = service.run_dashboard(&execution).await.expect("pie");
        assert!(matches!(
            &data.widgets[0],
            DashboardWidgetData::Chart {
                shown: 2,
                error: None,
                ..
            }
        ));
        execution.dashboard.widgets[0].sql = Some("SELECT 1 AS day, -1 AS clients".into());
        let data = service
            .run_dashboard(&execution)
            .await
            .expect("negative pie");
        assert_eq!(data.widgets[0].error().unwrap().code, "pie_negative");
    });
}

#[test]
fn dashboard_stacked_columns_return_segment_counts_and_reject_negative_values() {
    let service = imported();
    let dashboard: DashboardDetails = serde_json::from_value(serde_json::json!({
        "dashboard_id": "dash_share", "title": "Share", "dataset_id": "ds_basic",
        "columns": 1, "filters": [], "widgets": [{
            "widget_id": "widget_share", "kind": "chart", "title": "Daily share",
            "sql": "SELECT * FROM (VALUES (1, 2, 6), (2, 0, 0), (3, 5, NULL), (4, 1, -3)) t(day, streak, others) ORDER BY day",
            "label": "day", "value": "streak",
            "chart": {"kind": "stacked_percent", "limit": 3, "extra_series": ["others"]}
        }]
    })).expect("stacked dashboard");
    let mut execution = DashboardExecution {
        dashboard,
        views: HashMap::new(),
    };
    pollster::block_on(async {
        let data = service
            .run_dashboard(&execution)
            .await
            .expect("stacked data");
        let DashboardWidgetData::Chart {
            stacked: Some(stacked),
            shown: 3,
            truncated: true,
            line: None,
            ..
        } = &data.widgets[0]
        else {
            panic!("expected three stacked columns: {:?}", data.widgets[0]);
        };
        assert_eq!(stacked.series, ["streak", "others"]);
        assert_eq!(stacked.points[0].values, [Some(2.), Some(6.)]);
        assert_eq!(stacked.points[1].values, [Some(0.), Some(0.)]);
        assert_eq!(stacked.points[2].values, [Some(5.), None]);
        execution.dashboard.widgets[0].chart.limit = 4;
        let data = service
            .run_dashboard(&execution)
            .await
            .expect("negative segment");
        assert_eq!(data.widgets[0].error().unwrap().code, "stacked_negative");
    });
}

#[test]
fn dashboard_line_uses_grouped_aggregate_aliases_and_the_analysis_limit() {
    let service = imported();
    let dashboard = serde_json::from_value(serde_json::json!({
        "dashboard_id": "dash_grouped", "title": "Grouped", "dataset_id": "ds_basic",
        "columns": 1, "filters": [], "widgets": [{
            "widget_id": "widget_grouped", "kind": "chart", "title": "Grouped values",
            "measure": "clients",
            "analytics": {
                "group_by": ["id"], "limit": 2,
                "sort": {"column": "id", "descending": false},
                "aggregates": [
                    {"function": "count", "column": "", "alias": "clients"},
                    {"function": "sum", "column": "id", "alias": "total"}
                ]
            },
            "chart": {"kind": "line", "limit": 25, "extra_series": ["total"]}
        }]
    }))
    .expect("grouped dashboard");
    let execution = DashboardExecution {
        dashboard,
        views: HashMap::new(),
    };
    let data = pollster::block_on(service.run_dashboard(&execution)).expect("grouped line");
    let DashboardWidgetData::Chart {
        line: Some(line),
        shown: 2,
        truncated: false,
        ..
    } = &data.widgets[0]
    else {
        panic!(
            "expected line chart limited by analysis: {:?}",
            data.widgets[0]
        );
    };
    assert_eq!(line.series, ["clients", "total"]);
    assert_eq!(line.points[1].values, [Some(1.), Some(2.)]);
}
