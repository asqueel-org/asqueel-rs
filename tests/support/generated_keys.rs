//! Observe the statements at the driver boundary, then run the actual native driver.
use super::*;
use crate::{
    hooks::{Record, WriteDriver},
    CompiledQuery, Dialect, PostgresSession, SqliteSession,
};
use genro_bag::genro_tytx::{Encoded, Transport};
use genro_bag::{Bag, BagNode};
use serde_json::{json, Value};
use std::{cell::RefCell, error::Error, fs, path::PathBuf};

struct Observed<D> {
    inner: D,
    statements: Vec<Value>,
}
impl<D: SessionDriver> SessionDriver for Observed<D> {
    fn begin(&mut self, pending: bool) -> Result<(), SessionError> {
        self.inner.begin(pending)
    }
    fn finish(&mut self, commit: bool) -> Result<(), SessionError> {
        self.inner.finish(commit)
    }
    fn discard(&mut self) {
        self.inner.discard()
    }
}
impl<D: WriteDriver> Observed<D> {
    fn observe(&mut self, query: &CompiledQuery) {
        let mut entry = json!({"sql":query.sql,"params":query.params});
        if matches!(D::DIALECT, Dialect::Postgres) {
            let (sql, values) = crate::postgres_fetch::bindings(query).unwrap();
            entry["native_sql"] = sql.into();
            entry["native_values"] = json!(values.iter().map(|v| v.0).collect::<Vec<_>>());
        }
        self.statements.push(entry);
    }
}
impl<D: WriteDriver> WriteDriver for Observed<D> {
    const DIALECT: Dialect = D::DIALECT;
    const DEFAULT_SCHEMA: &'static str = D::DEFAULT_SCHEMA;
    fn execute_write(&mut self, q: &CompiledQuery) -> Result<u64, WriteError> {
        self.observe(q);
        self.inner.execute_write(q)
    }
    fn first_record(&mut self, q: &CompiledQuery) -> Result<Option<Record>, WriteError> {
        self.observe(q);
        self.inner.first_record(q)
    }
    fn locked_record(
        &mut self,
        target: &str,
        t: &BagNode,
        pkey: &str,
        key: &Value,
    ) -> Result<Option<Record>, WriteError> {
        self.inner.locked_record(target, t, pkey, key)
    }
}

fn compare<D: WriteDriver>(driver: D, groups: &Value) -> Result<Value, Box<dyn Error>> {
    let mut db = Session::new(
        Observed {
            inner: driver,
            statements: Vec::new(),
        },
        false,
    );
    let registry = crate::declaration::registry();
    let mut out = serde_json::Map::new();
    for (label, group) in groups.as_object().unwrap() {
        let model = Bag::from_tytx(
            &registry,
            &Encoded::from(group["source"].as_str().unwrap()),
            Transport::Json,
            true,
        )?;
        let events = RefCell::new(Vec::new());
        let mut hooks = db.write_hooks(&model);
        if group["custom"] == true {
            hooks.register_new_pkey_value("sales.customer", |_, record| {
                events.borrow_mut().push(json!(["newPkeyValue", record]));
                let name = record["name"].as_str().expect("custom key input");
                Ok((name != "no key").then(|| json!(format!("custom-{name}"))))
            })?;
        }
        for phase in ["onInserting", "onInserted"] {
            hooks.register("sales.customer", &format!("trigger_{phase}"), |r, ctx| {
                events.borrow_mut().push(json!([ctx.event, r]));
                Ok(())
            })?;
        }
        let mut results = Vec::new();
        for step in group["steps"].as_array().unwrap() {
            if let Some(env) = step.get("env") {
                hooks.current_env_mut().clone_from(env.as_object().unwrap());
            }
            let mut result = Value::Null;
            let mut error = Value::Null;
            match hooks.insert(
                &mut db,
                "sales.customer",
                step["record"].as_object().unwrap().clone(),
            ) {
                Ok(record) => {
                    result = record.into();
                    if step["rollback"] == true {
                        db.rollback()?
                    } else {
                        db.commit()?
                    }
                }
                Err(err) => {
                    error = match &err {
                        WriteError::Postgres(e) => e.code().map(|c| json!(c.code())),
                        WriteError::Sqlite(e) => e.sqlite_error().map(|e| json!(e.extended_code)),
                        _ => None,
                    }
                    .unwrap_or_else(|| json!(err.to_string()));
                    db.rollback()?;
                }
            }
            results.push(json!({"record":result,"events":events.take(),"statements":std::mem::take(&mut db.driver.statements),"error":error}));
        }
        out.insert(label.clone(), json!(results));
    }
    Ok(out.into())
}

#[test]
#[ignore = "run tests/generated_keys_parity.py"]
fn native_generated_keys() -> Result<(), Box<dyn Error>> {
    let folder = PathBuf::from(std::env::var("ASQUEEL_KEY_CASES")?);
    let input: Value = serde_json::from_slice(&fs::read(folder.join("input.json"))?)?;
    let out = if input["backend"] == "postgres" {
        compare(
            PostgresSession::connect(&std::env::var("ASQUEEL_TEST_DSN")?)?.driver,
            &input["groups"],
        )?
    } else {
        compare(
            SqliteSession::open(folder.join("sales.sqlite")).driver,
            &input["groups"],
        )?
    };
    fs::write(folder.join("rust.json"), serde_json::to_vec(&out)?)?;
    Ok(())
}
