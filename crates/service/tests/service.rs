use std::path::PathBuf;
use std::sync::Arc;

use csvx_engine::EngineHandle;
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
