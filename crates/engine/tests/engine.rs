use std::path::PathBuf;

use csvx_engine::{EngineError, EngineHandle, Filter, FilterOp, GridQuery, SortKey};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn inspect_import_page_and_sql() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");

    assert_eq!(inspection.spec.columns.len(), 5);
    assert_eq!(inspection.preview.len(), 3);
    assert_eq!(inspection.preview[0][0].as_deref(), Some("1"));
    assert_eq!(inspection.spec.columns[0].name, "id");
    assert_eq!(inspection.spec.columns[1].duck_type, "VARCHAR");

    let table = "ds_basic".to_string();
    let info = pollster::block_on(engine.import(inspection.spec, table.clone())).expect("import");
    assert_eq!(info.rows, 3);

    let page =
        pollster::block_on(engine.page(table.clone(), info.columns.clone(), 0, 2)).expect("page");
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[1][1].as_deref(), Some("Beta LLC"));

    let count = pollster::block_on(engine.count(table.clone())).expect("count");
    assert_eq!(count, 3);

    let result =
        pollster::block_on(engine.run_sql("SELECT name, amount FROM ds_basic ORDER BY id", 100))
            .expect("sql");
    assert_eq!(result.columns, vec!["name", "amount"]);
    assert_eq!(result.rows.len(), 3);
    assert_eq!(result.rows[0][0].as_deref(), Some("ACME"));

    let truncated = pollster::block_on(engine.run_sql("SELECT * FROM ds_basic", 1)).expect("sql");
    assert!(truncated.truncated);
    assert_eq!(truncated.rows.len(), 1);
}

#[test]
fn semicolon_file_is_detected() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("semicolon.csv"))).expect("inspect");
    assert_eq!(inspection.spec.columns.len(), 3);
    assert_eq!(inspection.spec.delimiter, ';');
    assert_eq!(inspection.preview[0][1].as_deref(), Some("alpha"));
}

#[test]
fn export_writes_csv() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");
    pollster::block_on(engine.import(inspection.spec, "ds_export".into())).expect("import");

    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("out.csv");
    pollster::block_on(
        engine.export_csv("SELECT name, amount FROM ds_export ORDER BY id", &target),
    )
    .expect("export");

    let text = std::fs::read_to_string(target).expect("read export");
    assert!(text.contains("ACME"));
    assert!(text.contains("1250"));
}

#[test]
fn filters_sort_and_stats() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");
    let info =
        pollster::block_on(engine.import(inspection.spec, "ds_filtered".into())).expect("import");

    let query = GridQuery {
        filters: vec![Filter {
            column: "amount".into(),
            op: FilterOp::Gte,
            value: "1000".into(),
        }],
        search: String::new(),
        sort: Some(SortKey {
            column: "amount".into(),
            descending: true,
        }),
    };

    let count =
        pollster::block_on(engine.count_query("ds_filtered", info.columns.clone(), query.clone()))
            .expect("count");
    assert_eq!(count, 1);

    let page = pollster::block_on(engine.page_query(
        "ds_filtered",
        info.columns.clone(),
        query.clone(),
        0,
        50,
    ))
    .expect("page");
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0][1].as_deref(), Some("ACME"));

    let stats = pollster::block_on(engine.stats("ds_filtered", info.columns.clone(), query))
        .expect("stats");
    assert_eq!(stats.rows, 1);
    assert!(
        stats
            .sums
            .iter()
            .any(|sum| sum.value.as_deref().unwrap_or("").contains("1250"))
    );

    let search = GridQuery {
        search: "beta".into(),
        ..GridQuery::default()
    };
    let page =
        pollster::block_on(engine.page_query("ds_filtered", info.columns.clone(), search, 0, 50))
            .expect("search");
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0][1].as_deref(), Some("Beta LLC"));
}

#[test]
fn cancelling_a_running_query() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let handle = engine.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        handle.cancel();
    });

    let result = pollster::block_on(
        engine.run_sql("CREATE TABLE t AS SELECT i FROM range(500000000) t(i)", 10),
    );
    let _ = canceller.join();

    assert!(
        matches!(result, Err(EngineError::Cancelled)),
        "expected cancellation, got {result:?}"
    );
}


#[test]
fn export_table_view_with_filter() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");
    let info = pollster::block_on(engine.import(inspection.spec, "ds_view_export".into()))
        .expect("import");
    let query = GridQuery {
        filters: vec![Filter {
            column: "amount".into(),
            op: FilterOp::Gte,
            value: "1000".into(),
        }],
        search: String::new(),
        sort: Some(SortKey {
            column: "amount".into(),
            descending: true,
        }),
    };
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("view.csv");
    pollster::block_on(engine.export_table_csv(
        "ds_view_export",
        info.columns,
        query,
        &target,
    ))
    .expect("export");

    let text = std::fs::read_to_string(target).expect("read export");
    assert!(text.contains("ACME"));
    assert!(!text.contains("Beta LLC"));
}
