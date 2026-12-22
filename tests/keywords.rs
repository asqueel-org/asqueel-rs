use asqueel::prelude::*;
use serde_json::json;

#[test]
fn groups_resume_in_order_after_a_rejected_member_and_keep_their_defaults() -> Result<(), String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("billing", kw! {implementation: "postgres"})?;
    let mut pkg = db.package("sales", kw! {})?;
    let mut table = pkg.table("customer", kw! {})?;
    assert!(table.colgroup("invalid", kw! {col_notnull: 12}).is_err());
    let mut cc = table.colgroup("address", kw! {col_dtype: "T"})?;
    cc.column("street", kw! {})?;
    cc.column("street", kw! {})?;
    assert!(cc.column("street", kw! {dtype:"I"}).is_err());
    cc.column("city", kw! {})?;
    table.column("email", kw! {})?;
    assert!(table.colgroup("address", kw! {col_dtype: "I"}).is_err());
    let mut cc = table.colgroup("address", kw! {})?;
    cc.column("number", kw! {dtype: "I"})?;
    cc.alias_column("copy", "$number", kw! {})?;
    let bag = model.finish()?;
    let table = bag
        .get_node("db.packages.sales.tables.customer")
        .unwrap()
        .value
        .as_bag()
        .unwrap();
    for (name, ordinal, dtype) in [
        ("columns.street", "address.001", "T"),
        ("columns.city", "address.002", "T"),
        ("columns.number", "address.003", "I"),
        ("virtual_columns.copy", "address.004", "T"),
    ] {
        let node = table.get_node(name).unwrap();
        assert_eq!(node.attrs["group"], ordinal.into());
        assert_eq!(node.attrs["dtype"], dtype.into());
    }
    assert!(!table
        .get_node("columns.email")
        .unwrap()
        .attrs
        .contains_key("group"));
    assert!(table.get_node("colgroup_invalid").is_none());
    Ok(())
}

#[test]
fn query_checks_keyword_names_types_and_bindings() {
    let t = Table::new("sales", "invoice", &[("id", "id")]).unwrap();
    let expected = t
        .select("$id", Some(("$id = :n", json!(7))), Some("$id DESC"))
        .unwrap();
    assert_eq!(
        t.query(kw! {columns:"$id", where:"$id = :n", sqlparams:kw!{n:7}, order_by:"$id DESC"})
            .unwrap(),
        expected
    );
    assert_eq!(
        t.query(
            kw! {columns:"$id", where:"$id = :n", sqlparams:json!({"n":7}), order_by:"$id DESC"}
        )
        .unwrap(),
        expected
    );
    assert!(t.query(kw! {columns:"$id", order:"$id"}).is_err());
    assert!(t.query(kw! {columns:"$id", sqlparams:"n"}).is_err());
    assert_eq!(
        t.query(kw! {columns:"$id", where:"$id = :n"})
            .unwrap()
            .params["n"],
        serde_json::Value::Null
    );
    assert_eq!(
        t.query(kw! {columns:"$id", sqlparams:kw!{n:7}})
            .unwrap()
            .params["n"],
        7
    );
    let symbolic = t
        .query(kw! {columns:"$id", where:"$id=:other", sqlparams:kw!{other:"$id"}})
        .unwrap();
    assert!(symbolic.sql.contains(r#"WHERE ("t0"."id"="t0"."id")"#));
    assert_eq!(symbolic.params["other"], "$id");
}

#[test]
fn selector_uses_physical_names_and_separate_bindings_for_filter_and_search() {
    let source = asqueel::asqueel!(db { implementation: "postgres" } [packages [
        package { name: "app", sqlschema: "billing", sqlprefix: true } [
            table { name: "state", sqlschema: "geo", sqlname: "state list", pkey: "code" } [
                column { name: "code", sqlname: "iso" },
                column { name: "name", sqlname: "label" }
            ],
            table { name: "customer", sqlname: "client list", pkey: "id" } [
                column { name: "id" }, column { name: "name", sqlname: "caption" },
                column { name: "state", sqlname: "region" } [relation { related_column: "app.state.code" }]
            ]
        ]
    ]]).unwrap();
    let table = Table::from_source(&source, "app.customer").unwrap();
    // The consumer builds the search predicate, as Gramlot AsqueelSelect does in Python.
    let contains = ["$name", "@state.name"]
        .map(|field| {
            let expr = format!("COALESCE(CAST({field} AS TEXT),'')");
            format!("REPLACE({expr},:selector_query,'') <> {expr}")
        })
        .join(" OR ");
    let query = table
        .query(kw! {
            columns: "$id, @state.name", where: format!("($id = :id) AND ({contains})"),
            sqlparams: kw! { id: 5, selector_query: "%_'" },
            order_by: "$name, $id", limit: 3,
        })
        .unwrap();
    assert_eq!(query.params["id"], json!(5));
    assert_eq!(query.params["selector_query"], json!("%_'"));
    assert!(!query.sql.contains("%_'"));
    assert!(query.sql.contains(r#"FROM "billing"."client list""#));
    assert!(query
        .sql
        .contains(r#"LEFT JOIN "geo"."state list" AS "t1" ON (("t0"."region")="t1"."iso")"#));
    assert_eq!(query.sql.matches("LEFT JOIN").count(), 1);
    assert!(query.sql.contains(" AND (REPLACE(") && query.sql.contains(" OR REPLACE("));
    assert!(query
        .sql
        .ends_with("ORDER BY \"t0\".\"caption\", \"t0\".\"id\"\nLIMIT 3"));
}

#[test]
fn selector_rejects_invalid_limit_and_search_option() {
    let table = Table::new("public", "customer", &[("name", "caption")]).unwrap();
    for bad in [json!(-1), json!(2.5), json!(true), json!("2")] {
        assert!(table.query(kw! { columns: "$name", limit: bad }).is_err());
    }
    assert!(!table
        .query(kw! { columns: "$name", limit: 0 })
        .unwrap()
        .sql
        .contains("LIMIT"));
    let unpaged = table
        .query(kw! {columns:"$name", limit:false, offset:false})
        .unwrap();
    assert!(!unpaged.sql.contains("LIMIT") && !unpaged.sql.contains("OFFSET"));
    // Python query has no search argument.
    assert!(table
        .query(kw! { columns: "$name", search: kw! { fields: "$name", prefix: "x" } })
        .is_err());
}

#[test]
fn relation_keywords_define_both_paths_on_a_forward_declared_target(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("billing", kw! {implementation: "postgres"})?;
    let mut pkg = db.package("app", kw! {})?;
    let mut profile = pkg.table("profile", kw! {pkey: "id"})?;
    profile.column("id", kw! {})?;
    profile.column("owner_id", kw! {})?.relation(
        "app.customer",
        kw! {name: "owner", relation_name: "contact", one_one: true},
    )?;
    profile
        .column("editor_id", kw! {})?
        .relation("app.customer", kw! {one_one: "*"})?;
    profile
        .column("reviewer_id", kw! {})?
        .relation("app.customer", kw! {one_one: false})?;
    pkg.table("customer", kw! {pkey: "id"})?
        .column("id", kw! {})?;
    let source = model.finish()?;
    let customers = Table::from_source(&source, "app.customer")?;
    let profiles = Table::from_source(&source, "app.profile")?;
    let query = customers.query(kw! {columns: "@contact.id, @profile.id"})?;
    assert_eq!(query.sql.matches("LEFT JOIN").count(), 2);
    let query = profiles.query(kw! {columns: "@owner.id"})?;
    assert_eq!(query.sql.matches("LEFT JOIN").count(), 1);
    assert!(
        matches!(customers.query(kw! {columns: "@app_profile_reviewer_id.id"}),
                     Err(asqueel::Error::ManyRelation(name)) if name == "app_profile_reviewer_id")
    );
    Ok(())
}

#[test]
fn invoice_table_order_and_join_bindings_work_in_the_native_builder(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("billing", kw! {implementation: "sqlite"})?;
    let mut pkg = db.package("app", kw! {})?;
    pkg.table("customer", kw! {pkey: "id", sqlname: "customers"})?
        .column("id", kw! {})?;
    let mut invoice = pkg.table(
        "invoice",
        kw! {pkey: "id", sqlname: "bills", order_by: "$id DESC"},
    )?;
    invoice.column("id", kw! {})?;
    invoice
        .column("customer_id", kw! {})?
        .relation("app.customer.id", kw! {relation_name: "invoices"})?;
    let customers = Table::from_source(&model.finish()?, "app.customer")?;
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE customers(id INTEGER PRIMARY KEY);
                        CREATE TABLE bills(id INTEGER PRIMARY KEY, customer_id INTEGER);
                        INSERT INTO customers VALUES (1), (2);
                        INSERT INTO bills VALUES (1, 1), (2, 1);",
    )?;
    let columns = "@invoices.aggregate(join($id, :sep) AS ids)";
    let plan =
        customers.query(kw! {columns: columns, sqlparams: kw! {sep: ":"}, order_by: "$id"})?;
    assert_eq!(
        plan.query_sqlite(&conn, |r| r.get::<_, String>(0))?,
        ["2:1", ""]
    );
    assert_eq!(
        customers.query(kw! {columns: columns})?.params["sep"],
        serde_json::Value::Null
    );
    assert_eq!(
        customers
            .query(kw! {columns: columns, sqlparams: kw! {sep: ",", extra: "?"}})?
            .params["extra"],
        "?"
    );
    let raw = customers.into_raw_sql();
    let ordered = "@invoices.order_by('$id').aggregate(join($id, :sep) AS ids)";
    let plan = raw.query(kw! {columns: ordered, sqlparams: kw! {sep: ":"}, order_by: "$id"})?;
    assert_eq!(
        plan.query_sqlite(&conn, |r| r.get::<_, String>(0))?,
        ["1:2", ""]
    );
    Ok(())
}

#[test]
fn inverse_json_wildcard_skips_bag_columns_and_includes_static_formulas(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("billing", kw! {implementation: "sqlite"})?;
    let mut pkg = db.package("app", kw! {})?;
    let mut table = pkg.table(
        "entry",
        kw! {pkey: "id", sqlname: "entries", order_by: "$id DESC"},
    )?;
    table.column("id", kw! {})?;
    table
        .column("parent", kw! {})?
        .relation("app.entry.id", kw! {relation_name: "children"})?;
    table.column("payload", kw! {dtype: "X"})?;
    table.column("amount", kw! {})?;
    table.formula_column(
        "double_amount",
        "$amount * 2",
        kw! {dtype: "I", static: true},
    )?;
    let entries = Table::from_source(&model.finish()?, "app.entry")?;
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE entries(id INTEGER PRIMARY KEY, parent INTEGER, payload BLOB, amount INTEGER);
                        INSERT INTO entries VALUES (1, NULL, NULL, 0), (2, 1, NULL, 3), (3, 1, NULL, NULL);")?;
    let plan = entries
        .query(kw! {columns: "@children.aggregate(to_json() AS children)", order_by: "$id"})?;
    let rows = plan.query_sqlite(&conn, |r| r.get::<_, String>(0))?;
    let values = rows
        .iter()
        .map(|s| serde_json::from_str::<serde_json::Value>(s))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        values,
        [
            json!([{"id":3, "parent":1, "amount":null, "double_amount":null},
                               {"id":2, "parent":1, "amount":3, "double_amount":6}]),
            json!([]),
            json!([])
        ]
    );
    Ok(())
}

#[test]
fn model_policies_share_the_live_read_environment() -> Result<(), Box<dyn std::error::Error>> {
    let mut builder = ModelBuilder::new();
    let mut db = builder.db("policy", kw! {implementation:"sqlite"})?;
    let mut pkg = db.package("app", kw! {sqlprefix:false})?;
    let mut table = pkg.table("note", kw!{pkey:"id", partition_tenant:"tenant", draftField:"draft", logicalDeletionField:"removed"})?;
    table.column("id", kw! {dtype:"I"})?;
    table.column("tenant", kw! {unmodifiable:true})?;
    table.column("draft", kw! {dtype:"B"})?;
    table.column("removed", kw! {dtype:"T"})?;
    let source = builder.finish()?;
    let session = QueryEnvironment::default();
    let reader = session.table(&source, "app.note")?;
    let other = session.table(&source, "app.note")?;
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE note(id INTEGER,tenant TEXT,draft INT,removed TEXT);
        INSERT INTO note VALUES(1,'A',0,NULL),(2,'B',0,NULL),(3,'B',1,NULL),(4,'B',0,'yesterday');",
    )?;
    session.update(kw! {current_tenant:"A"});
    let query = reader.query(kw! {columns:"$id",order_by:"$id"})?;
    assert_eq!(query.params["env_current_tenant"], "A");
    let ids = || query.query_sqlite(&conn, |row| row.get::<_, i64>(0));
    assert_eq!(ids()?, [1]);
    other.update_env(kw! {current_tenant:"B"});
    assert_eq!(ids()?, [2]);
    assert_eq!(query.params["env_current_tenant"], "A");
    assert_eq!(
        query.fetch(&conn)?[0]["id"],
        rusqlite::types::Value::Integer(2)
    );
    Ok(())
}

#[test]
fn sales_builder_preserves_generated_key_options() -> Result<(), Box<dyn std::error::Error>> {
    let mut builder = ModelBuilder::new();
    let mut db = builder.db("sales", kw! {implementation: "postgres"})?;
    let mut package = db.package("sales", kw! {})?;
    let mut table = package.table("customer", kw! {pkey: "id"})?;
    table.column("id", kw! {dtype: "serial4", sqlname: "customer_key"})?;
    table.column("status", kw! {dtype: "T", sql_pg_default: "'new'"})?;
    table.column("tier", kw! {dtype: "I", default: 7})?;
    let mut table = package.table(
        "named_customer",
        kw! {pkey:"id", pkey_columns:"region,name", pkey_columns_joiner:"-"},
    )?;
    table.column("id", kw! {dtype:"T"})?;
    let source = builder.finish()?;
    let table = source
        .get_node("db.packages.sales.tables.customer")
        .unwrap()
        .value
        .as_bag()
        .unwrap();
    assert_eq!(
        table.get_item_static("columns.id?dtype"),
        Some("serial4".into())
    );
    assert_eq!(
        table.get_item_static("columns.status?sql_pg_default"),
        Some("'new'".into())
    );
    let named = source
        .get_node("db.packages.sales.tables.named_customer")
        .unwrap();
    assert_eq!(named.attrs["pkey_columns"], "region,name".into());
    assert_eq!(named.attrs["pkey_columns_joiner"], "-".into());
    Ok(())
}

#[test]
fn literal_filters_and_named_arguments() {
    let t = Table::new("main", "item", &[("id", "id"), ("name", "name")])
        .unwrap()
        .into_raw_sql();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE item(id int,name text);INSERT INTO item VALUES(1,'$id'),(2,NULL),(3,'Ada')",
    )
    .unwrap();
    for (filter, expected) in [
        (json!({"name":"$id"}), vec![1]),
        (json!({"name":null}), vec![2]),
        (json!({"$id":[1,3]}), vec![1, 3]),
        (json!({"id":[]}), vec![]),
    ] {
        let q = t
            .query(kw! {columns:"$id",where:filter,order_by:"$id"})
            .unwrap();
        assert_eq!(
            q.query_sqlite(&db, |row| row.get::<_, i64>(0)).unwrap(),
            expected
        );
    }
    let q = t.query(kw! {columns:"$id",where:"$id=:n",n:1}).unwrap();
    assert_eq!(q.params["n"], 1);
    assert!(t
        .query(kw! {columns:"$id",where:"$id=:n",n:1,sqlparams:json!({"n":1})})
        .is_err());
    assert!(t.query(kw! {columns:"$id",where:json!({})}).is_err());
    assert!(t
        .query(kw! {columns:"$id",where:json!({"id OR TRUE":1})})
        .is_err());
    assert!(t
        .sql_query(kw! {columns:"$id"})
        .query(kw! {where:json!({"id":1})})
        .plan()
        .is_err());
}
