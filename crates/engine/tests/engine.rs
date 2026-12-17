use std::path::PathBuf;
use std::sync::Arc;

use csvx_engine::{
    ColumnSpec, EngineError, EngineHandle, Filter, FilterOp, GridQuery, SortKey,
    check_import_format,
};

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
fn saved_table_and_column_descriptions_persist_as_comments() {
    pollster::block_on(async {
        let dir = tempfile::tempdir().expect("tempdir");
        let database = dir.path().join("workspace.duckdb");
        let engine = EngineHandle::open(&database).expect("engine");
        let inspection = engine.inspect(fixture("basic.csv")).await.expect("inspect");
        engine
            .import(inspection.spec, "ds_notes_123".into())
            .await
            .expect("import");

        let description = "Заказы клиентов\nс 2026 года";
        engine
            .set_table_description("ds_notes_123".into(), description.into())
            .await
            .expect("table description");
        engine
            .set_column_description(
                "ds_notes_123".into(),
                "amount".into(),
                "Сумма заказа".into(),
            )
            .await
            .expect("column description");
        assert!(
            engine
                .set_column_description("ds_notes_123".into(), "missing".into(), "x".into())
                .await
                .is_err()
        );

        engine
            .run_sql(
                "CREATE TABLE \"Отчёт 2026\" AS SELECT 1 AS \"Сумма заказа\"",
                1,
            )
            .await
            .expect("quoted table");
        engine
            .set_table_description("Отчёт 2026".into(), "Квартальный отчёт".into())
            .await
            .expect("quoted table description");
        engine
            .set_column_description(
                "Отчёт 2026".into(),
                "Сумма заказа".into(),
                "Итог за квартал".into(),
            )
            .await
            .expect("quoted column description");
        let quoted = engine
            .saved_table_notes("Отчёт 2026".into())
            .await
            .expect("quoted notes");
        assert_eq!(quoted.description, "Квартальный отчёт");
        assert_eq!(quoted.columns[0].description, "Итог за квартал");

        let notes = engine
            .saved_table_notes("ds_notes_123".into())
            .await
            .expect("notes");
        assert_eq!(notes.description, description);
        assert_eq!(
            notes
                .columns
                .iter()
                .find(|column| column.name == "amount")
                .map(|column| column.description.as_str()),
            Some("Сумма заказа")
        );
        let saved = engine.saved_tables().await.expect("saved tables");
        assert_eq!(
            saved
                .iter()
                .find(|table| table.name == "ds_notes_123")
                .map(|table| table.description.as_str()),
            Some(description)
        );

        drop(engine);
        let reopened = EngineHandle::open(&database).expect("reopen");
        assert_eq!(
            reopened
                .saved_table_notes("ds_notes_123".into())
                .await
                .expect("reopened notes"),
            notes
        );
        reopened
            .set_table_description("ds_notes_123".into(), " ".into())
            .await
            .expect("clear table description");
        reopened
            .set_column_description("ds_notes_123".into(), "amount".into(), "".into())
            .await
            .expect("clear column description");
        let cleared = reopened
            .saved_table_notes("ds_notes_123".into())
            .await
            .expect("cleared notes");
        assert_eq!(cleared.description, "");
        assert_eq!(
            cleared
                .columns
                .iter()
                .find(|column| column.name == "amount")
                .map(|column| column.description.as_str()),
            Some("")
        );
    });
}

#[test]
fn renaming_a_saved_table_changes_the_title_not_the_name() {
    pollster::block_on(async {
        let dir = tempfile::tempdir().expect("tempdir");
        let database = dir.path().join("workspace.duckdb");
        {
            let engine = EngineHandle::open(&database).expect("engine");
            let inspection = engine.inspect(fixture("basic.csv")).await.expect("inspect");
            engine
                .import(inspection.spec, "ds_rename_123".into())
                .await
                .expect("import");
            engine
                .rename_saved_table("ds_rename_123".into(), "Продажи за квартал".into())
                .await
                .expect("rename");
            assert!(
                engine
                    .rename_saved_table("ds_rename_123".into(), "  ".into())
                    .await
                    .is_err()
            );
            let tables = engine.saved_tables().await.expect("tables");
            let renamed = tables
                .iter()
                .find(|table| table.name == "ds_rename_123")
                .expect("renamed table");
            assert_eq!(renamed.title, "Продажи за квартал");
            let info = engine
                .saved_table_info("ds_rename_123".into())
                .await
                .expect("info");
            assert_eq!(info.name, "ds_rename_123");
            assert_eq!(info.rows, 3);
        }
        let reopened = EngineHandle::open(&database).expect("reopen");
        let tables = reopened.saved_tables().await.expect("reopened tables");
        assert_eq!(tables[0].title, "Продажи за квартал");

        reopened
            .run_sql("CREATE TABLE ds_sql_77 AS SELECT 1 AS id", 1)
            .await
            .expect("create table");
        reopened
            .rename_saved_table("ds_sql_77".into(), "SQL dataset".into())
            .await
            .expect("rename sql table");
        let tables = reopened.saved_tables().await.expect("tables");
        assert_eq!(
            tables
                .iter()
                .find(|table| table.name == "ds_sql_77")
                .map(|table| table.title.as_str()),
            Some("SQL dataset")
        );
    });
}

#[test]
fn catalog_lists_tables_views_and_temp_tables() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let inspection = pollster::block_on(engine.inspect(fixture("basic.csv"))).expect("inspect");

    pollster::block_on(async {
        engine
            .import(inspection.spec, "ds_basic".into())
            .await
            .expect("import");
        for sql in [
            "CREATE TABLE ds_extra AS SELECT 1 AS n",
            "CREATE VIEW ds_view AS SELECT 'x' AS label",
            "CREATE TEMP TABLE ds_temp AS SELECT 2 AS t",
        ] {
            engine.run_sql(sql, 1).await.expect("create object");
        }

        let catalog = engine.catalog().await.expect("catalog");
        assert!(
            catalog
                .tables
                .iter()
                .all(|table| table.name != "__csvx_imports"),
            "import bookkeeping must stay hidden"
        );
        assert!(
            catalog.tables.iter().all(|table| !table.columns.is_empty()),
            "catalog must not expose objects without columns"
        );

        let basic = catalog
            .tables
            .iter()
            .find(|table| table.name == "ds_basic")
            .expect("imported table");
        assert!(!basic.temporary);
        assert_eq!(basic.columns.len(), 5);
        assert_eq!(basic.columns[0].name, "id");
        assert_eq!(basic.columns[1].duck_type, "VARCHAR");

        let view = catalog
            .tables
            .iter()
            .find(|table| table.name == "ds_view")
            .expect("view");
        assert_eq!(view.columns[0].name, "label");

        let temporary = catalog
            .tables
            .iter()
            .find(|table| table.name == "ds_temp")
            .expect("temp table");
        assert!(temporary.temporary);
        assert_eq!(temporary.columns[0].name, "t");
    });
}

#[test]
fn saved_tables_survive_reopening_and_can_be_deleted_without_touching_csv() {
    let dir = tempfile::tempdir().expect("tempdir");
    let database = dir.path().join("workspace.duckdb");
    let source = dir.path().join("Отчёт за декабрь.csv");
    let contents = std::fs::read(fixture("basic.csv")).expect("read fixture");
    std::fs::write(&source, &contents).expect("write fixture");

    pollster::block_on(async {
        let engine = EngineHandle::open(&database).expect("engine");
        let inspection = engine.inspect(&source).await.expect("inspect");
        engine
            .import(inspection.spec, "ds_report_123".into())
            .await
            .expect("import");
        for sql in [
            "CREATE TABLE ds_old_42 AS SELECT 1 AS id",
            r#"CREATE TABLE "Продажи 2026" AS SELECT 'ok' AS label"#,
            "CREATE TEMP TABLE temp_result AS SELECT 1 AS id",
        ] {
            engine.run_sql(sql, 1).await.expect("create table");
        }
        let tables = engine.saved_tables().await.expect("list tables");
        assert_eq!(tables.len(), 3);
        assert!(
            tables
                .iter()
                .any(|table| table.title == "Отчёт за декабрь.csv")
        );
        assert!(tables.iter().any(|table| table.title == "old"));
        assert!(
            engine
                .delete_saved_table("temp_result".into())
                .await
                .is_err()
        );
        assert!(
            engine
                .delete_saved_table("__csvx_imports".into())
                .await
                .is_err()
        );
        drop(engine);

        let engine = EngineHandle::open(&database).expect("reopen");
        assert_eq!(engine.saved_tables().await.expect("reopened list"), tables);
        let imported = engine
            .saved_table_info("ds_report_123".into())
            .await
            .expect("reopen import");
        assert_eq!(imported.rows, 3);
        let created = engine
            .saved_table_info("Продажи 2026".into())
            .await
            .expect("reopen SQL table");
        let page = engine
            .page(&created.name, created.columns, 0, 1)
            .await
            .expect("page");
        assert_eq!(page.rows[0][0].as_deref(), Some("ok"));

        engine
            .delete_saved_table(imported.name.clone())
            .await
            .expect("delete");
        assert!(engine.saved_table_info(imported.name).await.is_err());
        assert_eq!(
            engine
                .saved_tables()
                .await
                .expect("list after deletion")
                .len(),
            2
        );
        assert_eq!(std::fs::read(source).expect("original CSV"), contents);
    });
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
fn replacing_a_dataset_preserves_identity_notes_and_rolls_back_errors() {
    pollster::block_on(async {
        let dir = tempfile::tempdir().expect("tempdir");
        let database = dir.path().join("workspace.duckdb");
        let engine = EngineHandle::open(&database).expect("engine");
        let original = engine.inspect(fixture("basic.csv")).await.expect("inspect");
        let info = engine
            .import(original.spec.clone(), "ds_update_123".into())
            .await
            .expect("import");
        engine
            .rename_saved_table("ds_update_123".into(), "Продажи".into())
            .await
            .expect("rename");
        engine
            .set_table_description("ds_update_123".into(), "Старое описание".into())
            .await
            .expect("table description");
        engine
            .set_column_description(
                "ds_update_123".into(),
                "name".into(),
                "Название клиента".into(),
            )
            .await
            .expect("column description");

        let replacement = dir.path().join("replacement.csv");
        let mut contents = std::fs::read_to_string(fixture("basic.csv")).expect("read");
        // A Windows checkout may use CRLF. Keep the appended row in the same
        // style: DuckDB's CSV sniffer rejects a file with mixed line endings.
        let newline = if contents.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        contents.push_str(newline);
        contents.push_str("4,Delta,42.50,2026-01-04 12:00:00,plain");
        contents.push_str(newline);
        std::fs::write(&replacement, &contents).expect("write replacement");
        let incoming = engine
            .inspect(&replacement)
            .await
            .expect("inspect replacement");
        assert_eq!(
            check_import_format(&info.columns, &incoming.spec.columns),
            Default::default(),
            "the replacement file matches the dataset schema"
        );
        let replaced = engine
            .replace_import(incoming.spec, "ds_update_123".into())
            .await
            .expect("replace");
        assert_eq!(replaced.name, "ds_update_123");
        assert_eq!(replaced.rows, 4);

        let tables = engine.saved_tables().await.expect("tables");
        let saved = tables
            .iter()
            .find(|table| table.name == "ds_update_123")
            .expect("saved dataset");
        assert_eq!(saved.title, "Продажи");
        assert_eq!(saved.description, "Старое описание");
        let notes = engine
            .saved_table_notes("ds_update_123".into())
            .await
            .expect("notes");
        assert_eq!(
            notes
                .columns
                .iter()
                .find(|column| column.name == "name")
                .map(|column| column.description.as_str()),
            Some("Название клиента")
        );
        let page = engine
            .page("ds_update_123", replaced.columns.clone(), 0, 10)
            .await
            .expect("page");
        assert_eq!(page.rows.len(), 4);
        assert_eq!(page.rows[3][1].as_deref(), Some("Delta"));

        // A file with a new column is compatible and keeps existing notes.
        let with_region = dir.path().join("region.csv");
        std::fs::write(
            &with_region,
            "id,name,amount,created_at,note,region\n\
             1,ACME,1250.00,2026-01-02 10:15:00,hello,EU\n\
             2,Beta LLC,980.50,2026-01-02 10:16:00,,EU\n\
             3,Gamma Inc.,0.00,2026-01-03 09:00:00,line break,EU\n\
             4,Delta,42.50,2026-01-04 12:00:00,plain,EU\n",
        )
        .expect("write region file");
        let region_inspection = engine.inspect(&with_region).await.expect("inspect region");
        let check = check_import_format(&replaced.columns, &region_inspection.spec.columns);
        assert!(check.is_compatible(), "{check:?}");
        assert_eq!(check.added.len(), 1);
        let region = engine
            .replace_import(region_inspection.spec.clone(), "ds_update_123".into())
            .await
            .expect("replace with new column");
        assert!(region.columns.iter().any(|column| column.name == "region"));
        assert_eq!(region.rows, 4);
        let notes = engine
            .saved_table_notes("ds_update_123".into())
            .await
            .expect("notes after new column");
        assert_eq!(notes.description, "Старое описание");
        assert_eq!(
            notes
                .columns
                .iter()
                .find(|column| column.name == "name")
                .map(|column| column.description.as_str()),
            Some("Название клиента")
        );

        // A missing column is rejected before the table changes.
        let missing = dir.path().join("missing.csv");
        std::fs::write(&missing, "id,name\n1,ACME\n").expect("write missing");
        let missing_inspection = engine.inspect(&missing).await.expect("inspect missing");
        assert!(
            engine
                .replace_import(missing_inspection.spec, "ds_update_123".into())
                .await
                .is_err()
        );

        // A type change is rejected before the table changes.
        let changed = dir.path().join("changed.csv");
        std::fs::write(
            &changed,
            "id,name,amount,created_at,note,region\n1,ACME,not-a-number,2026-01-02 10:15:00,x,EU\n",
        )
        .expect("write changed");
        let changed_inspection = engine.inspect(&changed).await.expect("inspect changed");
        assert!(
            engine
                .replace_import(changed_inspection.spec, "ds_update_123".into())
                .await
                .is_err()
        );

        // A data error during the import rolls back to the previous table.
        let broken = dir.path().join("broken.csv");
        std::fs::write(
            &broken,
            "id,name,amount,created_at,note,region\n1,ACME,not-a-number,2026-01-02 10:15:00,x,EU\n1,Beta,1.0,2026-01-02 10:15:00,x,EU\n1,Gamma,2.0,2026-01-02 10:15:00,x,EU\n1,Delta,3.0,2026-01-02 10:15:00,x,EU\n1,Epsilon,4.0,2026-01-02 10:15:00,x,EU\n",
        )
        .expect("write broken");
        let mut broken_spec = region_inspection.spec.clone();
        broken_spec.path = broken.to_string_lossy().into_owned();
        assert!(
            engine
                .replace_import(broken_spec, "ds_update_123".into())
                .await
                .is_err()
        );
        let current = engine
            .saved_table_info("ds_update_123".into())
            .await
            .expect("info after failed replacement");
        assert_eq!(current.rows, 4);
        let page = engine
            .page("ds_update_123", current.columns.clone(), 0, 10)
            .await
            .expect("page after rollback");
        assert_eq!(page.rows.len(), 4);
        let notes = engine
            .saved_table_notes("ds_update_123".into())
            .await
            .expect("notes after rollback");
        assert_eq!(notes.description, "Старое описание");
    });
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
fn contains_filter_search_and_export_treat_like_metacharacters_as_text() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    pollster::block_on(engine.run_sql(
        "CREATE TABLE ds_literal AS SELECT * FROM (VALUES ('20% off_$'), ('20X offXY')) t(label)",
        0,
    ))
    .expect("create sample");
    let columns = vec![csvx_engine::ColumnSpec {
        name: "label".into(),
        duck_type: "VARCHAR".into(),
    }];
    let query = GridQuery {
        filters: vec![Filter {
            column: "label".into(),
            op: FilterOp::Contains,
            value: "% off_$".into(),
        }],
        ..GridQuery::default()
    };
    for query in [
        query,
        GridQuery {
            search: "% off_$".into(),
            ..GridQuery::default()
        },
    ] {
        let page = pollster::block_on(engine.page_query(
            "ds_literal",
            columns.clone(),
            query.clone(),
            0,
            10,
        ))
        .expect("page");
        assert_eq!(page.rows, vec![vec![Some("20% off_$".into())]]);

        let folder = tempfile::tempdir().expect("tempdir");
        let output = folder.path().join("filtered.csv");
        pollster::block_on(engine.export_table_csv("ds_literal", columns.clone(), query, &output))
            .expect("export");
        assert_eq!(
            std::fs::read_to_string(output).expect("csv"),
            "label\n20% off_$\n"
        );
    }
}

#[test]
fn row_numbers_and_ranges_follow_the_current_order_and_multiple_filters() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        let inspection = engine.inspect(fixture("basic.csv")).await.unwrap();
        let info = engine
            .import(inspection.spec, "ds_rows".into())
            .await
            .unwrap();
        let page = engine
            .page_query(
                "ds_rows",
                info.columns.clone(),
                GridQuery {
                    sort: Some(SortKey::row_number(true)),
                    ..GridQuery::default()
                },
                1,
                2,
            )
            .await
            .unwrap();
        assert_eq!(page.row_numbers, [2, 1]);

        let query = GridQuery {
            filters: vec![
                Filter::all_columns("a".into()),
                Filter {
                    column: "name".into(),
                    op: FilterOp::Contains,
                    value: "beta".into(),
                },
            ],
            sort: Some(SortKey::row_number(true)),
            ..GridQuery::default()
        };
        let page = engine
            .page_query("ds_rows", info.columns.clone(), query.clone(), 0, 10)
            .await
            .unwrap();
        assert_eq!(page.row_numbers, [2]);
        assert_eq!(
            engine
                .count_query("ds_rows", info.columns.clone(), query)
                .await
                .unwrap(),
            1
        );

        engine
            .run_sql("DELETE FROM ds_rows WHERE id = 2", 0)
            .await
            .unwrap();
        let page = engine
            .page_query("ds_rows", info.columns.clone(), GridQuery::default(), 1, 1)
            .await
            .unwrap();
        assert_eq!(page.row_numbers, [3]);
        assert_eq!(page.rows[0][0].as_deref(), Some("3"));

        engine
            .run_sql("CREATE TABLE ds_shadow(rowid VARCHAR)", 0)
            .await
            .unwrap();
        engine
            .run_sql("INSERT INTO ds_shadow VALUES ('c'), ('a'), ('b')", 0)
            .await
            .unwrap();
        let columns = vec![ColumnSpec {
            name: "rowid".into(),
            duck_type: "VARCHAR".into(),
        }];
        let page = engine
            .page_query("ds_shadow", columns, GridQuery::default(), 1, 2)
            .await
            .unwrap();
        assert_eq!(page.row_numbers, [2, 3]);
        assert_eq!(page.rows[0][0].as_deref(), Some("a"));
    });
}

#[test]
fn sql_result_keeps_scalar_column_types() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        let result = engine
            .run_sql(
                "SELECT TIMESTAMP '2026-10-07 17:38:09' AS ts,
                        DATE '2026-10-07' AS d,
                        1.25::DECIMAL(10,2) AS amount,
                        42::INTEGER AS n,
                        true AS flag,
                        'x' AS label",
                10,
            )
            .await
            .unwrap();
        assert_eq!(
            result.column_types,
            [
                "TIMESTAMP",
                "DATE",
                "DECIMAL(10,2)",
                "INTEGER",
                "BOOLEAN",
                "VARCHAR"
            ]
        );

        let snapshot = engine.store_result(Arc::new(result)).await.unwrap();
        let types: Vec<&str> = snapshot
            .info
            .columns
            .iter()
            .map(|column| column.duck_type.as_str())
            .collect();
        assert_eq!(
            types,
            [
                "TIMESTAMP",
                "DATE",
                "DECIMAL(10,2)",
                "INTEGER",
                "BOOLEAN",
                "VARCHAR"
            ]
        );
        let page = engine
            .page(&snapshot.info.name, snapshot.info.columns.clone(), 0, 10)
            .await
            .unwrap();
        assert_eq!(page.rows[0][0].as_deref(), Some("2026-10-07 17:38:09"));
    });
}

#[test]
fn sql_result_keeps_temporal_types_and_formats_timestamptz() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        let result = engine
            .run_sql(
                "SELECT TIME '17:38:09' AS t,
                        TIMESTAMPTZ '2024-03-31 01:30:00+00:00' AS zoned",
                10,
            )
            .await
            .unwrap();
        assert_eq!(result.column_types, ["TIME", "TIMESTAMPTZ"]);
        assert_eq!(result.rows[0][0].as_deref(), Some("17:38:09"));
        let zoned = result.rows[0][1].as_deref().expect("formatted timestamptz");
        assert!(zoned.contains('T'), "{zoned}");
        assert!(!zoned.starts_with("ERROR:"), "{zoned}");

        let snapshot = engine.store_result(Arc::new(result)).await.unwrap();
        let types: Vec<&str> = snapshot
            .info
            .columns
            .iter()
            .map(|column| column.duck_type.as_str())
            .collect();
        assert_eq!(types, ["TIME", "TIMESTAMPTZ"]);
        let page = engine
            .page(&snapshot.info.name, snapshot.info.columns.clone(), 0, 10)
            .await
            .unwrap();
        assert_eq!(page.rows[0][0].as_deref(), Some("17:38:09"));
        let zoned = page.rows[0][1].as_deref().expect("snapshot timestamptz");
        assert!(!zoned.is_empty() && !zoned.starts_with("ERROR:"), "{zoned}");
    });
}

#[test]
fn sql_result_survives_a_temporal_value_that_arrow_cannot_format() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        let result = engine
            .run_sql("SELECT TIMESTAMPTZ 'infinity' AS edge, 42 AS answer", 10)
            .await
            .unwrap();
        assert_eq!(result.column_types, ["TIMESTAMPTZ", "INTEGER"]);
        assert_eq!(result.rows[0][0].as_deref(), Some("infinity"));
        assert_eq!(result.rows[0][1].as_deref(), Some("42"));

        let snapshot = engine.store_result(Arc::new(result)).await.unwrap();
        assert_eq!(snapshot.info.columns[0].duck_type, "TIMESTAMPTZ");
        let page = engine
            .page(&snapshot.info.name, snapshot.info.columns.clone(), 0, 10)
            .await
            .unwrap();
        assert_eq!(page.rows[0][0].as_deref(), Some("infinity"));
        assert_eq!(page.rows[0][1].as_deref(), Some("42"));

        let result = engine
            .run_sql(
                "SELECT TIMESTAMP '294247-01-10 04:00:54.775806' AS edge,
                        42 AS answer",
                10,
            )
            .await
            .unwrap();
        assert_eq!(result.column_types, ["TIMESTAMP", "INTEGER"]);
        assert_eq!(result.rows[0][0], None);
        assert_eq!(result.rows[0][1].as_deref(), Some("42"));

        let snapshot = engine.store_result(Arc::new(result)).await.unwrap();
        assert_eq!(snapshot.info.columns[0].duck_type, "TIMESTAMP");
        let page = engine
            .page(&snapshot.info.name, snapshot.info.columns.clone(), 0, 10)
            .await
            .unwrap();
        assert_eq!(page.rows[0][0], None);
        assert_eq!(page.rows[0][1].as_deref(), Some("42"));
    });
}

#[test]
fn sql_result_keeps_imported_timestamp_type() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        let inspection = engine.inspect(fixture("basic.csv")).await.unwrap();
        engine
            .import(inspection.spec, "ds_basic".into())
            .await
            .unwrap();
        let result = engine.run_sql("SELECT * FROM ds_basic", 10).await.unwrap();
        assert_eq!(result.column_types[3], "TIMESTAMP");
        let snapshot = engine.store_result(Arc::new(result)).await.unwrap();
        assert_eq!(snapshot.info.columns[3].duck_type, "TIMESTAMP");
    });
}

#[test]
fn empty_visible_columns_still_page_and_sort_by_row_number() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        engine
            .run_sql("CREATE TABLE ds_empty(value INTEGER)", 0)
            .await
            .unwrap();
        engine
            .run_sql("INSERT INTO ds_empty VALUES (10), (20), (30)", 0)
            .await
            .unwrap();

        let page = engine
            .page_query("ds_empty", Vec::new(), GridQuery::default(), 1, 2)
            .await
            .unwrap();
        assert_eq!(page.rows, vec![Vec::new(), Vec::new()]);
        assert_eq!(page.row_numbers, [2, 3]);

        let query = GridQuery {
            sort: Some(SortKey::row_number(true)),
            ..GridQuery::default()
        };
        let page = engine
            .page_query("ds_empty", Vec::new(), query.clone(), 1, 1)
            .await
            .unwrap();
        assert_eq!(page.rows, vec![Vec::new()]);
        assert_eq!(page.row_numbers, [2]);

        let count = engine
            .count_query("ds_empty", Vec::new(), query)
            .await
            .unwrap();
        assert_eq!(count, 3);
    });
}

#[test]
fn sql_result_snapshot_retains_values_and_can_be_queried_and_sorted() {
    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().unwrap();
        let result = engine.run_sql(
            "SELECT amount AS total, amount::VARCHAR AS total, amount > 5 AS paid, NULL AS missing FROM (VALUES (10), (2)) t(amount) ORDER BY amount DESC",
            20_000,
        ).await.unwrap();
        assert_eq!(result.rows[0][0].as_deref(), Some("10"));
        assert_eq!(result.rows[0][3], None);
        let snapshot = engine.store_result(Arc::new(result)).await.unwrap();
        let info = &snapshot.info;
        assert_eq!(info.columns[0].duck_type, "INTEGER");
        let query = GridQuery {
            sort: Some(SortKey {
                column: "total".into(),
                descending: false,
            }),
            ..GridQuery::default()
        };
        let page = engine
            .page_query(&info.name, info.columns.clone(), query, 0, 10)
            .await
            .unwrap();
        assert_eq!(page.row_numbers, [2, 1]);
        assert_eq!(
            page.rows[0],
            [
                Some("2".into()),
                Some("2".into()),
                Some("false".into()),
                None
            ]
        );
        let sql = format!(
            "SELECT SUM(total) FROM {}",
            csvx_engine::sql::quote_ident(&info.name)
        );
        let result = engine.run_sql(sql, 1).await.unwrap();
        assert_eq!(result.rows[0][0].as_deref(), Some("12"));
        let name = info.name.clone();
        drop(snapshot);
        assert!(engine.count(name).await.is_err());
    });
}

#[test]
fn cancelling_a_running_query() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let engine = EngineHandle::open_in_memory().expect("engine");
    let handle = engine.clone();
    let done = Arc::new(AtomicBool::new(false));
    let finished = done.clone();
    let (started, started_rx) = async_channel::bounded(1);
    let canceller = std::thread::spawn(move || {
        // Wait until the engine thread has picked up the statement. An
        // interrupt delivered before the query reaches DuckDB can be cleared
        // when the statement starts, so keep interrupting until the run ends.
        if pollster::block_on(started_rx.recv()).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
        while !finished.load(Ordering::Relaxed) {
            handle.cancel();
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    let result = pollster::block_on(engine.run_sql_with_start(
        "CREATE TABLE t AS SELECT i FROM range(500000000) t(i)",
        10,
        Some(started),
    ));
    done.store(true, Ordering::Relaxed);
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
    pollster::block_on(engine.export_table_csv("ds_view_export", info.columns, query, &target))
        .expect("export");

    let text = std::fs::read_to_string(target).expect("read export");
    assert!(text.contains("ACME"));
    assert!(!text.contains("Beta LLC"));
}

#[test]
fn materialize_and_export_result() {
    let engine = EngineHandle::open_in_memory().expect("engine");
    let result = pollster::block_on(engine.materialize_sql(
        "WITH numbers AS (SELECT i FROM range(1000000) AS t(i)) SELECT i, i * 2 AS doubled FROM numbers ORDER BY i",
        1_000_000,
    ))
    .expect("materialize");
    assert_eq!(result.info.rows, 1_000_000);
    assert_eq!(result.info.columns.len(), 2);
    assert_eq!(result.info.columns[0].name, "i");

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("result.csv");
    let rows = pollster::block_on(engine.export_relation_csv(result.info.name.clone(), &path))
        .expect("export");
    assert_eq!(rows, 1_000_000);
    let csv = std::fs::read_to_string(&path).expect("read csv");
    assert_eq!(csv.lines().count(), 1_000_001);

    let too_large = pollster::block_on(engine.materialize_sql("SELECT * FROM range(10)", 5));
    assert!(matches!(
        too_large,
        Err(EngineError::ResultTooLarge {
            rows: 6,
            max_rows: 5
        })
    ));
}

#[test]
fn analytics_and_profile_sql_run_on_duckdb() {
    use csvx_engine::analytics::{
        Aggregate, AggregateFn, AnalyticsQuery, AnalyticsSort, analytics_sql,
    };

    pollster::block_on(async {
        let engine = EngineHandle::open_in_memory().expect("engine");
        engine
            .run_sql(
                "CREATE TABLE ds_stats AS SELECT * FROM (VALUES
                    ('north', 10, 2), ('north', 5, 1), ('south', 7, 3)) t(region, amount, items)",
                0,
            )
            .await
            .expect("create");
        let columns = vec![
            ColumnSpec {
                name: "region".into(),
                duck_type: "VARCHAR".into(),
            },
            ColumnSpec {
                name: "amount".into(),
                duck_type: "INTEGER".into(),
            },
            ColumnSpec {
                name: "items".into(),
                duck_type: "INTEGER".into(),
            },
        ];
        let query = AnalyticsQuery {
            group_by: vec!["region".into()],
            aggregates: vec![
                Aggregate {
                    function: AggregateFn::Sum,
                    column: "amount".into(),
                    alias: "total".into(),
                },
                Aggregate {
                    function: AggregateFn::Avg,
                    column: "items".into(),
                    alias: "avg_items".into(),
                },
            ],
            sort: Some(AnalyticsSort {
                column: "total".into(),
                descending: true,
            }),
            ..AnalyticsQuery::default()
        };
        let sql = analytics_sql("ds_stats", &columns, &query).expect("analytics sql");
        let result = engine.run_sql(sql, 10).await.expect("run analytics");
        assert_eq!(result.columns, ["region", "total", "avg_items"]);
        assert_eq!(result.rows[0][0].as_deref(), Some("north"));
        assert_eq!(result.rows[0][1].as_deref(), Some("15"));
        assert_eq!(result.rows[1][0].as_deref(), Some("south"));
        assert_eq!(result.rows[1][1].as_deref(), Some("7"));

        let summary = engine
            .run_sql(csvx_engine::sql::summarize_sql("ds_stats"), 10)
            .await
            .expect("summarize");
        assert!(summary.columns.iter().any(|name| name == "null_percentage"));
        assert_eq!(summary.rows.len(), 3);

        let counts = engine
            .run_sql(
                csvx_engine::sql::null_count_sql("ds_stats", "amount").expect("count sql"),
                10,
            )
            .await
            .expect("null count");
        assert_eq!(counts.rows[0][0].as_deref(), Some("3"));
        assert_eq!(counts.rows[0][1].as_deref(), Some("3"));

        let histogram = engine
            .run_sql(
                csvx_engine::sql::histogram_sql("ds_stats", "amount", 10).expect("histogram sql"),
                100,
            )
            .await
            .expect("histogram");
        assert!(!histogram.rows.is_empty());
        assert_eq!(histogram.columns, ["lo", "hi", "bin", "count"]);
    });
}
