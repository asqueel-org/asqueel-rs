//! Reuse the same prepared reads across session changes and real transactions.
use asqueel::prelude::*;
use asqueel::CompiledQuery;
use serde_json::json;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn notes(dialect: &str, schema: &str) -> Test<Table> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("scope", kw! {implementation:dialect})?;
    let mut pkg = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
    let mut t = pkg.table(
        "note",
        kw! {pkey:"id",partition_tenant:"tenant",draftField:"draft",logicalDeletionField:"removed"},
    )?;
    t.column("id", kw! {dtype:"I",sqlname:"note_key"})?;
    t.column("tenant", kw! {dtype:"T"})?;
    t.column("draft", kw! {dtype:"B"})?;
    t.column("removed", kw! {dtype:"T"})?;
    t.sub_query_column(
        "visible_peers",
        json!({"table":"app.note","columns":"COUNT(*)","where":"$id <> #THIS.id",
               "ignorePartition":false,"excludeDraft":true,"excludeLogicalDeleted":true}),
        kw! {dtype:"L"},
    )?;
    t.formula_column("frozen", "#ENV(label)", kw! {dtype:"T"})?;
    Ok(Table::from_source(&model.finish()?, "app.note")?.into_raw_sql())
}
const ROWS:&str="CREATE TEMP TABLE note(note_key integer primary key,tenant text,draft boolean,removed text);
INSERT INTO note VALUES(1,'A',false,NULL),(2,'B',NULL,NULL),(3,'C',false,NULL),(4,NULL,false,NULL),(5,'A',true,NULL),(6,'A',false,'deleted');";

fn exercise(table: Table, mut fetch: impl FnMut(&CompiledQuery) -> Test<Vec<i64>>) -> Test {
    let query = table.sql_query(kw! {columns:"$id",order_by:"$id"});
    // The parent always sees row 1. Only the child depends on the tenant.
    let peers =
        table.sql_query(kw! {columns:"$visible_peers",r#where:"$id=1",ignorePartition:true});
    let peers_without_list = peers.compiled()?;
    let base = query.compiled()?;
    let count = query.count()?;
    let simple = table.select("$id", None, Some("$id"))?;
    let scope = table
        .sql_query(kw! {columns:"$id",r#where:"$id>:floor",floor:0})
        .cte("visible", None)?;
    let composed = scope
        .clone()
        .union_all(scope)?
        .query(kw! {columns:"$id",order_by:"$id"})
        .compiled()?
        .rebind(&[("floor".into(), json!(1))].into())?;
    let unrestricted=table.query(kw!{columns:"$id",order_by:"$id",ignorePartition:true,excludeDraft:false,excludeLogicalDeleted:"mark"})?;
    assert_eq!(fetch(&base)?, [1, 2, 3, 4]);
    table.update_env(kw! {allowed_tenant:json!(["A","C"])});
    let from_list = query.compiled()?;
    let peers_with_list = peers.compiled()?;
    for (current, allowed, expected) in [
        (json!(null), json!(["A", "C"]), vec![1, 3, 4]),
        (json!(null), json!(["B"]), vec![2, 4]),
        (json!("A"), json!(["B"]), vec![1]),
        (json!("B"), json!(null), vec![2]),
        (json!("' OR 1=1 --"), json!(null), vec![]),
        (json!(null), json!(["B", "C"]), vec![2, 3, 4]),
        (json!(null), json!([]), vec![1, 2, 3, 4]),
    ] {
        table.update_env(kw! {current_tenant:current,allowed_tenant:allowed});
        for q in [&peers_without_list, &peers_with_list] {
            assert_eq!(
                fetch(q)?,
                [expected.iter().filter(|&&id| id != 1).count() as i64]
            );
        }
        for q in [&base, &simple, &from_list] {
            assert_eq!(fetch(q)?, expected);
        }
        assert_eq!(fetch(&count)?, [expected.len() as i64]);
        let doubled: Vec<i64> = expected
            .iter()
            .filter(|&&id| id > 1)
            .flat_map(|&id| [id, id])
            .collect();
        assert_eq!(fetch(&composed)?, doubled);
        assert_eq!(fetch(&unrestricted)?, [1, 2, 3, 4, 5, 6]);
    }
    table.update_env(kw! {allowed_tenant:json!("not a list")});
    assert!(fetch(&base).is_err());
    assert!(fetch(&peers_without_list).is_err());
    assert!(fetch(&peers_with_list).is_err());
    Ok(())
}

#[test]
fn sqlite_policy() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(ROWS)?;
    exercise(notes("sqlite", "temp")?, |query| {
        Ok(query.query_sqlite(&db, |row| row.get(0))?)
    })
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN and a temporary table"]
fn postgres_policy() -> Test {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    db.batch_execute(ROWS)?;
    exercise(notes("postgres", "pg_temp")?, |query| {
        Ok(query
            .fetch(&mut db)?
            .iter()
            .map(|r| {
                r.try_get::<_, i64>(0)
                    .unwrap_or_else(|_| i64::from(r.get::<_, i32>(0)))
            })
            .collect())
    })
}

#[test]
fn invalid_options() -> Test {
    for backend in ["postgres", "sqlite", "mysql", "duckdb", "mssql"] {
        let t = notes(backend, "app")?;
        for options in [
            kw! {for_update:"LOCKED"},
            kw! {for_update:1},
            kw! {for_update:true,distinct:true},
            kw! {for_update:true,columns:"$id",group_by:"$id"},
            kw! {excludeDraft:false,exclude_draft:false},
            kw! {excludeLogicalDeleted:"true"},
            kw! {ignorePartition:0},
            kw! {addPkeyColumn:"false"},
        ] {
            assert!(t.query(options).is_err(), "{backend}");
        }
        assert!(t
            .sql_query(kw! {columns:"$id",for_update:true})
            .query(kw! {columns:"$id"})
            .compiled()
            .is_err());
        assert_eq!(
            t.query(kw! {columns:"$id",for_update:true}).is_ok(),
            backend != "duckdb"
        );
        for mode in ["NOWAIT", "SKIP LOCKED"] {
            assert_eq!(
                t.query(kw! {columns:"$id",for_update:mode}).is_ok(),
                matches!(backend, "postgres" | "mysql")
            );
        }
    }
    Ok(())
}

#[test]
fn sqlite_reservation() -> Test {
    let url = "file:asqueel_policy_test?mode=memory&cache=shared";
    let a = rusqlite::Connection::open(url)?;
    let b = rusqlite::Connection::open(url)?;
    b.busy_timeout(std::time::Duration::ZERO)?;
    a.execute_batch(&ROWS.replace("CREATE TEMP TABLE", "CREATE TABLE"))?;
    let t = notes("sqlite", "main")?;
    let lock = t.query(kw! {columns:"$id",for_update:true,order_by:"$id"})?;
    assert_eq!(
        lock.lock_target(),
        Some(("\"main\".\"note\"", "\"note_key\""))
    );
    for existing in [false, true] {
        if existing {
            a.execute_batch("BEGIN DEFERRED")?;
        }
        assert_eq!(lock.fetch(&a)?.len(), 4);
        assert!(!a.is_autocommit());
        let err = b.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert!(matches!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseLocked | rusqlite::ErrorCode::DatabaseBusy)
        ));
        a.execute_batch("ROLLBACK")?;
        b.execute_batch("BEGIN IMMEDIATE; ROLLBACK")?;
    }
    Ok(())
}

#[test]
#[ignore = "uses two connections to a disposable ASQUEEL_TEST_DSN"]
fn postgres_row_locks() -> Test {
    let dsn = std::env::var("ASQUEEL_TEST_DSN")?;
    let mut a = postgres::Client::connect(&dsn, postgres::NoTls)?;
    let mut b = postgres::Client::connect(&dsn, postgres::NoTls)?;
    let schema = format!("asq_lock_{}", std::process::id());
    let mut setup = a.transaction()?;
    setup.batch_execute(&format!(
        "CREATE SCHEMA {schema}; SET LOCAL search_path TO {schema}; {}",
        ROWS.replace("CREATE TEMP TABLE", "CREATE TABLE")
    ))?;
    setup.commit()?;
    let check = (|| -> Test {
        b.batch_execute("SET statement_timeout='3s'")?;
        let t = notes("postgres", &schema)?;
        let mut tx = a.transaction()?;
        let first = t.query(kw! {columns:"$id",order_by:"$id",limit:1,for_update:true})?;
        assert_eq!(first.fetch(&mut tx)?[0].get::<_, i32>(0), 1);
        let nowait = t.query(kw! {columns:"$id",r#where:"$id=:id",id:1,for_update:"NOWAIT"})?;
        let Err(asqueel::FetchError::Postgres(error)) = nowait.fetch(&mut b) else {
            panic!("expected lock conflict")
        };
        assert_eq!(
            error.code(),
            Some(&postgres::error::SqlState::LOCK_NOT_AVAILABLE)
        );
        let skip = t.query(kw! {columns:"$id",order_by:"$id",for_update:"SKIP LOCKED"})?;
        let ids = skip
            .fetch(&mut b)?
            .iter()
            .map(|r| r.get::<_, i32>(0))
            .collect::<Vec<_>>();
        assert_eq!(ids, [2, 3, 4]);
        let count = t.sql_query(kw! {for_update:"SKIP LOCKED"}).count()?;
        assert_eq!(count.fetch(&mut b)?[0].get::<_, i64>("gnr_row_count"), 3);
        tx.rollback()?;
        assert_eq!(count.fetch(&mut b)?[0].get::<_, i64>("gnr_row_count"), 4);
        assert_eq!(nowait.fetch(&mut b)?.len(), 1);
        Ok(())
    })();
    a.batch_execute(&format!("DROP TABLE {schema}.note; DROP SCHEMA {schema}"))?;
    check
}

#[test]
#[ignore = "run tests/raw_dialects.py"]
fn export_policies() -> Test {
    let path = std::env::var("ASQUEEL_POLICY_CASES")?;
    let mysql = std::env::var("ASQUEEL_MYSQL_SCHEMA")?;
    let mut fixtures = json!({"ddl":ROWS.replace("CREATE TEMP TABLE","CREATE TABLE")});
    for (backend, schema) in [
        ("mysql", mysql.as_str()),
        ("duckdb", "main"),
        ("mssql", "dbo"),
    ] {
        let t = notes(backend, schema)?;
        t.update_env(kw! {allowed_tenant:json!(["A","C"])});
        let peer_count =
            || t.query(kw! {columns:"$visible_peers",r#where:"$id=1",ignorePartition:true});
        let allowed_peers = peer_count()?;
        let allowed = t.query(kw! {columns:"$id",order_by:"$id"})?;
        t.update_env(kw! {current_tenant:"A"});
        let current_peers = peer_count()?;
        let current = t.query(kw! {columns:"$id",order_by:"$id"})?;
        let marked=t.query(kw!{columns:"$id",order_by:"$id",exclude_draft:false,exclude_logical_deleted:"mark",addPkeyColumn:true})?;
        let all = t.query(kw! {columns:"$id",order_by:"$id",ignore_partition:true})?;
        fixtures[backend] = json!({"allowed":allowed,"current":current,"marked":marked,"all":all,"allowed_peers":allowed_peers,"current_peers":current_peers});
        if backend == "mssql" {
            let locked = t.query(kw! {columns:"$id",order_by:"$id",for_update:true})?;
            assert!(locked.sql.contains("WITH (UPDLOCK, ROWLOCK)"));
            fixtures["mssql"]["locked"] = json!(locked);
            let bit=t.query(kw!{columns:"$id,$draft,NOT $draft AS visible,CASE WHEN $draft THEN 1 ELSE 0 END AS flagged",where:"$draft OR NOT $draft OR $draft IS NULL",exclude_draft:false,ignore_partition:true,order_by:"$id"})?;
            fixtures["mssql"]["bits"] = json!(bit);
        }
        if backend == "mysql" {
            let first = t.query(kw! {columns:"$id",where:"$id=:id",id:1,for_update:true})?;
            let nowait = t.query(kw! {columns:"$id",where:"$id=:id",id:1,for_update:"NOWAIT"})?;
            let skip = t.query(
                kw! {columns:"$id",order_by:"$id",ignorePartition:true,for_update:"SKIP LOCKED"},
            )?;
            let count = t
                .sql_query(kw! {ignorePartition:true,for_update:"SKIP LOCKED"})
                .count()?;
            fixtures["locks"] = json!({"first":first,"nowait":nowait,"skip":skip,"count":count});
        }
    }
    std::fs::write(path, serde_json::to_vec(&fixtures)?)?;
    Ok(())
}

#[test]
fn literal_and_live_bindings_survive_partition_change() -> Test {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(ROWS)?;
    let t = notes("sqlite", "temp")?;
    t.update_env(kw! {label:"initial",current_tenant:"A"});
    let q = t.query(kw! {columns:"$id,$frozen,:env_label AS live"})?;
    t.update_env(kw! {label:"changed",current_tenant:"B"});
    let rows = q.query_sqlite(&conn, |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    assert_eq!(rows, [(2, "initial".to_string(), "changed".to_string())]);
    Ok(())
}
