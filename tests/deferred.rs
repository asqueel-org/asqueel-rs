use asqueel::{
    asqueel,
    deferred::{CallbackError, CallbackResult, CommitStage, DeferredArgs, DeferredCallback},
    hooks::WriteHooks,
    kw, CompiledQuery, SqliteSession,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

struct Trace {
    reader: Mutex<Connection>,
    events: Mutex<Vec<Value>>,
    callback: DeferredCallback,
    other: DeferredCallback,
    recursive: DeferredCallback,
    last: Mutex<Option<DeferredArgs>>,
}

impl Trace {
    fn new(reader: Connection) -> Arc<Self> {
        Arc::new_cyclic(|weak: &Weak<Self>| {
            let callable = || {
                let weak = weak.clone();
                DeferredCallback::new(move |db, this, args| {
                    let trace = weak.upgrade().unwrap();
                    let name = args["name"].as_str().unwrap();
                    trace.event(db.current_env(), name, None)?;
                    for action in args["actions"].as_array().unwrap() {
                        if action[0] == "repeat" {
                            if trace
                                .events
                                .lock()
                                .unwrap()
                                .iter()
                                .filter(|e| e[0] == "repeat")
                                .count()
                                < 3
                            {
                                db.deferred_calls()?.defer(CommitStage::Before,this,
                                    kw!{name:"repeat",actions:json!([["repeat"]]),_deferredId:"same"})?;
                            }
                        } else {
                            trace.run(db, action)?;
                        }
                    }
                    Ok(())
                })
            };
            Self {
                reader: Mutex::new(reader),
                events: Mutex::new(Vec::new()),
                callback: callable(),
                other: callable(),
                recursive: callable().allow_recursion(),
                last: Mutex::default(),
            }
        })
    }

    fn event(
        &self,
        env: &asqueel::hooks::Environment,
        label: &str,
        error: Option<String>,
    ) -> CallbackResult {
        let reader = self.reader.lock().unwrap();
        let mut select = reader.prepare("SELECT id FROM customer ORDER BY id")?;
        let ids = select
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.events.lock().unwrap().push(json!([
            label,
            error,
            env.get("onCommittingStep"),
            env.get("connectionName"),
            ids
        ]));
        Ok(())
    }

    fn run(&self, db: &mut SqliteSession, step: &Value) -> CallbackResult {
        let sql = |s: &str| CompiledQuery::new(s.to_owned(), Default::default());
        match step[0].as_str().unwrap() {
            "commit" => db.commit()?,
            "rollback" => db.rollback()?,
            "clear" => db.clear_current_env(),
            "fail" => return Err("callback failed".into()),
            "raise" => db.deferred_raise(step[1].as_str().unwrap())?,
            "write" => {
                CompiledQuery::new(
                    "INSERT INTO customer(id) VALUES (:id)".into(),
                    [("id".into(), step[1].clone())].into(),
                )
                .fetch(db)?;
            }
            "bad parent" => {
                sql("INSERT INTO customer VALUES (1,99)").fetch(db)?;
            }
            "caught SQL error" => {
                let _ = sql("SELECT * FROM missing_table").fetch(db);
            }
            "defer" => {
                let (stage, callback) = match step[1].as_str().unwrap() {
                    "before" => (CommitStage::Before, &self.callback),
                    "after" => (CommitStage::After, &self.callback),
                    "recursive" => (CommitStage::Before, &self.recursive),
                    "other before" => (CommitStage::Before, &self.other),
                    stage => return Err(format!("unknown stage {stage}").into()),
                };
                let args = &step[2];
                let saved = db.deferred_calls()?.defer(stage,callback,kw! {
                    name:args["name"].clone(), actions:args["actions"].clone(),
                    _deferredBlock:args["_deferredBlock"].clone(), _deferredId:args["_deferredId"].clone()
                })?;
                *self.last.lock().unwrap() = Some(saved);
            }
            "rename" => {
                let last = self.last.lock().unwrap();
                last.as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .insert("name".into(), step[1].clone());
            }
            "hook insert" => {
                let source = asqueel!(
                    db[packages[package {
                        name: "sales",
                        sqlprefix: false
                    }[table {
                        name: "customer",
                        pkey: "id"
                    }[column {
                        name: "id",
                        dtype: "I"
                    }]]]]
                )?;
                let mut hooks = WriteHooks::new(&source);
                hooks.register_mut("sales.customer", "trigger_onInserted", |_, ctx| {
                    self.event(ctx.environment, "onInserted", None)
                        .map_err(|e| e.to_string())?;
                    let calls = ctx.deferred.as_deref_mut().unwrap();
                    for (stage, label) in [
                        (CommitStage::Before, "from trigger before"),
                        (CommitStage::After, "from trigger after"),
                    ] {
                        calls
                            .defer(stage, &self.callback, kw! {name:label,actions:json!([])})
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(())
                })?;
                hooks.insert_sqlite(
                    db,
                    "sales.customer",
                    [("id".into(), json!(1))].into_iter().collect(),
                )?;
            }
            op => return Err(format!("unknown step {op}").into()),
        }
        Ok(())
    }
}

#[test]
#[ignore = "run tests/deferred_parity.py"]
fn compare_traces() -> Result<(), CallbackError> {
    let folder = PathBuf::from(std::env::var("ASQUEEL_DEFERRED")?);
    let cases: Value = serde_json::from_slice(&fs::read(folder.join("cases.json"))?)?;
    let mut traces = serde_json::Map::new();
    for (i, (label, steps)) in cases.as_object().unwrap().iter().enumerate() {
        let path = folder.join(format!("rs{i}"));
        let trace = Trace::new(Connection::open(&path)?);
        let mut db = SqliteSession::open(path);
        db.current_env_mut()
            .insert("onCommittingStep".into(), json!(false));
        for step in steps.as_array().unwrap() {
            let error = trace.run(&mut db, step).err().map(|err| err.to_string());
            trace.event(
                db.current_env(),
                &format!("step {}", step[0].as_str().unwrap()),
                error,
            )?;
        }
        traces.insert(label.clone(), json!(*trace.events.lock().unwrap()));
    }
    fs::write(folder.join("traces.json"), serde_json::to_vec(&traces)?)?;
    Ok(())
}

#[test]
fn callback_panic_restores_context_and_retains_the_published_transaction() -> CallbackResult {
    let mut db = SqliteSession::open(":memory:");
    let query = |s: &str| CompiledQuery::new(s.into(), Default::default());
    query("CREATE TABLE customer(id INTEGER PRIMARY KEY)").fetch(&mut db)?;
    query("INSERT INTO customer VALUES (1)").fetch(&mut db)?;
    db.defer_after_commit(move |db| {
        query("INSERT INTO customer VALUES (2)").fetch(db)?;
        panic!("post-commit panic");
    })?;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| db.commit()));
    assert!(outcome.is_err());
    assert!(db.current_env().is_empty());
    assert!(matches!(
        db.commit(),
        Err(asqueel::SessionError::RollbackOnly)
    ));
    db.rollback()?;
    assert_eq!(
        db.query_map(&query("SELECT id FROM customer"), |r| r.get::<_, i64>(0))?,
        [1]
    );
    Ok(())
}

#[test]
fn callbacks_and_deferred_errors_belong_to_the_registering_session() -> CallbackResult {
    let mut first = SqliteSession::open(":memory:");
    let mut second = SqliteSession::open(":memory:");
    let query = CompiledQuery::new("SELECT 1".into(), Default::default());
    let ran = Arc::new(Mutex::new(Vec::new()));
    for (name, db) in [("first", &mut first), ("second", &mut second)] {
        query.fetch(&mut *db)?;
        let ran = ran.clone();
        db.defer_to_commit(move |_| {
            ran.lock().unwrap().push(name);
            Ok(())
        })?;
    }
    first.deferred_raise("deferred error")?;
    second.commit()?;
    assert_eq!(*ran.lock().unwrap(), ["second"]);
    assert!(
        matches!(first.commit(), Err(asqueel::SessionError::DeferredCommit(message)) if message=="deferred error")
    );
    assert_eq!(*ran.lock().unwrap(), ["second", "first"]);
    first.rollback()?;
    Ok(())
}
