//! Native side of the differential audit. tests/port_review.py supplies an isolated database.
use asqueel::hooks::{Record, WriteHooks};
use asqueel::{kw, QueryArg, Table};
use genro_bag::genro_tytx::{Encoded, Transport};
use genro_bag::Bag;
use postgres::{types::Type, Client, NoTls};
use rusqlite::{types::Value as Cell, Connection};
use serde_json::{json, Map, Value};
use std::{error::Error, fs};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn query(
    source: &Bag,
    case: &Value,
    sqlite: Option<&Connection>,
    pg: Option<&mut Client>,
) -> Result<Value> {
    let table = Table::from_source(source, case["table"].as_str().unwrap())?;
    table.update_env(case["env"].as_object().unwrap().clone());
    let options = || {
        [
            "columns",
            "where",
            "order_by",
            "sqlparams",
            "ignore_partition",
            "exclude_draft",
            "exclude_logical_deleted",
            "addPkeyColumn",
            "group_by",
        ]
        .into_iter()
        .filter_map(|key| {
            case["options"]
                .get(key)
                .map(|v| (key, QueryArg::from(v.clone())))
        })
        .collect()
    };
    let plan = table.plan_query(options())?;
    let compiled = table.query(options())?;
    let mut result = json!({"sql": plan.sql, "environment_keys": plan.environment_keys, "params": plan.params, "prepared": compiled.params});
    if sqlite.is_some() {
        result["prepared_sql"] = json!(compiled.sql);
    }
    if let Some(env) = case["execution_env"].as_object() {
        table.update_env(env.clone());
    }
    let rows = (|| -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        if let Some(connection) = sqlite {
            for row in compiled.fetch(connection)? {
                let mut fields = Map::new();
                for (key, value) in row {
                    fields.insert(
                        key,
                        match value {
                            Cell::Null => Value::Null,
                            Cell::Integer(n) => json!(n),
                            Cell::Text(s) => json!(s),
                            _ => return Err("unexpected audit column type".into()),
                        },
                    );
                }
                rows.push(Value::Object(fields));
            }
        } else if let Some(client) = pg {
            for row in compiled.fetch(client)? {
                let mut fields = Map::new();
                for (i, col) in row.columns().iter().enumerate() {
                    let value = match *col.type_() {
                        Type::TIMESTAMP | Type::TIMESTAMPTZ
                            if row
                                .try_get::<_, Option<std::time::SystemTime>>(i)?
                                .is_none() =>
                        {
                            Value::Null
                        }
                        Type::JSONB => row.try_get::<_, Value>(i)?,
                        Type::INT4 => json!(row.try_get::<_, Option<i32>>(i)?),
                        Type::INT8 => json!(row.try_get::<_, Option<i64>>(i)?),
                        Type::TEXT | Type::VARCHAR => json!(row.try_get::<_, Option<String>>(i)?),
                        _ => {
                            return Err(
                                format!("unexpected audit column type {}", col.type_()).into()
                            )
                        }
                    };
                    fields.insert(col.name().into(), value);
                }
                rows.push(Value::Object(fields));
            }
        }
        Ok(rows)
    })();
    match rows {
        Ok(rows) => result["rows"] = json!(rows),
        Err(err) => result["fetch_error"] = json!(err.to_string()),
    }
    Ok(result)
}

fn writes(source: &Bag, conn: &mut asqueel::SqliteSession, reader: &Connection) -> Result<Value> {
    let mut hooks = WriteHooks::new(source);
    let table = "app.entry";
    let record = |id: i64, label: &str| -> Record {
        json!({"id": id, "label": label})
            .as_object()
            .unwrap()
            .clone()
    };
    hooks.insert_sqlite(conn, table, record(101, r"\$id"))?;
    let saved = conn
        .query_map(
            &asqueel::CompiledQuery::new(
                "SELECT label FROM entry WHERE id=101".into(),
                Default::default(),
            ),
            |r| r.get::<_, String>(0),
        )?
        .remove(0);
    let visible: i32 =
        reader.query_row("SELECT count(*) FROM entry WHERE id=101", [], |r| r.get(0))?;
    conn.rollback()?;
    let implicit = hooks.insert_sqlite(
        conn,
        table,
        json!({"label":"auto"}).as_object().unwrap().clone(),
    );
    conn.rollback()?;
    let missing = hooks.update_sqlite(conn, table, record(999, "missing"), None, None);
    conn.rollback()?;
    hooks
        .current_env_mut()
        .insert("current_tenant".into(), json!("A"));
    let change =
        |hooks: &mut WriteHooks, conn: &mut asqueel::SqliteSession, table, data: Value| match hooks
            .update_sqlite(conn, table, data.as_object().unwrap().clone(), None, None)
        {
            Ok(_) => conn.commit(),
            Err(_) => conn.rollback(),
        };
    change(&mut hooks, conn, "app.note", json!({"id":2,"draft":true}))?;
    change(
        &mut hooks,
        conn,
        "app.guarded",
        json!({"id":1,"code":"changed"}),
    )?;
    let draft: i32 = reader.query_row("SELECT draft FROM note WHERE id=2", [], |r| r.get(0))?;
    let code: String = reader.query_row("SELECT code FROM guarded WHERE id=1", [], |r| r.get(0))?;
    hooks.register(table, "trigger_onDeleted", |_, _| {
        Err("audit after delete".into())
    })?;
    hooks.insert_sqlite(conn, table, record(150, "outer"))?;
    let deletion = hooks.delete_sqlite(conn, table, record(150, "outer"));
    assert!(deletion
        .unwrap_err()
        .to_string()
        .contains("audit after delete"));
    let outer_commit = conn.commit().is_ok();
    if !outer_commit {
        conn.rollback()?;
    }
    let outer_rows: i32 =
        reader.query_row("SELECT count(*) FROM entry WHERE id=150", [], |r| r.get(0))?;
    hooks.register(table, "trigger_onInserted", |_, _| {
        Err("audit after insert".into())
    })?;
    let failed = hooks.insert_sqlite(conn, table, record(102, "post"));
    conn.rollback()?;
    let present: i32 =
        reader.query_row("SELECT count(*) FROM entry WHERE id=102", [], |r| r.get(0))?;
    Ok(
        json!({"outer_commit_after_failed_delete": outer_commit, "previous_insert_after_failed_delete": outer_rows, "escaped_value": saved, "visible_before_commit": visible, "generated_key": implicit.is_ok(), "other_partition_draft":draft, "protected_code":code,
        "update_missing_accepted": missing.is_ok(), "after_insert_raised": failed.is_err(), "after_insert_rows": present}),
    )
}

fn policy_writes(
    source: &Bag,
    conn: &mut asqueel::SqliteSession,
    reader: &Connection,
    cases: &Value,
) -> Result<Value> {
    let mut results = Vec::new();
    for case in cases.as_array().unwrap() {
        let mut hooks = WriteHooks::new(source);
        hooks
            .current_env_mut()
            .clone_from(case[2].as_object().unwrap());
        let record = case[1].as_object().unwrap().clone();
        let mut stale = (record.get("label") == Some(&json!("stale")))
            .then(|| json!({"id":2,"tenant":"A"}).as_object().unwrap().clone());
        hooks.register("app.scoped", "trigger_onUpdating", |row, _| {
            if row.get("label") == Some(&json!("hook")) {
                row.insert("tenant".into(), json!("B"));
            }
            Ok(())
        })?;
        let ignore = case[3].as_bool().unwrap();
        let status = match case[0].as_str().unwrap() {
            "insert" => hooks
                .insert_sqlite_with_options(
                    conn,
                    "app.scoped",
                    record,
                    kw! {ignore_partition:ignore},
                )
                .map(drop),
            "update" => hooks
                .update_sqlite_with_options(
                    conn,
                    "app.scoped",
                    record,
                    stale.as_mut(),
                    None,
                    kw! {ignore_partition:ignore},
                )
                .map(drop),
            "delete" => hooks.delete_sqlite_with_options(
                conn,
                "app.scoped",
                record,
                kw! {ignore_partition:ignore},
            ),
            op => return Err(format!("unexpected operation {op}").into()),
        };
        if status.is_ok() {
            conn.commit()?;
        } else {
            conn.rollback()?;
        }
        let mut query = reader.prepare("SELECT id,tenant,label FROM scoped ORDER BY id")?;
        let rows = query
            .query_map([], |r| {
                Ok(json!([
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?
                ]))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        results.push(json!({"error":status.err().map(|e|e.to_string()),"rows":rows}));
    }
    Ok(json!(results))
}

#[test]
#[ignore = "run tests/port_review.py"]
fn collect_native_results() -> Result<()> {
    let directory = std::path::PathBuf::from(std::env::var("ASQUEEL_PORT_REVIEW")?);
    let fixture: Value = serde_json::from_slice(&fs::read(directory.join("input.json"))?)?;
    let registry = asqueel::declaration::registry();
    let model = Bag::from_tytx(
        &registry,
        &Encoded::from(fixture["source"].as_str().unwrap()),
        Transport::Json,
        true,
    )?;
    let path = directory.join("options.sqlite");
    let mut sqlite = None;
    let mut pg = None;
    if fixture["backend"] == "sqlite" {
        sqlite = Some(Connection::open(&path)?);
    } else {
        pg = Some(Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, NoTls)?);
    }
    let mut results = Map::new();
    for case in fixture["cases"].as_array().unwrap() {
        let result = query(&model, case, sqlite.as_ref(), pg.as_mut());
        results.insert(
            case["name"].as_str().unwrap().into(),
            result.unwrap_or_else(|err| json!({"error":err.to_string()})),
        );
    }
    if sqlite.is_some() {
        let path = directory.join("rust-writes.sqlite");
        results.insert(
            "partition writes".into(),
            policy_writes(
                &model,
                &mut asqueel::SqliteSession::open(&path),
                &Connection::open(&path)?,
                &fixture["policy_writes"],
            )?,
        );
        results.insert(
            "writes".into(),
            writes(
                &model,
                &mut asqueel::SqliteSession::open(&path),
                &Connection::open(&path)?,
            )?,
        );
    }
    if let Some(client) = pg.as_mut() {
        let table = Table::from_source(&model, "app.entry")?;
        table.update_env(json!({"user":"review-user"}).as_object().unwrap().clone());
        let count = table.fetch(client, kw! {columns:"$id", destinationName:"rust:default"})?;
        let page: Vec<i32> = table
            .cached("rust:default")?
            .fetch(client, kw! {start:0,count:2})?
            .iter()
            .map(|row| row.get("id"))
            .collect();
        let user: Option<String> = client
            .query_one(
                r#"SELECT "user" FROM _asql_._asql_cached_fetch WHERE id=$1"#,
                &[&"rust:default"],
            )?
            .get(0);
        results.insert(
            "cache".into(),
            json!({"count":count, "first_page":page,"user":user}),
        );
    }
    let mut builder = asqueel::declaration::ModelBuilder::new();
    let mut db = builder.db("audit", kw! {})?;
    let mut package = db.package("app", kw! {})?;
    let mut table = package.table("item", kw! {})?;
    let mut group = table.colgroup("address", kw! {col_dtype:"T"})?;
    group.column("city", kw! {})?;
    results.insert(
        "redeclare group column".into(),
        json!(group.column("city", kw! {}).is_ok()),
    );
    fs::write(directory.join("rust.json"), serde_json::to_vec(&results)?)?;
    Ok(())
}
