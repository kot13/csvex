use std::path::PathBuf;
use std::sync::Arc;

use csvx_engine::analytics::{Aggregate, AggregateFn, AnalyticsQuery, AnalyticsSort};
use csvx_engine::{EngineHandle, Filter, FilterOp, GridQuery};
use csvx_service::{QueryService, ResultSource, ServiceError};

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
