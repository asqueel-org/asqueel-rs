use asqueel::{Error, Table};
use serde_json::json;

#[test]
fn projection_and_order_resolve_the_same_physical_column() {
    let table = Table::new("main", "Order", &[("name", "a\"b"), ("count", "count")]).unwrap();
    let plan = table
        .select("$name", None, Some("$count DESC, $name"))
        .unwrap();
    assert_eq!(plan.sql,"SELECT \"t0\".\"a\"\"b\" AS \"name\"\n FROM \"main\".\"Order\" AS \"t0\"\nORDER BY \"t0\".\"count\" DESC, \"t0\".\"a\"\"b\"");
    assert!(plan.params.is_empty());
}
#[test]
fn values_are_bound_and_unsupported_expressions_are_reported() {
    let t = Table::new("main", "product", &[("name", "name")]).unwrap();
    let data = json!("O'Brien");
    let q = t
        .select("$name", Some(("$name = :name", data.clone())), None)
        .unwrap();
    assert_eq!(q.params["name"], data);
    assert!(!q.sql.contains("O'Brien"));
    assert!(matches!(
        t.select("$unknown", None, None),
        Err(Error::UnknownColumn(_))
    ));
    assert!(t.select("$name", None, Some("$name SIDEWAYS")).is_err());
    assert!(t
        .select("$name", Some(("$name = :x + 1", json!(2))), None)
        .is_err());
}

#[test]
fn sqlite_select_uses_qualified_table_and_column_mappings_from_the_source() {
    let source = asqueel::asqueel!(db [packages [
        package { name: "sales" } [table { name: "customer", pkey: "id" } [
            column { name: "id", dtype: "I", sqlname: "customer key" },
            column { name: "name", sqlname: "display name" },
        ]],
    ]])
    .unwrap();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE sales_customer ("customer key" INTEGER PRIMARY KEY, "display name" TEXT);
                        INSERT INTO sales_customer VALUES (1, 'Lea'), (2, 'Bea');"#,
    )
    .unwrap();
    assert!(matches!(
        Table::from_source(&source, "other.customer"),
        Err(Error::UnknownTable(_))
    ));
    let table = Table::from_source(&source, "sales.customer").unwrap();
    let plan = table
        .select("$name", Some(("$id = :key", json!(2))), Some("$name"))
        .unwrap();
    let names = plan
        .query_sqlite(&db, |row| row.get::<_, String>("name"))
        .unwrap();
    assert_eq!(names, ["Bea"]);
}

#[test]
fn fetch_preserves_column_positions_and_reads_current_rows_on_each_call() {
    use rusqlite::{types::Value, Connection};

    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE customer (id INTEGER PRIMARY KEY, name TEXT, created_by TEXT);
                      INSERT INTO customer VALUES (1, NULL, 'ada'), (2, 'Lea', 'ada');",
    )
    .unwrap();
    let table = Table::new(
        "main",
        "customer",
        &[("id", "id"), ("name", "name"), ("created_by", "created_by")],
    )
    .unwrap();
    let query = table
        .select(
            "$name, $id",
            Some(("$created_by = :creator", json!("ada"))),
            Some("$id DESC"),
        )
        .unwrap();
    let mut first = query.fetch(&db).unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(
        first[0].keys().map(String::as_str).collect::<Vec<_>>(),
        ["name", "id"]
    );
    assert_eq!(first[0][0], Value::Text("Lea".into()));
    assert_eq!(first[0]["id"], Value::Integer(2));
    assert_eq!(first[1]["name"], Value::Null);
    first[0]["name"] = Value::Text("local edit".into());
    db.execute("DELETE FROM customer WHERE id = 1", []).unwrap();
    let second = query.fetch(&db).unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0][0], Value::Text("Lea".into()));
    assert_eq!(first.len(), 2);
    db.execute("DELETE FROM customer", []).unwrap();
    assert!(query.fetch(&db).unwrap().is_empty());
}

#[test]
fn fetch_rejects_duplicate_labels_even_for_an_empty_result() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute("CREATE TABLE customer (id INTEGER)", [])
        .unwrap();
    let query = asqueel::CompiledQuery::new(
        "SELECT id AS dup, id AS dup FROM customer".into(),
        Default::default(),
    );
    assert!(
        matches!(query.fetch(&db), Err(asqueel::FetchError::DuplicateColumn(name)) if name == "dup")
    );
}

#[test]
fn join_aliases_follow_the_foreign_key_and_are_local_to_each_select() {
    let source = asqueel::asqueel!(db [packages [package { name: "sales" } [
        table { name: "invoice" } [
            column { name: "id" },
            column { name: "buyer" } [relation { related_column: "sales.customer.id" }],
            column { name: "payer" } [relation { related_column: "sales.customer.id" }],
        ],
        table { name: "customer" } [column { name: "id" }, column { name: "name" }],
    ]]])
    .unwrap();
    let invoices = Table::from_source(&source, "sales.invoice").unwrap();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE sales_invoice (id INTEGER, buyer INTEGER, payer INTEGER);
                      CREATE TABLE sales_customer (id INTEGER, name TEXT);
                      INSERT INTO sales_customer VALUES (1, 'Ada'), (2, 'Bea');
                      INSERT INTO sales_invoice VALUES (1, 1, 2), (2, 2, 1);",
    )
    .unwrap();

    let both = invoices
        .select(
            "@payer.name",
            Some(("@buyer.name = :name", json!("Ada"))),
            Some("@payer.name"),
        )
        .unwrap();
    assert_eq!(both.sql.matches("LEFT JOIN").count(), 2);
    let rows = both.fetch(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["_at_payer_name"],
        rusqlite::types::Value::Text("Bea".into())
    );

    let ordered = invoices.select("$id", None, Some("@payer.name")).unwrap();
    assert_eq!(ordered.sql.matches("LEFT JOIN").count(), 1);
    assert_eq!(
        ordered.query_sqlite(&db, |r| r.get::<_, i64>(0)).unwrap(),
        [2, 1]
    );
    assert!(matches!(
        invoices.select("@payer.absent", None, None),
        Err(Error::UnknownColumn(_))
    ));
    assert!(invoices.select("@id.name", None, None).is_err());
}

#[test]
fn declared_formula_resolves_its_own_physical_operand() {
    let source = asqueel::asqueel!(db [packages [package { name: "sales" } [
        table { name: "invoice" } [
            virtual_columns [
                formulaColumn { name: "triple", sql_formula: "$net*3" },
                formulaColumn { name: "broken", sql_formula: "$missing * 2" },
                formulaColumn { name: "other", sql_formula: "$net * 2 + 1" },
            ],
            column { name: "net", sqlname: "line total" },
        ],
    ]]])
    .unwrap();
    let invoices = Table::from_source(&source, "sales.invoice").unwrap();
    let query = invoices
        .select("$triple", None, Some("$triple DESC"))
        .unwrap();
    let expr = r#"( "t0"."line total"*3 )"#;
    assert!(query
        .sql
        .starts_with(&format!("SELECT {expr} AS \"triple\"\n")));
    assert!(query.sql.ends_with(&format!("ORDER BY {expr} DESC")));
    assert!(
        matches!(invoices.select("$broken", None, None), Err(Error::UnknownColumn(name)) if name == "sales.invoice.missing")
    );
    assert!(matches!(
        invoices.select("$other", None, None),
        Err(Error::Expression(_))
    ));
}

#[test]
fn formula_chains_resolve_forward_references_and_reject_cycles() {
    let source = asqueel::asqueel!(db [packages [package { name: "sales" } [
        table { name: "invoice" } [
            column { name: "amount", sqlname: "net amount" },
            formulaColumn { name: "scaled", sql_formula: "$triple * 5" },
            formulaColumn { name: "triple", sql_formula: "$amount*3" },
            formulaColumn { name: "first", sql_formula: "$second * 2" },
            formulaColumn { name: "second", sql_formula: "$first * 3" },
            formulaColumn { name: "direct", sql_formula: "$direct * 2" },
        ],
    ]]])
    .unwrap();
    let invoices = Table::from_source(&source, "sales.invoice").unwrap();
    for name in ["first", "direct"] {
        assert!(matches!(
            invoices.select(&format!("${name}"), None, None),
            Err(Error::CyclicFormula(field)) if field == name
        ));
    }
    let query = invoices
        .select("$scaled", None, Some("$scaled DESC"))
        .unwrap();
    let expr = r#"( ( "t0"."net amount"*3 ) * 5 )"#;
    assert!(query
        .sql
        .starts_with(&format!("SELECT {expr} AS \"scaled\"\n")));
    assert!(query.sql.ends_with(&format!("ORDER BY {expr} DESC")));
}

#[test]
fn formula_method_is_lazy_and_scopes_its_attributes_and_bindings_to_each_select() {
    use std::sync::atomic::{AtomicI64, Ordering};

    let source = asqueel::asqueel!(db [packages [package { name: "sales" } [
        table { name: "invoice" } [
            column { name: "amount", sqlname: "net_amount" },
            formulaColumn { name: "adjusted", sql_formula: true, dtype: "I" },
        ],
    ]]])
    .unwrap();
    let mut invoices = Table::from_source(&source, "sales.invoice").unwrap();
    assert!(invoices.select("$amount", None, None).is_ok());
    assert!(
        matches!(invoices.select("$adjusted", None, None), Err(Error::FormulaMethod {method, ..})
        if method == "sql_formula_adjusted")
    );

    let calls = AtomicI64::new(0);
    invoices
        .register_formula_method("sql_formula_adjusted", move |attrs| {
            assert_eq!(attrs["name"], "adjusted");
            assert_eq!(attrs["dtype"], "I");
            assert_eq!(attrs["sql_formula"], true);
            let factor = calls.fetch_add(1, Ordering::SeqCst) + 2;
            assert!(attrs.insert("var_factor".into(), factor.into()).is_none());
            Ok("$amount * :factor".into())
        })
        .unwrap();
    for multiplier in [2, 3] {
        let query = invoices
            .select(
                "$adjusted",
                Some(("$amount = :f1_factor", json!(8))),
                Some("$adjusted DESC"),
            )
            .unwrap();
        assert_eq!(query.params["f1_factor"], 8);
        assert_eq!(query.params["_f1_factor"], multiplier);
        assert_eq!(
            query
                .sql
                .matches(r#"( "t0"."net_amount" * :_f1_factor )"#)
                .count(),
            2
        );
    }

    invoices
        .register_formula_method("sql_formula_adjusted", |_| Ok("  ".into()))
        .unwrap();
    assert!(matches!(
        invoices.select("$adjusted", None, None),
        Err(Error::FormulaMethod { .. })
    ));
}

#[test]
fn repeated_self_relation_advances_the_alias_and_detects_formula_recursion() {
    let source = asqueel::asqueel!(db [packages [package { name: "app" } [
        table { name: "person", pkey: "id" } [
            column { name: "id" }, column { name: "name" },
            column { name: "manager" } [relation { related_column: "app.person.id" }],
            aliasColumn { name: "loop_name", relation_path: "@manager.loop_name" }
        ]
    ]]])
    .unwrap();
    let person = Table::from_source(&source, "app.person").unwrap();
    let path = "@manager.@manager.@manager.name";
    let query = person.select(path, None, Some("@manager.name")).unwrap();
    assert_eq!(query.sql.matches("LEFT JOIN").count(), 3);
    assert!(query.sql.contains(r#"(("t2"."manager")="t3"."id")"#));
    assert!(query.sql.ends_with(r#"ORDER BY "t1"."name""#));
    assert!(matches!(
        person.select("$loop_name", None, None),
        Err(Error::CyclicFormula(_))
    ));
    assert!(matches!(
        person.select("@manager.@missing.name", None, None),
        Err(Error::Relation(_))
    ));
    assert!(matches!(
        person.select("@manager.manager.name", None, None),
        Err(Error::Expression(_))
    ));
}

#[test]
fn many_sum_keeps_the_authored_column_when_its_placeholder_name_is_taken() {
    let source = asqueel::asqueel!(db [packages [package { name: "app" } [
        table { name: "entry", pkey: "id" } [
            column { name: "id" },
            column { name: "_many_0", sqlname: "amount" },
            column { name: "parent_id" } [
                relation { related_column: "app.entry.id", relation_name: "children" }
            ]
        ]
    ]] ])
    .unwrap();
    let table = Table::from_source(&source, "app.entry").unwrap();
    let query = table
        .select("$_many_0, @children.aggr(sum($_many_0))", None, Some("$id"))
        .unwrap();
    assert!(query.sql.contains(r#""t0"."amount" AS "_many_0""#));
    assert!(query.sql.contains(r#"SUM("t0_t0"."amount")"#));
    assert!(query
        .sql
        .contains(r#"WHERE ("t0_t0"."parent_id"="t0"."id")"#));
    assert!(query.params.is_empty());
    let err = table
        .select("@children.sum($_many_0)", None, None)
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "@children.sum(...): many_sum is not available in this release"
    );
}
