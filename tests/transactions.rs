use asqueel::{
    hooks::{WriteError, WriteHooks},
    kw, CompiledQuery, FetchError, SessionError, SqliteSession, Table,
};
use genro_bag::genro_tytx::{Encoded, Transport};
use genro_bag::Bag;
use rusqlite::{Connection, Error as SqlError};
use serde_json::{json, Value};
use std::{error::Error, fs, path::PathBuf};

fn outcome(error: &(dyn Error + 'static)) -> Value {
    let mut current = Some(error);
    while let Some(err) = current {
        let db_error = match err.downcast_ref::<WriteError>() {
            Some(WriteError::Sqlite(e)) => Some(e),
            _ => match err.downcast_ref::<FetchError>() {
                Some(FetchError::Sqlite(e)) => Some(e),
                _ => match err.downcast_ref::<SessionError>() {
                    Some(SessionError::Sqlite(e)) => Some(e),
                    _ => err.downcast_ref::<SqlError>(),
                },
            },
        };
        if let Some(code) = db_error.and_then(SqlError::sqlite_error) {
            return json!({"sqlite":code.extended_code});
        }
        current = err.source();
    }
    json!({"error":error.to_string()})
}

#[test]
#[ignore = "run tests/transactions_parity.py"]
fn compare_session_boundaries() -> Result<(), Box<dyn Error>> {
    let folder = PathBuf::from(std::env::var("ASQUEEL_TRANSACTIONS")?);
    let input: Value = serde_json::from_slice(&fs::read(folder.join("steps.json"))?)?;
    let registry = asqueel::declaration::registry();
    let model = Bag::from_tytx(
        &registry,
        &Encoded::from(input["source"].as_str().unwrap()),
        Transport::Json,
        true,
    )?;
    let table = "sales.customer";
    let select =
        Table::from_source(&model, table)?.query(kw! {columns:"$id,$name",order_by:"$id"})?;
    let mut hooks = WriteHooks::new(&model);
    hooks.register(table, "trigger_onInserting", |r, _| {
        if r["name"] == "fail-before" {
            Err("fail-before".into())
        } else {
            Ok(())
        }
    })?;
    hooks.register(table, "trigger_onDeleted", |r, _| {
        if r.get("name") == Some(&json!("fail-after")) {
            Err("fail-after".into())
        } else {
            Ok(())
        }
    })?;
    let path = folder.join("rust");
    let reader = Connection::open(&path)?;
    let mut session = Some(SqliteSession::open(&path));
    let mut trace = Vec::new();
    for step in input["steps"].as_array().unwrap() {
        let parts = step.as_array().unwrap();
        let op = parts[0].as_str().unwrap();
        let db = session.as_mut().unwrap();
        let row = ["id", "name", "parent_id"]
            .iter()
            .zip(&parts[1..])
            .map(|(key, val)| (key.to_string(), val.clone()))
            .collect();
        let status: Result<(), Box<dyn Error>> = match op {
            "commit" => db.commit().map_err(Into::into),
            "rollback" => db.rollback().map_err(Into::into),
            "insert" => hooks
                .insert_sqlite(db, table, row)
                .map(drop)
                .map_err(Into::into),
            "update" => hooks
                .update_sqlite(db, table, row, None, None)
                .map(drop)
                .map_err(Into::into),
            "delete" => hooks.delete_sqlite(db, table, row).map_err(Into::into),
            "raw" => CompiledQuery::new(parts[1].as_str().unwrap().into(), Default::default())
                .fetch(db)
                .map(drop)
                .map_err(Into::into),
            "bad select" => {
                CompiledQuery::new("SELECT id FROM missing_table".into(), Default::default())
                    .fetch(db)
                    .map(drop)
                    .map_err(Into::into)
            }
            "close" => SqliteSession::close(&mut session).map_err(Into::into),
            _ => return Err(format!("unknown step {op}").into()),
        };
        let writer = session.as_mut().map(|db| {
            db.query_map(&select, |r| {
                Ok(json!([r.get::<_, i64>(0)?, r.get::<_, String>(1)?]))
            })
            .map(|rows| json!(rows))
            .unwrap_or_else(|e| outcome(&e))
        });
        let mut stmt = reader.prepare("SELECT id,name FROM customer ORDER BY id")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!([r.get::<_, i64>(0)?, r.get::<_, String>(1)?]))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        trace.push(json!({"step":step,"status":status.err().map(|e|outcome(&*e)),"writer":writer,"reader":rows}));
    }
    fs::write(folder.join("rust.json"), serde_json::to_vec(&trace)?)?;
    Ok(())
}

#[test]
fn failed_commit_preserves_the_in_memory_database_on_recovery() -> Result<(), Box<dyn Error>> {
    let mut db = SqliteSession::open(":memory:");
    let query = |sql: &str| CompiledQuery::new(sql.into(), Default::default());
    query(
        "CREATE TABLE t(id INTEGER PRIMARY KEY, parent REFERENCES t DEFERRABLE INITIALLY DEFERRED)",
    )
    .fetch(&mut db)?;
    query("INSERT INTO t VALUES(1, NULL)").fetch(&mut db)?;
    db.commit()?;
    query("INSERT INTO t VALUES(2, 99)").fetch(&mut db)?;
    assert!(matches!(db.commit(), Err(SessionError::Sqlite(_))));
    assert!(matches!(db.commit(), Err(SessionError::RollbackOnly)));
    db.rollback()?;
    assert_eq!(
        db.query_map(&query("SELECT id FROM t"), |r| r.get::<_, i64>(0))?,
        [1]
    );
    Ok(())
}

#[test]
fn explicit_close_preserves_pending_changes() -> Result<(), Box<dyn Error>> {
    let mut slot = Some(SqliteSession::open(":memory:"));
    let query = |s: &str| CompiledQuery::new(s.into(), Default::default());
    query("CREATE TABLE t(id integer)").fetch(slot.as_mut().unwrap())?;
    query("INSERT INTO t VALUES (1)").fetch(slot.as_mut().unwrap())?;
    assert!(matches!(
        SqliteSession::close(&mut slot),
        Err(SessionError::PendingWork)
    ));
    assert_eq!(
        query("SELECT * FROM t")
            .fetch(slot.as_mut().unwrap())?
            .len(),
        1
    );
    slot.as_mut().unwrap().rollback()?;
    assert!(query("SELECT * FROM t")
        .fetch(slot.as_mut().unwrap())?
        .is_empty());
    SqliteSession::close(&mut slot)?;
    assert!(slot.is_none());
    Ok(())
}
