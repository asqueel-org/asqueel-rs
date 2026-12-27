use asqueel::hooks::{Environment, Record, WriteError, WriteHooks};
use rusqlite::Connection;
use serde_json::json;

#[path = "support/customer.rs"]
mod customer;

fn user(name: &str) -> Environment {
    Environment::from_iter([("user".into(), json!(name))])
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database = std::env::args().nth(1).unwrap_or_else(|| ":memory:".into());
    let source = customer::source(&database)?;
    let db = Connection::open(database)?;
    db.execute(
        "CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT, created_by TEXT)",
        [],
    )?;
    let mut session = asqueel::SqliteSession::from_connection(db);
    let mut hooks = WriteHooks::new(&source);
    let insert = |session: &mut asqueel::SqliteSession, hooks: &mut WriteHooks, id: i64| {
        let record = Record::from_iter([
            ("id".into(), json!(id)),
            ("name".into(), json!(format!("Customer {id}"))),
        ]);
        hooks.insert_sqlite(session, "sales.customer", record)?;
        session.commit()?;
        Ok::<_, WriteError>(())
    };
    *hooks.current_env_mut() = user("ada");
    insert(&mut session, &mut hooks, 1)?;
    let result = hooks.with_temp_env(user("bruno"), |hooks| {
        insert(&mut session, hooks, 2)?;
        hooks.with_temp_env(user("carla"), |hooks| insert(&mut session, hooks, 3))?;
        insert(&mut session, hooks, 4)?;
        insert(&mut session, hooks, 4) // The duplicate key exits the outer scope with an error.
    });
    match result {
        Err(WriteError::Sqlite(rusqlite::Error::SqliteFailure(code, _)))
            if code.extended_code.get() == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY =>
        {
            session.rollback()?;
        }
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("expected duplicate customer key".into()),
    }
    insert(&mut session, &mut hooks, 5)?;
    let query = asqueel::CompiledQuery::new(
        "SELECT created_by FROM customer ORDER BY id".into(),
        Default::default(),
    );
    let users = session.query_map(&query, |row| row.get::<_, String>(0))?;
    println!(
        "{}",
        json!({"created_by": users, "environment": hooks.current_env()})
    );
    Ok(())
}
