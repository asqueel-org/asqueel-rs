use asqueel::{
    asqueel,
    hooks::{Record, WriteHooks},
};
use rusqlite::Connection;
use serde_json::json;

#[test]
fn old_key_selects_the_row_and_post_hook_failure_requires_session_rollback() {
    let source = asqueel!(db [packages [package { name: "sales" } [
        table { name: "customer", pkey: "id" } [
            column { name: "id", sqlname: "customer key" },
            column { name: "name", sqlname: "display name" },
        ],
    ]]])
    .unwrap();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE sales_customer ("customer key" INTEGER PRIMARY KEY, "display name" TEXT);
                        INSERT INTO sales_customer VALUES (0,'initial'), (1,'untouched');
                        BEGIN;"#,
    )
    .unwrap();
    let mut db = asqueel::SqliteSession::from_connection(db);
    let mut hooks = WriteHooks::new(&source);
    hooks
        .register_mut("sales.customer", "trigger_onUpdating", |_, ctx| {
            if let Some(old) = ctx.old_record.as_deref_mut() {
                old.insert("id".into(), json!(1));
            }
            Ok(())
        })
        .unwrap();
    hooks
        .register("sales.customer", "trigger_onUpdated", |r, ctx| {
            if let Some(old) = ctx.old_record.as_deref() {
                assert_eq!(old["id"], 1);
            }
            if r["name"] == "reject after SQL" {
                return Err("post hook rejected".into());
            }
            Ok(())
        })
        .unwrap();
    let mut old = Record::from_iter([("id".into(), json!(0))]);
    let patch = |name: &str| Record::from_iter([("name".into(), json!(name))]);
    hooks
        .update_sqlite(
            &mut db,
            "sales.customer",
            patch("O'Neil"),
            Some(&mut old),
            Some(&json!(1)),
        )
        .unwrap();
    assert_eq!(old["id"], 1);
    let names = asqueel::CompiledQuery::new(
        r#"SELECT "display name" FROM sales_customer ORDER BY "customer key""#.into(),
        Default::default(),
    );
    let read = |db: &mut asqueel::SqliteSession| db.query_map(&names, |r| r.get::<_, String>(0));
    assert_eq!(read(&mut db).unwrap(), ["O'Neil", "untouched"]);
    let error = hooks
        .update_sqlite(
            &mut db,
            "sales.customer",
            patch("reject after SQL"),
            None,
            Some(&json!(0)),
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "post hook rejected");
    assert!(matches!(
        db.commit(),
        Err(asqueel::SessionError::RollbackOnly)
    ));
    assert!(read(&mut db).is_err());
    db.rollback().unwrap();
    assert_eq!(read(&mut db).unwrap(), ["initial", "untouched"]);
}
