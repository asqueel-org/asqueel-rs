use asqueel::{
    asqueel,
    hooks::{InsertHooks, Record},
};
use rusqlite::Connection;
use serde_json::json;

#[test]
fn insert_binds_transformed_values_and_respects_the_callers_transaction() {
    let source = asqueel!(db [packages [package { name: "sales" } [
        table { name: "customer", pkey: "id" } [
            column { name: "id", dtype: "I" },
            column { name: "name", sqlname: "display name" },
        ],
    ]]])
    .unwrap();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE sales_customer (id INTEGER PRIMARY KEY, "display name" TEXT);
                        BEGIN;"#,
    )
    .unwrap();
    let mut db = asqueel::SqliteSession::from_connection(db);
    let mut hooks = InsertHooks::new(&source);
    hooks
        .register("sales.customer", "trigger_onInserting", |r, _| {
            r.insert("name".into(), json!("L'OREILLY"));
            Ok(())
        })
        .unwrap();
    let record = Record::from_iter([("id".into(), json!(1)), ("name".into(), json!("input"))]);
    hooks
        .insert_sqlite(&mut db, "sales.customer", record.clone())
        .unwrap();
    let names = asqueel::CompiledQuery::new(
        r#"SELECT "display name" FROM sales_customer"#.into(),
        Default::default(),
    );
    assert_eq!(
        db.query_map(&names, |r| r.get::<_, String>(0)).unwrap(),
        ["L'OREILLY"]
    );
    // A driver error rolls back the earlier insert too, and permits immediate reuse.
    assert!(matches!(
        hooks.insert_sqlite(&mut db, "sales.customer", record),
        Err(asqueel::hooks::InsertError::Sqlite(
            rusqlite::Error::SqliteFailure(_, _)
        ))
    ));
    assert!(db
        .query_map(&names, |r| r.get::<_, String>(0))
        .unwrap()
        .is_empty());
    db.commit().unwrap();
}

#[test]
fn insert_or_update_keeps_the_original_row_and_transaction() {
    let source = asqueel!(db [package {name:"sales"} [
        table {name:"customer",pkey:"id"} [
            column {name:"id",dtype:"I"},
            column {name:"name",dtype:"T"},
            column {name:"city",dtype:"T"}
        ]
    ]])
    .unwrap();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE sales_customer(id INTEGER PRIMARY KEY, name TEXT, city TEXT)")
        .unwrap();
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(&source);
    let table = "sales.customer";
    let row =
        |name: &str| Record::from_iter([("id".into(), json!(0)), ("name".into(), json!(name))]);
    let mut first = row("Ada");
    first.insert("city".into(), json!("Rome"));
    hooks.insert_or_update(&mut db, table, first).unwrap();
    db.commit().unwrap();
    hooks.insert_or_update(&mut db, table, row("Bea")).unwrap();
    let q = asqueel::CompiledQuery::new(
        "SELECT name || city FROM sales_customer".into(),
        Default::default(),
    );
    assert_eq!(
        db.query_map(&q, |r| r.get::<_, String>(0)).unwrap(),
        ["BeaRome"]
    );
    db.rollback().unwrap();
    assert_eq!(
        db.query_map(&q, |r| r.get::<_, String>(0)).unwrap(),
        ["AdaRome"]
    );
}

#[test]
fn direct_writes_bypass_callbacks() {
    let source = asqueel!(db [package {name:"sales"} [
        table {name:"customer",pkey:"id"} [column {name:"id",dtype:"I"}, column {name:"name",dtype:"T"}]
    ]]).unwrap();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE sales_customer(id INTEGER PRIMARY KEY, name TEXT)")
        .unwrap();
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(&source);
    let table = "sales.customer";
    for event in [
        "trigger_onInserting",
        "trigger_onUpdating",
        "trigger_onDeleting",
    ] {
        hooks
            .register(table, event, |_, _| panic!("Unexpected trigger"))
            .unwrap();
    }
    let mut row = Record::from_iter([("id".into(), json!(1)), ("name".into(), json!("Ada"))]);
    hooks
        .sql_insert(&mut db, table, row.clone(), vec![])
        .unwrap();
    row.insert("name".into(), json!("Bea"));
    hooks
        .sql_update(&mut db, table, row.clone(), None, None, vec![])
        .unwrap();
    let q =
        asqueel::CompiledQuery::new("SELECT name FROM sales_customer".into(), Default::default());
    assert_eq!(
        db.query_map(&q, |r| r.get::<_, String>(0)).unwrap(),
        ["Bea"]
    );
    for _ in 0..2 {
        hooks
            .sql_delete(&mut db, table, row.clone(), vec![])
            .unwrap();
    }
    assert!(db
        .query_map(&q, |r| r.get::<_, String>(0))
        .unwrap()
        .is_empty());
}

#[test]
fn selection_terminals_follow_the_filter_and_order() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{kw, Table};
    let source = asqueel!(db {implementation:"sqlite"} [package {name:"sales",sqlprefix:false} [
        table {name:"customer",pkey:"id"} [column {name:"id",dtype:"I"}, column {name:"name",dtype:"T"}]
    ]])?;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE customer(id INTEGER PRIMARY KEY, name TEXT);
        INSERT INTO customer VALUES (1,'Ada'),(2,'Ben'),(3,'Cid')",
    )?;
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(&source);
    let t = Table::from_source(&source, "sales.customer")?;
    let q = t.sql_query(kw! {columns:"$id",where:"$id < :upper",upper:3,order_by:"$id DESC"});
    assert_eq!(q.fetch_pkeys(&mut db)?, vec![json!(2), json!(1)]);
    let all = t.sql_query(kw! {columns:"$id,$name", order_by:"$id DESC"});
    assert_eq!(all.fetch_record(&mut db, false)?.unwrap()["id"], json!(3));
    assert_eq!(
        all.fetch_as_dict(&mut db, Some("name"), true)?
            .get(&json!("Ada")),
        Some(&json!(1))
    );
    assert_eq!(all.fetch_grouped(&mut db, Some("name"))?.len(), 3);
    assert_eq!(all.fetch_as_bag(&mut db, None)?.len(), 3);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&all.fetch_as_json(&mut db)?)?[0]["name"],
        json!("Cid")
    );
    let replacement = std::collections::BTreeMap::from([("upper".to_owned(), json!(2))]);
    assert_eq!(
        q.with_params(replacement.clone())?.fetch_pkeys(&mut db)?,
        vec![json!(1)]
    );
    assert_eq!(q.fetch_pkeys(&mut db)?, vec![json!(2), json!(1)]);
    let bound = t.sql_query(kw! {columns:"$id",where:"$id < :upper",sqlparams:kw!{upper:3}});
    assert_eq!(
        bound.with_params(replacement)?.fetch_pkeys(&mut db)?,
        vec![json!(1)]
    );
    assert!(q
        .with_params(std::collections::BTreeMap::from([(
            "unknown".to_owned(),
            json!(1)
        )]))
        .is_err());
    for format in ["json", "csv", "tytx"] {
        let mut data = Vec::new();
        assert_eq!(all.fetch_to(&mut db, &mut data, format)?, 3);
        all.sql_delete(&mut db, &mut hooks, vec![])?;
        assert_eq!(
            hooks.sql_insert_file(&mut db, "sales.customer", &data[..], format, vec![])?,
            3
        );
        assert_eq!(
            all.fetch_record(&mut db, false)?.unwrap()["name"],
            json!("Cid")
        );
        db.rollback()?;
    }
    let patch = Record::from_iter([("name".into(), json!("Common"))]);
    assert_eq!(
        q.update_values(&mut db, &mut hooks, &patch)?,
        vec![json!(2), json!(1)]
    );
    let mut next = Record::new();
    hooks.lock(&mut db, "sales.customer", None, false)?;
    assert!(hooks.check_pkey(&mut db, "sales.customer", &mut next)?);
    assert_eq!(next["id"], json!(4));
    assert!(!hooks.check_pkey(&mut db, "sales.customer", &mut next)?);
    assert_eq!(
        hooks.new_pkey_value(&mut db, "sales.customer", &mut Record::new())?,
        Some(json!(4))
    );
    let groups = all.fetch_grouped_bag(&mut db, Some("name"))?;
    assert_eq!(groups.len(), 2);
    assert!(
        matches!(groups.get_item_static("Common"),Some(genro_bag::Value::List(rows)) if rows.len()==2)
    );
    let keys = q.update(&mut db, &mut hooks, |row| {
        row.insert("name".into(), json!("Edited"));
        Ok(())
    })?;
    assert_eq!(keys, vec![json!(2), json!(1)]);
    let rows = q.delete(&mut db, &mut hooks)?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], json!("Edited"));
    db.rollback()?;
    assert_eq!(q.fetch_pkeys(&mut db)?, vec![json!(2), json!(1)]);
    Ok(())
}

/// The Python and JavaScript probes consume the same rows, projections and results.
#[test]
fn shared_language_parity() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{kw, Table};
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/language_parity.json"))?;
    let source = asqueel!(db {name:"shop",implementation:"sqlite"} [package {name:"hr",sqlprefix:false} [
        table {name:"employee",pkey:"id"} [
            column {name:"id",dtype:"I"},
            column {name:"manager_id",dtype:"I"} [
                relation {related_column:"hr.employee.id",relation_name:"reports"}
            ],
            column {name:"amount",dtype:"I"},
            recursiveRelation {name:"ancestors",relation:"@manager_id"}
        ]
    ]])?;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE employee(id INTEGER PRIMARY KEY, manager_id INTEGER, amount INTEGER)",
    )?;
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(&source);
    let t = Table::from_source(&source, "hr.employee")?;
    for row in fixture["rows"].as_array().unwrap() {
        hooks.insert_or_update(&mut db, "hr.employee", row.as_object().unwrap().clone())?;
    }
    for (name, projection) in fixture["cases"].as_object().unwrap() {
        let q = t.sql_query(kw! {columns:projection.as_str().unwrap(),order_by:"$id"});
        let rows: Vec<Record> = serde_json::from_str(&q.fetch_as_json(&mut db)?)?;
        let values: Vec<_> = rows.iter().map(|row| &row["n"]).collect();
        assert_eq!(json!(values), fixture["expected"][name.as_str()], "{name}");
    }
    db.commit()?;
    let q=t.sql_query(kw!{columns:"$id",where:"$amount > :floor",sqlparams:json!({"floor":2}),order_by:"$id",limit:1});
    assert_eq!(
        q.sql_update(
            &mut db,
            &mut hooks,
            json!({"amount":42}).as_object().unwrap().clone(),
            vec![]
        )?,
        1
    );
    let modified = t.sql_query(kw! {columns:"$amount",where:"$id=2"});
    let read = |db: &mut asqueel::SqliteSession| modified.fetch_as_json(db);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&read(&mut db)?)?,
        json!([{"amount":42}])
    );
    assert_eq!(q.sql_delete(&mut db, &mut hooks, vec![])?, 1);
    assert_eq!(read(&mut db)?, "[]");
    db.rollback()?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&read(&mut db)?)?,
        json!([{"amount":13}])
    );
    let input = b"id,manager_id,amount\r\n5,,42\r\n6,5,11\r\n";
    assert_eq!(
        hooks.sql_insert_csv(&mut db, "hr.employee", &input[..], vec![])?,
        2
    );
    let additional = json!({"id":7,"amount":12}).as_object().unwrap().clone();
    assert_eq!(
        hooks
            .sql_insert_batch(&mut db, "hr.employee", [additional], vec![])?
            .len(),
        1
    );
    let added = t.sql_query(kw! {columns:"$id",where:"$id>4",order_by:"$id"});
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&added.fetch_as_json(&mut db)?)?,
        json!([{"id":5},{"id":6},{"id":7}])
    );
    db.rollback()?;
    let bad = b"id,amount\n5,10\n6,invalid\n";
    assert!(hooks
        .sql_insert_csv(&mut db, "hr.employee", &bad[..], vec![])
        .is_err());
    db.rollback()?;
    assert_eq!(added.fetch_as_json(&mut db)?, "[]");
    let all = t.sql_query(kw! {columns:"$id",order_by:"$id"});
    assert!(all.serverfetch(&mut db, 0).is_err());
    let pages = all.iterfetch(&mut db, 3)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [3, 1, 0]);
    {
        let mut root = t
            .record(1)
            .join_condition(
                "@reports",
                "$id=:chosen",
                Record::from_iter([("chosen".into(), json!(3))]),
            )?
            .output(&mut db, "bag")?;
        let filtered = root.resolve("@reports")?;
        assert!(filtered.bag.get_node("2").is_none());
        assert!(filtered.bag.get_node("3").is_some());
    }
    {
        let authorized = std::cell::Cell::new(0);
        let grant = |_: &str, _: Option<&str>| {
            authorized.set(authorized.get() + 1);
            true
        };
        let pending = t.record(2).authorize(&grant);
        assert_eq!(authorized.get(), 0);
        let mut child = pending.output(&mut db, "bag")?;
        assert_eq!(authorized.get(), 1);
        let mut parent = child.resolve("@manager_id")?;
        assert_eq!(
            parent.bag.get_item_static("id"),
            Some(genro_bag::Value::from(json!(1)))
        );
        let reports = parent.resolve("@reports")?;
        assert!(reports.bag.get_node("2").is_some());
        assert!(reports.bag.get_node("3").is_some());
        assert_eq!(authorized.get(), 3);
    }
    assert!(t
        .record(1)
        .authorize(&|_, _| false)
        .output(&mut db, "bag")
        .is_err());
    assert!(t
        .record(99)
        .ignore_missing(true)
        .output(&mut db, "bag")?
        .bag
        .get_node("id")
        .is_none());
    for (limit, offset, expected) in [(0, 0, true), (1, 3, true), (1, 4, false)] {
        assert_eq!(
            t.sql_query(kw! {columns:"$id",order_by:"$id",limit:limit,offset:offset})
                .exists(&mut db)?,
            expected
        );
    }
    assert!(all.exists(&mut db)?);
    assert!(!t
        .sql_query(kw! {columns:"$id",where:"$id>99"})
        .exists(&mut db)?);
    assert!(!all.describe("en")?.text.is_empty());
    assert!(all.describe("it").is_err());
    assert!(t
        .sql_query(kw! {columns:"$id",where:"$id>:floor",floor:0,sqlparams:kw!{floor:1}})
        .compiled()
        .is_err());
    let mut cursor = all.cursor(&mut db)?;
    assert_eq!(cursor.fetchone()?.unwrap()["id"], 1);
    assert_eq!(cursor.fetchall()?.len(), 3);
    cursor.close()?;
    assert!(cursor.fetchone().is_err());
    Ok(())
}

#[test]
#[ignore = "requires an isolated PostgreSQL server"]
fn postgres_named_cursor() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{kw, PostgresSession, Table};
    let mut db = PostgresSession::connect(&std::env::var("ASQUEEL_TEST_DSN")?)?;
    let source = asqueel!(
        db {
            name: "shop",
            implementation: "postgres"
        }[package {
            name: "catalog",
            sqlschema: "pg_catalog",
            sqlprefix: false
        }[table {
            name: "pg_class",
            pkey: "relname"
        }[column {
            name: "relname",
            dtype: "T"
        }]]]
    )?;
    let t = Table::from_source(&source, "catalog.pg_class")?;
    let q = t.sql_query(
        kw! {columns:"$relname",where:"$relname=:target",sqlparams:json!({"target":"pg_class"})},
    );
    let pages = q.iterfetch(&mut db, 2)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(pages[0][0]["relname"], "pg_class");
    assert_eq!(pages.len(), 2);
    assert!(pages[1].is_empty());
    db.commit()?;
    Ok(())
}

#[test]
fn computed_columns_are_session_bound() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{kw, Table};
    let source = asqueel!(db {implementation:"sqlite"} [package {name:"sales",sqlprefix:false} [
    table {name:"customer",pkey:"id"} [column {name:"id",dtype:"I"},
    computedColumn {name:"twice",dtype:"I",depends_on:"$id"},
    computedColumn {name:"score",dtype:"I",depends_on:"$twice",method:"plus"},
    computedColumn {name:"cycle",depends_on:"$cycle"}]
    ]])?;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE customer(id INTEGER PRIMARY KEY);INSERT INTO customer VALUES (7)",
    )?;
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let t = Table::from_source(&source, "sales.customer")?;
    let q = t.sql_query(kw! {columns:"$id AS x,$score AS y"});
    assert!(q
        .fetch(&mut db)
        .unwrap_err()
        .to_string()
        .contains("computedColumn_twice"));
    db.current_env_mut().insert("increment".into(), json!(1));
    db.register_computed("sales.customer", "computedColumn_twice", |_, row, field| {
        assert_eq!(field, "twice");
        Ok(json!(row["id"].as_i64().unwrap() * 2))
    });
    db.register_computed("sales.customer", "plus", |session, row, field| {
        assert_eq!(field, "score");
        Ok(json!(
            row["twice"].as_i64().unwrap() + session.current_env()["increment"].as_i64().unwrap()
        ))
    });
    db.on_fetch("sales.customer", |_, rows| {
        for row in rows {
            assert!(!row.contains_key("twice"));
            assert!(!row.contains_key("id"));
        }
        Ok(())
    });
    assert_eq!(json!(q.fetch(&mut db)?), json!([{"x":7,"y":15}]));
    assert_eq!(q.cursor(&mut db)?.fetchone()?.unwrap()["y"], 15);
    for options in [
        kw! {columns:"$cycle"},
        kw! {columns:"$score",distinct:true},
        kw! {columns:"$score",order_by:"$score"},
        kw! {columns:"$id",where:"$score>0"},
        kw! {columns:"SUM($score) AS total"},
        kw! {columns:"$id",group_by:"$score"},
        kw! {columns:"$id",group_by:"$id",having:"$score>0"},
    ] {
        assert!(t.sql_query(options).compiled().is_err());
    }
    t.sql_query(kw! {columns:"$id,$score",distinct:true})
        .compiled()?;
    t.sql_query(kw! {columns:"$id,$score",group_by:"$id"})
        .compiled()?;
    Ok(())
}

#[test]
fn prepared_system_fields_and_scoped_counter_follow_rollback(
) -> Result<(), Box<dyn std::error::Error>> {
    let source = asqueel!(db {implementation:"sqlite"} [package {name:"sales",sqlprefix:false} [
        table {name:"bill",pkey:"id"} [column {name:"id",dtype:"I"}, column {name:"region",dtype:"T"},
        options[sysFields {id:false,ldel:false},counter {field:"sequence_no",scope:"region"}]]
    ]])?;
    let catalog = asqueel::SqlModelCatalog::new(&source)?;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE bill(id INTEGER PRIMARY KEY, region TEXT, sequence_no INTEGER,
        __ins_ts TEXT, __mod_ts TEXT, __ins_user TEXT, __mod_user TEXT)",
    )?;
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(catalog.source());
    hooks.current_env_mut().insert("user".into(), json!("Ada"));
    for (id, region, n) in [(1, "A", 1), (2, "B", 1), (3, "A", 2), (4, "A", 1)] {
        let record =
            Record::from_iter([("id".into(), json!(id)), ("region".into(), json!(region))]);
        let saved = hooks.insert(&mut db, "sales.bill", record)?;
        assert_eq!(saved["sequence_no"], json!(n));
        assert_eq!(saved["__ins_user"], json!("Ada"));
        assert!(saved["__ins_ts"].as_str().unwrap().ends_with("+00:00"));
        if id == 3 {
            db.rollback()?;
        }
    }
    db.rollback()?;
    Ok(())
}

#[test]
fn relative_indexes_share_the_extension_transaction() -> Result<(), Box<dyn std::error::Error>> {
    let source = asqueel!(db {implementation:"sqlite"} [package {name:"sales",sqlprefix:false} [
      table {name:"parent",pkey:"id"} [column {name:"id",dtype:"I"}],
      table {name:"parent_xtd",pkey:"id"} [column {name:"id",dtype:"I"},column {name:"main_id",dtype:"I"}],
      table {name:"line",pkey:"id"} [column {name:"id",dtype:"I"},
          column {name:"parent_id",dtype:"I"} [relation {related_column:"sales.parent.id"}],
          options[relidx {relation:"@parent_id",field:"sequence_no"}]]
    ]])?;
    let catalog = asqueel::SqlModelCatalog::new(&source)?;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE parent(id INTEGER PRIMARY KEY);
 CREATE TABLE parent_xtd(id INTEGER PRIMARY KEY,main_id INTEGER,sales_line_relidx INTEGER);
 CREATE TABLE line(id INTEGER PRIMARY KEY,parent_id INTEGER,sequence_no INTEGER);
 INSERT INTO parent VALUES (1),(2);",
    )?;
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(catalog.source());
    for (id, parent, n) in [(1, 1, 1), (2, 2, 1), (3, 1, 2), (4, 1, 2)] {
        let row = Record::from_iter([
            ("id".into(), json!(id)),
            ("parent_id".into(), json!(parent)),
        ]);
        assert_eq!(
            hooks.insert(&mut db, "sales.line", row)?["sequence_no"],
            json!(n)
        );
        if id == 2 {
            db.commit()?;
        }
        if id == 3 {
            db.rollback()?;
        }
    }
    db.rollback()?;
    Ok(())
}

#[test]
fn import_types_and_failed_batches() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{kw, Table};
    let source = asqueel!(db {implementation:"sqlite"} [package {name:"sales",sqlprefix:false} [
      table {name:"sample",pkey:"id"} [column {name:"id",dtype:"I"},column {name:"active",dtype:"B"},
      column {name:"day",dtype:"D"},column {name:"cost",dtype:"N"},column {name:"rate",dtype:"R"},column {name:"name",dtype:"T"}]
    ]])?;
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE sample(id INTEGER PRIMARY KEY,active BOOLEAN,day TEXT,cost TEXT,rate REAL,name TEXT)")?;
    let mut db = asqueel::SqliteSession::from_connection(conn);
    let mut hooks = InsertHooks::new(&source);
    let model = Table::from_source(&source, "sales.sample")?;
    let query = model.sql_query(kw! {columns:"$id",order_by:"$id"});
    let row = json!({"id":"1_001","active":"Y","rate":"1.75","day":"2024-02-29","cost":"12.3400","name":"Città"});
    let parsed = hooks.adapt_record("sales.sample", row.as_object().unwrap().clone())?;
    assert_eq!(
        json!(parsed),
        json!({"id":1001,"active":true,"rate":1.75,"day":"2024-02-29","cost":"12.3400","name":"Città"})
    );
    for (key, bad) in [
        ("active", "unknown"),
        ("id", "1__1"),
        ("day", "2023-02-29"),
        ("rate", "invalid"),
        ("cost", "2..3"),
    ] {
        assert!(hooks
            .adapt_record(
                "sales.sample",
                Record::from_iter([(key.into(), json!(bad))])
            )
            .is_err());
        assert_eq!(
            hooks.adapt_record(
                "sales.sample",
                Record::from_iter([(key.into(), json!(" "))])
            )?[key],
            serde_json::Value::Null
        );
    }
    for (format, input) in [
        ("json", r#"[{"id":1,"active":"N"},{"id":2,"active":"bad"}]"#),
        ("csv", "id,active\n1,N\n2,bad\n"),
    ] {
        assert!(hooks
            .sql_insert_file(&mut db, "sales.sample", input.as_bytes(), format, vec![])
            .is_err());
        db.rollback()?;
        assert!(query.fetch_pkeys(&mut db)?.is_empty());
    }
    Ok(())
}
