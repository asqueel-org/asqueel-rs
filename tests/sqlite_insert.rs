use asqueel::{
    asqueel,
    hooks::{InsertHooks, Record},
};
use rusqlite::Connection;
use serde_json::json;

#[test]
fn insert_binds_transformed_values_and_respects_the_callers_transaction() {
    let source = asqueel!(db [packages [package { name: "sales" } [
        table { name: "customer", pkey: "id" } [
            column { name: "id", dtype: "I" },
            column { name: "name", sqlname: "display name" },
        ],
    ]]])
    .unwrap();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE sales_customer (id INTEGER PRIMARY KEY, "display name" TEXT);
                        BEGIN;"#,
    )
    .unwrap();
    let mut db = asqueel::SqliteSession::from_connection(db);
    let mut hooks = InsertHooks::new(&source);
    hooks
        .register("sales.customer", "trigger_onInserting", |r, _| {
            r.insert("name".into(), json!("L'OREILLY"));
            Ok(())
        })
        .unwrap();
    let record = Record::from_iter([("id".into(), json!(1)), ("name".into(), json!("input"))]);
    hooks
        .insert_sqlite(&mut db, "sales.customer", record.clone())
        .unwrap();
    let names = asqueel::CompiledQuery::new(
        r#"SELECT "display name" FROM sales_customer"#.into(),
        Default::default(),
    );
    assert_eq!(
        db.query_map(&names, |r| r.get::<_, String>(0)).unwrap(),
        ["L'OREILLY"]
    );
    // A driver error rolls back the earlier insert too, and permits immediate reuse.
    assert!(matches!(
        hooks.insert_sqlite(&mut db, "sales.customer", record),
        Err(asqueel::hooks::InsertError::Sqlite(
            rusqlite::Error::SqliteFailure(_, _)
        ))
    ));
    assert!(db
        .query_map(&names, |r| r.get::<_, String>(0))
        .unwrap()
        .is_empty());
    db.commit().unwrap();
}
