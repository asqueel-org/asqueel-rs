use asqueel::{
    asqueel,
    declaration::PackageConfig,
    hooks::{Record, TriggerContext, WriteHooks},
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::cell::RefCell;

struct Sales;
impl Sales {
    fn config_attributes(&self) -> PackageConfig {
        PackageConfig {
            sqlschema: Some("sales".into()),
            sqlprefix: Some(false),
        }
    }
}

#[derive(Default)]
struct Customer {
    events: RefCell<Vec<Value>>,
}

impl Customer {
    fn trace(&self, method: &str, record: &Record, ctx: &TriggerContext) {
        self.events.borrow_mut().push(json!([
            method,
            ctx.source_table,
            ctx.field,
            record["name"],
            ctx.old_record.as_deref()
        ]));
    }

    fn trim_name(&self, record: &mut Record, ctx: &TriggerContext) -> Result<(), String> {
        let field = ctx.field.ok_or("trimName requires a field")?;
        let name = record
            .get(field)
            .and_then(Value::as_str)
            .ok_or("expected a text field")?;
        self.trace("trimName", record, ctx);
        record.insert(field.into(), json!(name.trim()));
        Ok(())
    }

    fn customer_name(&self, name: &str) -> Result<String, String> {
        if name.is_empty() {
            return Err("customer name is empty".into());
        }
        Ok(name.to_uppercase())
    }

    fn normalize_name(&self, record: &mut Record, ctx: &TriggerContext) -> Result<(), String> {
        let name = record
            .get("name")
            .and_then(Value::as_str)
            .ok_or("expected a customer name")?;
        self.trace(ctx.event, record, ctx);
        record.insert("name".into(), json!(self.customer_name(name)?));
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database = std::env::args().nth(1).unwrap_or_else(|| ":memory:".into());
    let connection = Connection::open(&database)?;
    connection.execute(
        "CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT)",
        [],
    )?;
    let mut session = asqueel::SqliteSession::from_connection(connection);
    let mut source = asqueel!(db { name: "hooks", implementation: "sqlite" } [
        connection { name: "main", database: database },
        packages [package { name: "sales", sqlschema: "main" } [
            table { name: "customer", pkey: "id" } [
                column { name: "id", dtype: "I" },
                column { name: "name", dtype: "T", onInserting: "trimName", onUpdating: "trimName", onUpdated: "nameUpdated",
                    onDeleting: "nameDeleting", onDeleted: "nameDeleted" },
            ],
        ]],
    ])?;
    Sales.config_attributes().apply_to(&mut source, "sales")?;
    let customer = Customer::default();
    let table = "sales.customer";
    let mut hooks = WriteHooks::new(&source);
    hooks.register(table, "trigger_trimName", |r, ctx| {
        customer.trim_name(r, ctx)
    })?;
    for method in ["trigger_onInserting", "trigger_onUpdating"] {
        hooks.register(table, method, |r, ctx| customer.normalize_name(r, ctx))?;
    }
    hooks.register(table, "trigger_nameUpdated", |r, ctx| {
        customer.trace("nameUpdated", r, ctx);
        Ok(())
    })?;
    hooks.register(table, "trigger_onUpdated", |r, ctx| {
        customer.trace(ctx.event, r, ctx);
        Ok(())
    })?;
    for (method, label) in [
        ("protect_delete", "protect_delete"),
        ("trigger_nameDeleting", "nameDeleting"),
        ("trigger_nameDeleted", "nameDeleted"),
        ("trigger_releaseCounters", "releaseCounters"),
    ] {
        let customer = &customer;
        hooks.register(table, method, move |r, ctx| {
            customer.trace(label, r, ctx);
            Ok(())
        })?;
    }
    hooks.register(table, "trigger_onDeleting", |r, ctx| {
        customer.trace(ctx.event, r, ctx);
        // The other customer's key must never become the SQL target.
        r.insert("id".into(), json!(2));
        Ok(())
    })?;
    hooks.register(table, "trigger_onDeleted", |r, ctx| {
        customer.trace(ctx.event, r, ctx);
        if r["name"] == "FAIL_DELETE" {
            return Err("post-delete hook failure".into());
        }
        Ok(())
    })?;

    enum Operation {
        Insert,
        Update { with_old: bool },
        Delete,
    }
    use Operation::*;
    let mut cases = Vec::new();
    let mut last_saved: Option<Record> = None;
    for (operation, id, name) in [
        (Insert, 2, "   "),
        (Insert, 1, "  Ada  "),
        (Insert, 2, "   "),
        (Update { with_old: true }, 1, "  Grace  "),
        (Update { with_old: false }, 1, "  Eve  "),
        (Update { with_old: true }, 1, "   "),
        (Insert, 2, "fail_delete"),
        (Delete, 1, "EVE"),
        (Delete, 2, "FAIL_DELETE"),
    ] {
        let record = Record::from_iter([("id".into(), json!(id)), ("name".into(), json!(name))]);
        let result = match operation {
            Insert => hooks.insert_sqlite(&mut session, table, record).map(Some),
            Update { with_old } => {
                let old = if with_old { last_saved.as_mut() } else { None };
                hooks
                    .update_sqlite(&mut session, table, record, old, None)
                    .map(Some)
            }
            Delete => hooks
                .delete_sqlite(&mut session, table, record)
                .map(|()| None),
        };
        let (record, error) = match result {
            Ok(saved) => {
                session.commit()?;
                last_saved = saved.clone();
                (saved, None)
            }
            Err(error) => {
                session.rollback()?;
                (None, Some(error.to_string()))
            }
        };
        let select = asqueel::CompiledQuery::new(
            "SELECT id, name FROM customer ORDER BY id".into(),
            Default::default(),
        );
        let rows = session.query_map(&select, |row| {
            Ok(json!({"id":row.get::<_,i64>(0)?, "name":row.get::<_,String>(1)?}))
        })?;
        cases.push(json!({"record": record, "error": error, "events": customer.events.take(), "rows": rows}));
    }
    println!(
        "{}",
        json!({"source": source.to_tytx(&asqueel::declaration::registry(), genro_bag::genro_tytx::Transport::Json, false)?.cast_str(), "cases": cases})
    );
    Ok(())
}
