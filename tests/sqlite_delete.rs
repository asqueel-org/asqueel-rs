use asqueel::{
    asqueel,
    hooks::{Record, WriteError, WriteHooks},
};
use rusqlite::Connection;
use serde_json::json;
use std::cell::Cell;

#[test]
fn post_delete_error_requires_rollback_of_the_whole_transaction() {
    let source = asqueel!(db [packages [package { name: "sales" } [
        table { name: "customer", pkey: "id" } [
            column { name: "id", sqlname: "customer key" }, column { name: "name" },
        ],
    ]]])
    .unwrap();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE sales_customer ("customer key" INTEGER PRIMARY KEY, name TEXT);
                        INSERT INTO sales_customer VALUES (0, 'original');
                        BEGIN;
                        UPDATE sales_customer SET name='pending' WHERE "customer key"=0;"#,
    )
    .unwrap();
    let mut db = asqueel::SqliteSession::from_connection(db);
    let post_calls = Cell::new(0);
    let mut hooks = WriteHooks::new(&source);
    hooks
        .register("sales.customer", "trigger_onDeleted", |_, _| {
            post_calls.set(post_calls.get() + 1);
            Err("post-delete hook failure".into())
        })
        .unwrap();
    let record = |id| Record::from_iter([("id".into(), json!(id))]);
    let failure = hooks
        .delete_sqlite(&mut db, "sales.customer", record(0))
        .unwrap_err();
    assert_eq!(failure.to_string(), "post-delete hook failure");
    assert!(matches!(
        db.commit(),
        Err(asqueel::SessionError::RollbackOnly)
    ));
    db.rollback().unwrap();
    let restored =
        asqueel::CompiledQuery::new("SELECT name FROM sales_customer".into(), Default::default());
    assert_eq!(
        db.query_map(&restored, |r| r.get::<_, String>(0)).unwrap(),
        ["original"]
    );
    let missing = hooks
        .delete_sqlite(&mut db, "sales.customer", record(1))
        .unwrap_err();
    assert!(matches!(
        missing,
        WriteError::DeleteRowCount { count: 0, .. }
    ));
    assert_eq!(post_calls.get(), 1);
    assert!(matches!(
        db.commit(),
        Err(asqueel::SessionError::RollbackOnly)
    ));
    db.rollback().unwrap();
}
