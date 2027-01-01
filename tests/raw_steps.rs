//! Exercise the same postorder request format used by the language bridge.
use asqueel::{raw::RawCompiler, Error};
use genro_bag::genro_tytx::{Encoded, Transport};
use rusqlite::Connection;
use serde_json::{json, Value};

#[path = "support/composed.rs"]
mod composed;

fn compiler() -> RawCompiler {
    let source = composed::model("sqlite", None).unwrap();
    let Encoded::Str(text) = source
        .to_tytx(&asqueel::declaration::registry(), Transport::Json)
        .unwrap()
    else {
        unreachable!()
    };
    RawCompiler::new(&text).unwrap()
}

fn base() -> Value {
    json!({"kind":"table","table":"app.invoice","options":{
        "columns":"$id","where":"$total > :cut","sqlparams":{"cut":2}
    }})
}

fn cte(parent: usize, name: &str) -> Value {
    json!({"kind":"cte","parent":parent,"name":name})
}

#[test]
fn rejects_disconnected_cte_chains_before_rendering() {
    let mut compiler = compiler();
    for steps in [
        json!([base(), cte(0, "unused"), base()]),
        json!([base(), cte(0, "first"), cte(1, "second"), base()]),
        json!([base(),cte(0,"first"),cte(1,"ignored"),{"kind":"derived","parent":1,"options":{}}]),
        json!([base(), cte(0, "unused"), base(), cte(2, "returned")]),
        json!([base(), base()]),
    ] {
        for operation in ["select", "count"] {
            let request = json!({"operation":operation,"steps":steps});
            for result in [
                compiler.compile(request.clone()).map(drop),
                compiler.query(request).map(drop),
            ] {
                assert!(
                    matches!(result,Err(Error::Composition(ref msg)) if msg=="Unused composition operand"),
                    "{steps} {result:?}"
                );
            }
        }
    }
}

#[test]
fn rejects_non_postorder_and_reused_ordinary_operands() {
    let mut compiler = compiler();
    for steps in [
        json!([cte(0, "self_ref")]),
        json!([cte(1, "forward_ref"), base()]),
        json!([base(),{"kind":"set","op":"UNION ALL","left":0,"right":0}]),
        json!([base(),cte(0,"named"),{"kind":"derived","parent":0,"options":{}}]),
    ] {
        assert!(
            matches!(compiler.compile(json!({"steps":steps})),Err(Error::Composition(msg)) if msg=="Invalid composition operand")
        );
    }
}

#[test]
fn shared_cte_survives_nested_references_and_repeated_execution() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE invoice(id int,total int); INSERT INTO invoice VALUES(3,8),(2,NULL),(1,4),(4,2)").unwrap();
    let mut compiler = compiler();
    for (steps, expected) in [
        (json!([base(), cte(0, "filtered")]), vec![1, 3]),
        (
            json!([base(),cte(0,"filtered"),cte(1,"nested"),
            {"kind":"set","op":"UNION ALL","left":1,"right":2},
            {"kind":"derived","parent":3,"options":{"columns":"$id","order_by":"$id DESC"}}]),
            vec![3, 3, 1, 1],
        ),
    ] {
        let req = json!({"steps":steps});
        let plan = compiler.compile(req.clone()).unwrap();
        assert_eq!(plan["compiler"], "asqueel-rust-raw/1");
        assert_eq!(
            plan["sql"]
                .as_str()
                .unwrap()
                .matches("\"filtered\" AS (")
                .count(),
            1
        );
        let mut rows = compiler
            .query(req)
            .unwrap()
            .query_sqlite(&db, |row| row.get::<_, i64>(0))
            .unwrap();
        if steps.as_array().unwrap().len() == 2 {
            rows.sort();
        }
        assert_eq!(rows, expected);
        let count = compiler
            .query(json!({"steps":steps,"operation":"count"}))
            .unwrap()
            .query_sqlite(&db, |row| row.get::<_, i64>(0))
            .unwrap();
        assert_eq!(count, [expected.len() as i64]);
    }
}

#[test]
fn raw_keyword_bindings_are_local_to_each_select() {
    let mut compiler = compiler();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE invoice(id int,total int); INSERT INTO invoice VALUES(3,8),(2,NULL),(1,4),(4,2)").unwrap();
    let direct = json!({"table":"app.invoice","columns":"$id","where":"$total > :cut","cut":2,"order_by":"$id"});
    let mapped = json!({"table":"app.invoice","columns":"$id","where":"$total > :cut","sqlparams":{"cut":2},"order_by":"$id"});
    for op in ["select", "count"] {
        let mut a = direct.clone();
        let mut b = mapped.clone();
        a["operation"] = op.into();
        b["operation"] = op.into();
        assert_eq!(compiler.compile(a).unwrap(), compiler.compile(b).unwrap());
    }
    let req = json!({"steps":[
        {"kind":"table","table":"app.invoice","options":{"columns":["$id","$total"],"where":"$total>:cut","cut":2}},
        {"kind":"derived","parent":0,"options":{"columns":["$id","$total+:addend AS adjusted"],"where":"$total<:cut","cut":6,"sqlparams":{"addend":10}}}
    ]});
    let named = compiler.compile(req.clone()).unwrap();
    assert_eq!(
        named["params"],
        json!({"read1_cut":2,"read2_cut":6,"read2_addend":10})
    );
    let rows = compiler
        .query(req)
        .unwrap()
        .query_sqlite(&db, |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })
        .unwrap();
    assert_eq!(rows, [(1, 14)]);
}

#[test]
fn column_sequences_follow_the_projection_grammar() {
    let mut compiler = compiler();
    let columns = [
        "$id",
        "COALESCE($total, :fallback) AS amount",
        "'a,b' AS label",
    ];
    let mut req = json!({"table":"app.invoice","columns":columns,"sqlparams":{"fallback":0}});
    let plan = compiler.compile(req.clone()).unwrap();
    req["columns"] = columns.join(",").into();
    assert_eq!(plan, compiler.compile(req.clone()).unwrap());
    for invalid in [
        json!([]),
        json!(["$id", false]),
        json!(["$id", null]),
        json!(["$id", ""]),
    ] {
        req["columns"] = invalid;
        assert!(compiler.compile(req.clone()).is_err());
    }
}

#[test]
fn raw_keywords_do_not_hide_invalid_options_or_duplicates() {
    let mut compiler = compiler();
    for req in [
        json!({"table":"app.invoice","where":"$id=:x","sqlparams":{"x":1},"x":2}),
        json!({"table":"app.invoice","where":"$id=:jc_bad","jc_bad":1}),
        json!({"table":"app.invoice","where":"$id=:mode","mode":1}),
        json!({"table":"app.invoice","where":"$id=:ignoreDuplicate","ignoreDuplicate":1}),
        json!({"table":"app.invoice","limit":"1"}),
        json!({"table":"app.invoice","bad-key":1}),
        json!({"steps":[base(),{"kind":"derived","parent":0,"options":{"order_by":false}}]}),
    ] {
        assert!(compiler.compile(req.clone()).is_err(), "{req}");
    }
}

#[test]
fn unpaged_operands_validate_an_order_without_adding_joins() {
    let mut raw = compiler();
    let db = Connection::open_in_memory().unwrap();
    // A leaked JOIN would need the absent customer table.
    db.execute_batch("CREATE TABLE invoice(id int,total int,who int); INSERT INTO invoice VALUES(3,8,1),(2,NULL,2),(1,4,3)").unwrap();
    let ordered = |order: Value| json!({"kind":"table","table":"app.invoice","options":{"columns":"$id","order_by":order}});
    let outer = json!({"kind":"derived","parent":0,"options":{"columns":"$id","order_by":"$id"}});
    for op in ["select", "count"] {
        for order in [
            json!("$missing"),
            json!("@who.missing"),
            json!("@who.aggr(count())"),
            json!("$id DESC,"),
            json!(false),
        ] {
            if op == "count" {
                let single = json!({"operation":"count","table":"app.invoice","columns":"$id","order_by":order});
                assert!(raw.compile(single.clone()).is_err(), "{single}");
            }
            let item = ordered(order);
            for steps in [
                json!([item, outer]),
                json!([item, cte(0, "hits")]),
                json!([base(),item,{"kind":"set","op":"UNION ALL","left":0,"right":1}]),
            ] {
                let req = json!({"operation":op,"steps":steps});
                assert!(raw.compile(req.clone()).is_err(), "{req}");
            }
        }
        let mut item = ordered(json!("CASE WHEN @who.name=:priority THEN 0 ELSE 1 END,$id"));
        item["options"]["priority"] = json!("first");
        let req = json!({"operation":op,"steps":[item,outer]});
        let plan = raw.compile(req).unwrap();
        assert!(!plan["sql"].as_str().unwrap().contains("JOIN"));
        assert_eq!(plan["params"], json!({}));
        assert_eq!(plan["input_parameters"], json!([]));
        let bad = json!({"kind":"derived","parent":0,"options":{"columns":"$id AS label","order_by":"$missing"}});
        assert!(raw
            .compile(json!({"operation":op,"steps":[base(),bad,cte(1,"hits")]}))
            .is_err());
    }
    let item = ordered(json!("@who.name"));
    let rows = raw
        .query(json!({"steps":[item,outer]}))
        .unwrap()
        .query_sqlite(&db, |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(rows, [1, 2, 3]);
    let alias = json!({"kind":"derived","parent":0,"options":{"columns":"$id AS label","order_by":"$label DESC"}});
    let named = raw
        .compile(json!({"steps":[base(),alias,cte(1,"hits")]}))
        .unwrap();
    assert!(!named["sql"].as_str().unwrap().contains("ORDER BY"));
}

#[test]
fn shared_operand_order_is_checked_once() {
    let mut raw = compiler();
    let item = json!({"kind":"table","table":"app.invoice","options":{
        "columns":"$id","order_by":"CASE WHEN @who.name=:priority THEN 0 ELSE 1 END,$id","priority":"first"
    }});
    let named = raw
        .compile(json!({"steps":[item,cte(0,"hits"),
            {"kind":"set","op":"UNION ALL","left":1,"right":1}
        ]}))
        .unwrap();
    let sql = named["sql"].as_str().unwrap();
    assert!(!sql.contains("ORDER BY") && !sql.contains("JOIN"));
    assert_eq!(named["input_parameters"], json!([]));
    assert_eq!(named["params"], json!({}));
}

#[test]
fn unused_keywords_are_diagnosed_in_their_own_scope() {
    let mut raw = compiler();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE invoice(id int,total int,who int); INSERT INTO invoice VALUES(3,8,1),(2,NULL,2),(1,4,3)").unwrap();
    let req = json!({"table":"app.invoice","columns":"$id","where":"$id>:minimum","order_by":"$id",
        "minimum":1,"limt":1,"colour":"private","sqlparams":{"extra":2}});
    let named = raw.compile(req.clone()).unwrap();
    assert_eq!(
        named["warnings"],
        json!([{"name":"colour","input_parameters":["minimum"]},{"name":"limt","input_parameters":["minimum"]}])
    );
    assert_eq!(
        named["params"],
        json!({"minimum":1,"limt":1,"colour":"private","extra":2})
    );
    let q = raw.query(req).unwrap();
    assert_eq!(
        serde_json::to_value(&q.warnings).unwrap(),
        named["warnings"]
    );
    assert_eq!(
        q.warnings[0].to_string(),
        "query keyword 'colour' is not used by the query; its parameters are: minimum"
    );
    assert_eq!(q.value_parameters, ["minimum"]);
    assert_eq!(q.query_sqlite(&db, |r| r.get::<_, i64>(0)).unwrap(), [2, 3]);
    let rebound = q.rebind(&[("minimum".into(), json!(2))].into()).unwrap();
    assert_eq!(rebound.warnings, q.warnings);
    assert_eq!(
        rebound.query_sqlite(&db, |r| r.get::<_, i64>(0)).unwrap(),
        [3]
    );
    let req = json!({"steps":[base(),{"kind":"derived","parent":0,"options":{"cut":4}}]});
    let named = raw.compile(req).unwrap();
    assert_eq!(
        named["warnings"],
        json!([{"name":"cut","input_parameters":[]}])
    );
    assert_eq!(named["params"], json!({"read1_cut":2}));
}

#[test]
fn shared_cte_emits_one_warning_and_distinguishes_unused_order() {
    let mut raw = compiler();
    let mut leaf = base();
    leaf["options"]["order_by"] = json!("$id+:preferred");
    leaf["options"]["preferred"] = json!(9);
    leaf["options"]["ignored"] = json!(false);
    let req =
        json!({"steps":[leaf,cte(0,"once"),{"kind":"set","op":"UNION ALL","left":1,"right":1}]});
    for op in ["select", "count"] {
        let mut req = req.clone();
        req["operation"] = op.into();
        let p = raw.compile(req).unwrap();
        assert_eq!(
            p["warnings"],
            json!([{"name":"ignored","input_parameters":["cut"]},{"name":"preferred","input_parameters":["cut"]}])
        );
    }
}

#[test]
fn application_rowidx_is_a_binding_and_never_activates_cache_numbering() {
    use asqueel::{kw, Table};
    let model = composed::model("sqlite", None).unwrap();
    let table = Table::from_source(&model, "app.invoice")
        .unwrap()
        .into_raw_sql();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE invoice(id int,total int,who int); INSERT INTO invoice VALUES(3,8,1),(2,NULL,2),(1,4,3)").unwrap();
    let direct = kw! {columns:"$id",where:"$id=:rowidx",rowidx:2};
    for result in [
        table.plan_query(direct.clone()),
        table.plan_count(direct.clone()),
    ] {
        assert!(
            matches!(result,Err(Error::UnsupportedFeature(ref msg)) if msg=="query option 'rowidx' is not available in this release")
        );
    }
    let mapped = kw! {columns:"$id",where:"$id=:rowidx",sqlparams:kw!{rowidx:2}};
    for result in [table.plan_query(mapped.clone()), table.plan_count(mapped)] {
        let plan = result.unwrap();
        assert_eq!(plan.params["rowidx"], 2);
        assert!(plan.warnings.is_empty());
    }
    let q = table.sql_query(direct.clone());
    assert_eq!(q.plan().unwrap().params["rowidx"], 2);
    let select = table.query(direct).unwrap();
    assert_eq!(select.value_parameters, ["rowidx"]);
    assert!(!select.sql.contains("_rowidx"));
    assert_eq!(
        select.query_sqlite(&db, |r| r.get::<_, i64>(0)).unwrap(),
        [2]
    );
    for value in [3, 0] {
        let params = [("rowidx".into(), json!(value))].into();
        let rows = select
            .rebind(&params)
            .unwrap()
            .query_sqlite(&db, |r| r.get::<_, i64>(0))
            .unwrap();
        let count = q
            .count()
            .unwrap()
            .rebind(&params)
            .unwrap()
            .query_sqlite(&db, |r| r.get::<_, i64>(0))
            .unwrap();
        assert_eq!(rows, if value == 3 { vec![3] } else { vec![] });
        assert_eq!(count, [rows.len() as i64]);
    }
    let mut raw = compiler();
    for op in ["select", "count"] {
        let named=raw.compile(json!({"table":"app.invoice","operation":op,"columns":"$id","where":"$id=:rowidx","rowidx":2})).unwrap();
        assert_eq!(named["params"], json!({"rowidx":2}));
        assert!(named.get("warnings").is_none());
        let unused = raw
            .compile(json!({"table":"app.invoice","operation":op,"columns":"$id","rowidx":true}))
            .unwrap();
        assert_eq!(
            unused["warnings"],
            json!([{"name":"rowidx","input_parameters":[]}])
        );
        assert!(!unused["sql"].as_str().unwrap().contains("_rowidx"));
    }
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to disposable PostgreSQL"]
fn cache_numbering_is_separate_from_a_rowidx_parameter() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{cached_fetch, kw, Table};
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    cached_fetch::install(&mut db)?;
    db.batch_execute(
        "CREATE TEMP TABLE invoice(id int PRIMARY KEY); INSERT INTO invoice VALUES(3),(2),(1)",
    )?;
    let source = composed::model("postgres", Some("pg_temp"))?;
    let t = Table::from_source(&source, "app.invoice")?.into_raw_sql();
    let owner = format!("raw_numbering_{}", std::process::id());
    let key = format!("{owner}:rows");
    let plain = t
        .query(kw! {columns:"$id",where:"$id>:rowidx",rowidx:1,order_by:"$id DESC"})?
        .fetch(&mut db)?;
    assert_eq!(
        plain
            .iter()
            .map(|r| r.get::<_, i32>("id"))
            .collect::<Vec<_>>(),
        [3, 2]
    );
    assert!(plain.iter().all(|r| r.len() == 1));
    let n=t.fetch(&mut db,kw!{destinationName:&*key,columns:"$id",where:"$id>:rowidx",sqlparams:kw!{rowidx:1},order_by:"$id DESC"})?;
    assert_eq!(n, 2);
    let rows = t.cached(&key)?.fetch(&mut db, kw! {start:0,count:3})?;
    assert_eq!(
        rows.iter()
            .map(|r| (r.get::<_, i32>("id"), r.get::<_, i64>("_rowidx")))
            .collect::<Vec<_>>(),
        [(3, 0), (2, 1)]
    );
    assert_eq!(cached_fetch::cleanup(&mut db, &owner)?, 1);
    Ok(())
}

#[test]
fn reuse_scalar_plans_across_new_reads() {
    let mut c = compiler();
    let mut r = json!({"table":"app.invoice","columns":"$id","where":"$total > :cut","sqlparams":{"cut":2}});
    for value in [2, 17, 0, -1] {
        r["sqlparams"]["cut"] = json!(value);
        let mut got = c.compile(r.clone()).unwrap();
        assert_eq!(got, compiler().compile(r.clone()).unwrap());
        got["sql"] = json!("poison");
        let native = c.query(r.clone()).unwrap();
        let fresh = compiler().query(r.clone()).unwrap();
        assert_eq!(native.sql, fresh.sql);
        assert_eq!(native.params, fresh.params);
    }
    assert_eq!(c.plan_hits(), 6);
    r["sqlparams"]["cut"] = json!(4294967296_i64);
    c.compile(r.clone()).unwrap();
    r["order_by"] = json!("$id DESC");
    c.compile(r.clone()).unwrap();
    assert_eq!(c.plan_hits(), 6);
    r["environment"] = json!({"tenant":1});
    for _ in 0..2 {
        c.compile(r.clone()).unwrap();
    }
    assert_eq!(c.plan_hits(), 6);
}
#[test]
fn cache_is_bounded_and_isolated() {
    let mut c = compiler();
    let make = |i| json!({"table":"app.invoice","columns":"$id","limit":i});
    for i in 1..131 {
        c.compile(make(i)).unwrap();
    }
    c.compile(make(1)).unwrap();
    assert_eq!(c.plan_hits(), 0);
    c.compile(make(130)).unwrap();
    assert_eq!(c.plan_hits(), 1);
    let mut other = compiler();
    other.compile(make(130)).unwrap();
    assert_eq!(other.plan_hits(), 0);
    for _ in 0..2 {
        assert!(c
            .compile(json!({"table":"app.invoice","columns":"$missing"}))
            .is_err());
    }
    assert_eq!(c.plan_hits(), 1);
}

#[test]
fn direct_table_reuses_structure_and_rebinds_without_crossing_contexts() {
    use asqueel::{kw, Table};
    let t = Table::new("main", "items", &[("id", "id")]).unwrap();
    let select = |value: i32| {
        t.query(kw! {columns:"$id",where:"$id=:v", v:value})
            .unwrap()
    };
    assert_eq!(select(1).params["v"], 1);
    assert_eq!(select(2).params["v"], 2);
    assert_eq!(t.plan_hits(), 1);
    let q = t.sql_query(kw! {columns:"$id",where:"$id=:v",sqlparams:kw!{v:5}});
    assert_eq!(q.compiled().unwrap().params["v"], 5);
    assert_eq!(q.compiled().unwrap().params["v"], 5);
    assert_eq!(t.plan_hits(), 2);
    let count = q.count().unwrap();
    assert_ne!(count.sql, select(3).sql);
    assert_eq!(q.count().unwrap().sql, count.sql);
    assert_eq!(t.plan_hits(), 4);
    // kw! checks duplicates at compile time. Exercise dynamic assembly too.
    let mut invalid = kw! {columns:"$id",where:"$id=:v",v:1};
    invalid.push(("v", 2.into()));
    assert!(t.query(invalid).is_err());
    let clone = t.clone();
    assert_eq!(clone.plan_hits(), 0);
    t.update_env(kw! {tenant:1});
    assert_eq!(select(7).params["v"], 7);
    assert_eq!(select(8).params["v"], 8);
    assert_eq!(t.plan_hits(), 4);
}

#[test]
fn concurrent_reads_keep_bindings_private() {
    use asqueel::{kw, Table};
    let t = Table::new("main", "items", &[("id", "id")]).unwrap();
    std::thread::scope(|s| {
        for worker in 0..4 {
            let t = &t;
            s.spawn(move || {
                for j in 0..16 {
                    let id: i32 = worker * 100 + j;
                    let p = t
                        .query(kw! {columns:"$id",where:"$id=:v",sqlparams:kw!{v:id}})
                        .unwrap();
                    assert_eq!(p.params["v"], id);
                }
            });
        }
    });
    assert!(t.plan_hits() >= 60);
}

#[test]
fn reuse_never_skips_type_validation_or_collection_expansion() {
    let mut c = compiler();
    let mut req =
        json!({"table":"app.invoice","columns":"$id","where":"$id=:x","sqlparams":{"x":1}});
    for value in [
        json!(false),
        json!(1),
        json!(1.5),
        json!("abc"),
        json!(null),
        json!(null),
        json!(2147483648_i64),
    ] {
        req["sqlparams"]["x"] = value;
        assert_eq!(
            c.compile(req.clone()).unwrap(),
            compiler().compile(req.clone()).unwrap()
        );
    }
    req["where"] = json!("$id IN :x");
    for values in [json!([1]), json!([2, 3]), json!([4, 5])] {
        req["sqlparams"]["x"] = values;
        assert_eq!(
            c.query(req.clone()).unwrap(),
            compiler().query(req.clone()).unwrap()
        );
    }
    assert_eq!(c.plan_hits(), 0);
}

#[test]
fn symbolic_parameters_never_hit_a_literal_plan() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE invoice(id int,total int,who int);
        CREATE TABLE customer(id int);
        INSERT INTO customer VALUES (1),(2);
        INSERT INTO invoice VALUES (1,1,1),(2,0,1);",
    )
    .unwrap();
    for op in ["select", "count"] {
        for reference in ["$total", "@who.id"] {
            let escaped = format!(r"\{reference}");
            for (a, b) in [(escaped.as_str(), reference), (reference, escaped.as_str())] {
                let mut warm = compiler();
                for value in [a, b, "plain", reference, "$missing", "again"] {
                    let r = json!({"operation":op,"table":"app.invoice","columns":"$id",
                        "where":"$id = :v","sqlparams":{"v":value}});
                    let wire = warm.compile(r.clone()).unwrap();
                    assert_eq!(wire, compiler().compile(r.clone()).unwrap());
                    let plan = warm.query(r.clone()).unwrap();
                    let fresh = compiler().query(r).unwrap();
                    assert_eq!(plan.sql, fresh.sql);
                    assert_eq!(plan.params, fresh.params);
                    let mut stmt = db.prepare(&plan.sql).unwrap();
                    if value == reference {
                        assert_eq!(stmt.parameter_count(), 0);
                        let rows = stmt
                            .query_map([], |r| r.get::<_, i64>(0))
                            .unwrap()
                            .collect::<Result<Vec<_>, _>>()
                            .unwrap();
                        assert_eq!(rows, vec![1]);
                    } else {
                        assert_eq!(stmt.parameter_index(":v").unwrap(), Some(1));
                    }
                }
                assert!(warm.plan_hits() >= 2);
            }
        }
    }
}

#[test]
fn direct_table_keeps_symbolic_values_out_of_literal_plans() {
    use asqueel::{kw, Table};
    let t = Table::new("main", "items", &[("code", "code"), ("name", "name")]).unwrap();
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE items(code text,name text);
        INSERT INTO items VALUES ('TEA','TEA'),('$name','Coffee');",
    )
    .unwrap();
    for value in ["tea", "coffee", "$name", r"\$name", "$name"] {
        let q = t
            .query(kw! {columns:"$code",where:"$code=:v", v:value})
            .unwrap();
        let mut stmt = db.prepare(&q.sql).unwrap();
        if value == "$name" {
            let code: String = stmt.query_row([], |r| r.get(0)).unwrap();
            assert_eq!(code, "TEA");
        } else {
            assert_eq!(stmt.parameter_index(":v").unwrap(), Some(1));
            if value.starts_with('\\') {
                let code: String = stmt
                    .query_row([q.params["v"].as_str().unwrap()], |r| r.get(0))
                    .unwrap();
                assert_eq!(code, "$name");
            }
        }
    }
    assert!(t.plan_hits() > 0);
}
