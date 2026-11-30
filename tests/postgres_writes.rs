//! Real PostgreSQL differential test, driven by postgres_writes_parity.py.
use asqueel::{
    deferred::{CallbackError, CallbackResult},
    hooks::{Record, TriggerContext, WriteError},
    kw, PostgresSession, SessionError, Table,
};
use genro_bag::genro_tytx::{Encoded, Transport};
use genro_bag::Bag;
use postgres::{Client, NoTls};
use serde_json::{json, Value};
use std::{
    error::Error,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

struct Case {
    source: Bag,
    observer: Mutex<Client>,
    rows_sql: String,
    lock_sql: String,
    trace: Mutex<Vec<Value>>,
    hooks: Mutex<Vec<Value>>,
}

impl Case {
    fn log(&self, db: &PostgresSession, label: &str, result: Value) -> CallbackResult {
        let rows = self
            .observer
            .lock()
            .unwrap()
            .query(&self.rows_sql, &[])?
            .into_iter()
            .map(|r| json!([r.get::<_, i32>(0), r.get::<_, String>(1)]))
            .collect::<Vec<_>>();
        self.trace.lock().unwrap().push(json!([
            label,
            result,
            std::mem::take(&mut *self.hooks.lock().unwrap()),
            db.current_env().get("onCommittingStep"),
            rows
        ]));
        Ok(())
    }

    fn event(&self, label: &str, r: &Record, ctx: &TriggerContext<'_, PostgresSession>) {
        self.hooks.lock().unwrap().push(json!([
            label,
            ctx.source_table,
            ctx.field,
            r["name"],
            ctx.old_record.as_deref()
        ]));
    }

    fn mutate(
        self: &Arc<Self>,
        db: &mut PostgresSession,
        step: &Value,
    ) -> Result<Value, CallbackError> {
        let table = "sales.customer";
        let mut hooks = db.write_hooks(&self.source);
        hooks.register(table, "trigger_trimName", |r, ctx| {
            self.event("trimName", r, ctx);
            r.insert("name".into(), json!(r["name"].as_str().unwrap().trim()));
            Ok(())
        })?;
        for name in ["trigger_onInserting", "trigger_onUpdating"] {
            hooks.register(table, name, |r, ctx| {
                self.event(ctx.event, r, ctx);
                let name = r["name"].as_str().unwrap().to_uppercase();
                if name.is_empty() {
                    return Err("customer name is empty".into());
                }
                r.insert("name".into(), name.into());
                Ok(())
            })?;
        }
        for (method, event) in [
            ("trigger_nameUpdated", "nameUpdated"),
            ("trigger_onUpdated", "onUpdated"),
            ("protect_delete", "protect_delete"),
            ("trigger_nameDeleting", "nameDeleting"),
            ("trigger_nameDeleted", "nameDeleted"),
            ("trigger_releaseCounters", "releaseCounters"),
        ] {
            hooks.register(table, method, move |r, ctx| {
                self.event(event, r, ctx);
                Ok(())
            })?;
        }
        hooks.register(table, "trigger_onDeleting", |r, ctx| {
            self.event(ctx.event, r, ctx);
            r.insert("id".into(), json!(2));
            Ok(())
        })?;
        hooks.register(table, "trigger_onDeleted", |r, ctx| {
            self.event(ctx.event, r, ctx);
            if r["name"] == "FAIL_DELETE" {
                return Err("post-delete hook failure".into());
            }
            Ok(())
        })?;
        hooks.register_mut(table, "trigger_onInserted", |r, ctx| {
            if r["name"] == "FROM TRIGGER" {
                let calls = ctx.deferred.as_deref_mut().unwrap();
                let case = self.clone();
                calls
                    .defer_to_commit(move |db| case.log(db, "callback trigger before", Value::Null))
                    .map_err(|e| e.to_string())?;
                let case = self.clone();
                calls
                    .defer_after_commit(move |db| {
                        case.log(db, "callback trigger after", Value::Null)
                    })
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })?;
        let record = Record::from_iter([
            ("id".into(), step[1].clone()),
            ("name".into(), step[2].clone()),
        ]);
        match step[0].as_str().unwrap() {
            "insert" => Ok(hooks.insert(db, table, record)?.into()),
            "update" => {
                let mut old = step.get(3).map(|name| {
                    Record::from_iter([
                        ("id".into(), step[1].clone()),
                        ("name".into(), name.clone()),
                    ])
                });
                Ok(hooks.update(db, table, record, old.as_mut(), None)?.into())
            }
            "delete" => {
                hooks.delete(db, table, record)?;
                Ok(Value::Null)
            }
            op => Err(format!("unknown operation {op}").into()),
        }
    }

    fn run(self: &Arc<Self>, db: &mut PostgresSession, step: &Value) -> CallbackResult {
        let op = step[0].as_str().unwrap();
        match op {
            "commit" => db.commit()?,
            "rollback" => db.rollback()?,
            "before" | "after" => {
                let case = self.clone();
                let label = format!("callback {}", step[1].as_str().unwrap());
                let actions = step[2].as_array().unwrap().clone();
                let callback = move |db: &mut PostgresSession| {
                    case.log(db, &label, Value::Null)?;
                    for action in &actions {
                        case.run(db, action)?;
                    }
                    Ok(())
                };
                if op == "before" {
                    db.defer_to_commit(callback)?;
                } else {
                    db.defer_after_commit(callback)?;
                }
            }
            "insert" | "update" | "delete" => {
                let result = self.mutate(db, step)?;
                self.log(db, op, result)?;
            }
            "probe lock" => {
                self.observer.lock().unwrap().query(&self.lock_sql, &[])?;
            }
            "read" => {
                let query = Table::from_source(&self.source, "sales.customer")?
                    .query(kw! {columns:"$id,$name",order_by:"$id"})?;
                let rows = query
                    .fetch(&mut *db)?
                    .into_iter()
                    .map(|r| json!([r.get::<_, i32>(0), r.get::<_, String>(1)]))
                    .collect::<Vec<_>>();
                self.log(db, "writer", json!(rows))?;
            }
            "fail" => return Err("callback failed".into()),
            "caught duplicate" => {
                let err = self
                    .mutate(db, &json!(["insert", 1, "duplicate"]))
                    .unwrap_err();
                assert_eq!(error_result(err.as_ref()), "23505");
            }
            op => return Err(format!("unknown step {op}").into()),
        }
        Ok(())
    }
}

fn error_result(error: &(dyn Error + 'static)) -> String {
    let mut current = Some(error);
    while let Some(e) = current {
        let pg = match (
            e.downcast_ref::<WriteError>(),
            e.downcast_ref::<SessionError>(),
        ) {
            (Some(WriteError::Postgres(pg)), _) | (_, Some(SessionError::Postgres(pg))) => Some(pg),
            _ => e.downcast_ref::<postgres::Error>(),
        };
        if let Some(code) = pg.and_then(|pg| pg.code()) {
            return code.code().into();
        }
        current = e.source();
    }
    error.to_string()
}

#[test]
#[ignore = "run tests/postgres_writes_parity.py with ASQUEEL_TEST_DSN"]
fn compare_postgres_writes() -> CallbackResult {
    let path = PathBuf::from(std::env::var("ASQUEEL_WRITE_CASES")?);
    let dsn = std::env::var("ASQUEEL_TEST_DSN")?;
    let fixture: Value = serde_json::from_slice(&fs::read(path.join("input.json"))?)?;
    let schema = fixture["schema"].as_str().unwrap();
    assert!(
        schema.starts_with("write_")
            && schema[6..].len() == 32
            && schema[6..].bytes().all(|b| b.is_ascii_hexdigit())
    );
    let registry = asqueel::declaration::registry();
    let mut traces = serde_json::Map::new();
    for (label, steps) in fixture["cases"].as_object().unwrap() {
        let case = Arc::new(Case {
            source: Bag::from_tytx(
                &registry,
                &Encoded::from(
                    fixture[if label == "locked snapshot" {
                        "guarded_source"
                    } else {
                        "source"
                    }]
                    .as_str()
                    .unwrap(),
                ),
                Transport::Json,
                true,
            )?,
            observer: Mutex::new(Client::connect(&dsn, NoTls)?),
            rows_sql: format!("SELECT id,name FROM {schema}.customer ORDER BY id"),
            lock_sql: format!("SELECT id FROM {schema}.customer WHERE id=1 FOR UPDATE NOWAIT"),
            trace: Mutex::default(),
            hooks: Mutex::default(),
        });
        case.observer
            .lock()
            .unwrap()
            .batch_execute(&format!("TRUNCATE {schema}.customer, {schema}.statements"))?;
        let mut db = PostgresSession::connect(&dsn)?;
        for step in steps.as_array().unwrap() {
            let error = case
                .run(&mut db, step)
                .err()
                .map(|e| error_result(e.as_ref()));
            case.log(
                &db,
                &format!("step {}", step[0].as_str().unwrap()),
                json!(error),
            )?;
        }
        let statements = case
            .observer
            .lock()
            .unwrap()
            .query(
                &format!("SELECT stmt,row_data FROM {schema}.statements ORDER BY n"),
                &[],
            )?
            .into_iter()
            .map(|r| json!([r.get::<_, String>(0), r.get::<_, Value>(1)]))
            .collect::<Vec<_>>();
        case.trace
            .lock()
            .unwrap()
            .push(json!(["committed DML", statements]));
        traces.insert(
            label.clone(),
            json!(std::mem::take(&mut *case.trace.lock().unwrap())),
        );
    }
    fs::write(path.join("rust.json"), serde_json::to_vec(&traces)?)?;
    Ok(())
}
