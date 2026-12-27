//! Exercise the actual declaration entry point, including wrong owners and
//! unknown attributes. These checks cover structure, not SQL expansion.
use asqueel::declaration::append;
use genro_bag::Bag;
use serde_json::{json, Value};

fn sample(tag: &str) -> Vec<(&'static str, Value)> {
    match tag {
        "db" | "package" | "table" | "column" | "extension" | "pyColumn" | "colgroup" => {
            vec![("name", json!("item"))]
        }
        "connection" => vec![("name", json!("main")), ("database", json!(":memory:"))],
        "aliasColumn" => vec![("name", json!("ref")), ("relation_path", json!("$id"))],
        "formulaColumn" => vec![("name", json!("twice")), ("sql_formula", json!("$id*2"))],
        "subQueryColumn" => vec![
            ("name", json!("n")),
            (
                "query",
                json!({"table":"app.sale","where":"$owner=#THIS.id"}),
            ),
            ("aggr", json!("count()")),
        ],
        "virtualRelation" => vec![
            ("name", json!("recent")),
            ("relation", json!("@orders")),
            ("limit", json!(2)),
        ],
        "bagItemColumn" => vec![
            ("name", json!("a")),
            ("bagcolumn", json!("details")),
            ("itempath", json!("a")),
        ],
        "compositeColumn" => vec![("name", json!("pair")), ("columns", json!("id,code"))],
        "constraint" => vec![
            ("name", json!("unique_id")),
            ("columns", json!("id")),
            ("constraint_type", json!("UNIQUE")),
        ],
        "index" => vec![("columns", json!("id"))],
        "relation" => vec![("related_column", json!("app.owner.id"))],
        "type" => vec![("name", json!("amount")), ("dtype", json!("N"))],
        "reset" => vec![("name", json!("counter"))],
        "requires" => vec![("packages", json!("core"))],
        "embeddingProfile" => vec![
            ("name", json!("demo")),
            ("model", json!("sample")),
            ("dimensions", json!(3)),
        ],
        "relidx" => vec![("relation", json!("@orders"))],
        "sysrecords" => vec![("records", json!({"base":{"id":1}}))],
        "release" => vec![("handlers", json!({"1":"first"}))],
        "retention" => vec![("field", json!("created")), ("days", json!(7))],
        "enabled_when" => vec![("preference", json!("active"))],
        "numbering" | "fullText" | "embedding" => vec![("field", json!("code"))],
        _ => vec![],
    }
}

#[test]
fn declaration_pairs() {
    let grammar: Value =
        serde_json::from_str(include_str!("../grammar/configuration-grammar.json")).unwrap();
    let mut failures = Vec::new();
    for (tag, spec) in grammar["elements"].as_object().unwrap() {
        if matches!(
            tag.as_str(),
            "dataController" | "dataSetter" | "dataFormula"
        ) {
            continue;
        }
        let create = |owner: &str, fields: &[(&str, Value)]| {
            append(&mut Bag::new(), owner, "entry", tag, fields, |_, _| Ok(()))
        };
        let fields = sample(tag);
        assert!(create("not_an_owner", &fields).is_err(), "{tag}");
        for parent in spec["parent_tags"]
            .as_str()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
        {
            let mut fields = fields.clone();
            if tag == "df" && parent == "column" {
                fields.push(("source", json!("item")));
            }
            if let Err(e) = create(parent, &fields) {
                failures.push(format!("{parent}.{tag}: {e}"));
            }
            fields.push(("unknown_option", json!(true)));
            assert!(create(parent, &fields).is_err(), "{parent}.{tag}");
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn invalid_options_and_virtuals() {
    use asqueel::asqueel;
    assert!(asqueel!(db[options[counter {}]]).is_err());
    assert!(
        asqueel!(db[package { name: "app" }[table { name: "t" }[options[driver {}]]]]).is_err()
    );
    for (key, value) in [
        ("limit", json!(0)),
        ("limit", json!(-1)),
        ("order_by", json!(" ")),
        (
            "query",
            json!({"columns":"$id","where":"1=1","table":"app.item","bad":true}),
        ),
    ] {
        assert!(append(
            &mut Bag::new(),
            "table",
            "t",
            "virtualRelation",
            &[("name", json!("r")), (key, value)],
            |_, _| Ok(())
        )
        .is_err());
    }
}

fn catalog_queries() -> Result<Vec<asqueel::CompiledQuery>, Box<dyn std::error::Error>> {
    use asqueel::{asqueel, Table};
    let source = asqueel!(db {implementation:"postgres"} [
        options[cachedFetch {}],
        packages[package {name:"app"} [
            table {name:"parent",pkey:"id"} [
                column {name:"id",dtype:"serial"},
                options[attachments {types:"invoice,other", download:true}]
            ],
            table {name:"parent_xtd",pkey:"id"} [column {name:"id",dtype:"L"}],
            table {name:"child",pkey:"id"} [
                column {name:"id",dtype:"I"},
                column {name:"parent_id",dtype:"L"} [relation {related_column:"parent.id"}],
                column {name:"code",dtype:"T"},
                options[relidx {relation:"@parent_id",field:"sequence"},numbering {field:"code",format:"$K-$NNN"}]
            ]
        ]]
    ])?;
    asqueel::declaration::validate_references(&source)?;
    let mut plans = vec![];
    for (name,fields) in [
        ("app.parent","$id,@atc_attachments.count()"),
        ("app.parent_atc","$id,$maintable_id,$description,$info,$atc_type,$atc_download,@file_id.filepath,$_row_count"),
        ("app.parent_xtd","$app_child_relidx"),
        ("app.child","$sequence"),
        ("_asql_.counter","$codekey,@blocks.count()"),
        ("_asql_.attachment_file","$size,$ref_count,$mimetype"),
        ("_asql_._asql_cached_fetch","$rowcount,$sort_order_by,$created")
    ]{
        plans.push(Table::from_source(&source,name)?.into_raw_sql().query(asqueel::kw!{columns:fields})?);
    }
    Ok(plans)
}

#[test]
fn catalog_options() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(catalog_queries()?.len(), 7);
    Ok(())
}

#[test]
fn invalid_catalog_options() {
    use asqueel::{asqueel, Table};
    for src in [
        asqueel!(
            db {
                implementation: "sqlite"
            }[packages[package { name: "app" }[table { name: "t" }[options[attachments {}]]]]]
        ),
        asqueel!(
            db {
                implementation: "postgres"
            }[packages[package { name: "app" }[table { name: "t" }[options[attachments {}]]]]]
        ),
        asqueel!(
            db[packages[package { name: "app" }[table { name: "t" }[options[relidx {
                relation: "missing"
            }]]]]]
        ),
        asqueel!(
            db[packages[package { name: "app" }[table { name: "t" }[options[release {
                handlers: json!({"1":"first"})
            }]]]]]
        ),
    ] {
        assert!(Table::from_source(&src.unwrap(), "app.t").is_err());
    }
}

#[test]
fn numbering_options() {
    use asqueel::{asqueel, Table};
    for (format, ok) in [
        ("$K-$YYYY-$MM-$NNN", true),
        ("$DD-$N", false),
        ("$ZZ-$N", false),
        ("$YYYY", false),
        ("$YY-$YY-$NN", false),
    ] {
        let src=asqueel!(db {implementation:"postgres"} [packages[package {name:"app"} [table {name:"invoice",pkey:"code"} [
            column {name:"code",dtype:"T"},column {name:"issued",dtype:"D"},
            options[numbering {field:"code",format:format,date_field:"issued"}]
        ]]]]).unwrap();
        let plan = Table::from_source(&src, "_asql_.counter").and_then(|t| {
            t.into_raw_sql()
                .select("$codekey,@blocks.count()", None, None)
        });
        assert_eq!(plan.is_ok(), ok, "{format} {plan:?}");
    }
}

fn example_value(spec: &Value) -> Value {
    match spec["kind"].as_str() {
        Some("union") => example_value(&spec["items"][0]),
        Some("literal") => spec["values"][0].clone(),
        _ => match spec["name"].as_str() {
            Some("positiveInt" | "nonNegativeInt" | "nonNegativeNumber" | "float" | "int") => {
                json!(1)
            }
            Some("dict") => json!({"key":"item"}),
            Some("list" | "tuple") => json!(["code"]),
            Some("bool") => json!(true),
            _ => json!("code"),
        },
    }
}

#[test]
fn declared_arguments() {
    let grammar: Value =
        serde_json::from_str(include_str!("../grammar/configuration-grammar.json")).unwrap();
    let mut errors = vec![];
    let mut count = 0;
    for (tag, spec) in grammar["elements"].as_object().unwrap() {
        if matches!(
            tag.as_str(),
            "dataController" | "dataSetter" | "dataFormula"
        ) {
            continue;
        }
        let parent = spec["parent_tags"]
            .as_str()
            .unwrap_or("")
            .split(',')
            .next()
            .unwrap();
        for arg in spec["attributes"]["parameters"].as_array().unwrap() {
            if arg["kind"] == "var_keyword" {
                continue;
            }
            let key = arg["name"].as_str().unwrap();
            let mut fields = sample(tag);
            if let Some(pair) = fields.iter().find(|p| p.0 == key).cloned() {
                fields.retain(|p| p.0 != key);
                fields.push(pair);
            } else {
                let value = match (tag.as_str(), key) {
                    ("virtualRelation", "table") => {
                        fields.retain(|p| p.0 != "relation");
                        fields.push(("condition", json!("$id=#THIS.id")));
                        json!("app.item")
                    }
                    ("virtualRelation", "one_one") => {
                        fields.retain(|p| p.0 != "limit");
                        json!(true)
                    }
                    ("virtualRelation", "query") => json!({"columns":"$id"}),
                    ("formulaColumn", "select" | "exists") => {
                        fields.retain(|p| p.0 != "sql_formula");
                        json!({"table":"app.sale","where":"$id=#THIS.id"})
                    }
                    ("connection", "dsn") => {
                        fields.retain(|p| p.0 != "database");
                        json!("dbname=app")
                    }
                    ("df", "source") => json!("ref"),
                    ("column", "encrypted") => json!("R"),
                    ("subQueryColumn", "mode") => {
                        fields.retain(|p| p.0 != "aggr");
                        json!("json")
                    }
                    _ => example_value(&arg["annotation"]),
                };
                fields.push((key, value));
            }
            let owner = if tag == "df" && key == "source" {
                "column"
            } else {
                parent
            };
            let create = |pairs: &[(&str, Value)]| {
                append(&mut Bag::new(), owner, "entry", tag, pairs, |_, _| Ok(()))
            };
            if let Err(e) = create(&fields) {
                errors.push(format!("{tag}.{key}: {e}"));
                continue;
            }
            // The closed signatures contain no negative fractional values.
            // Python object parameters instead accept host values.
            if arg["annotation"]["name"] != "object" && !(tag == "index" && key == "columns") {
                let mut invalid = fields.clone();
                invalid.last_mut().unwrap().1 = json!(-1.5);
                assert!(
                    create(&invalid).is_err(),
                    "unexpected number for {tag}.{key}"
                );
            }
            fields.push(fields.last().unwrap().clone());
            assert!(create(&fields).is_err(), "duplicate {tag}.{key}");
            count += 1;
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
    assert!(count > 280);
}

#[test]
fn reset_options() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{asqueel, kw, Table};
    let source = asqueel!(db {implementation:"sqlite"}[
        options[cachedFetch {},reset {name:"cachedFetch"}],
        packages[package {name:"app"}[
            options[type {name:"money",dtype:"N"},type {name:"label",dtype:"T"},reset {name:"type"}],
            table {name:"item",pkey:"id"}[
                column {name:"id",dtype:"I"},
                options[sysFields {id:false,draft:true},counter {}],
                options[reset {name:"sysFields"}, reset {name:"sysFields"}, sysFields {id:false}],
                options[reset {name:"counter"}]
            ]
        ]]
    ])?;
    for path in ["db.options", "db.packages.app.options"] {
        let options = source.get_node(path).unwrap();
        assert!(options.value.as_bag().is_none_or(|bag| bag.is_empty()));
    }
    let opts = source
        .get_node("db.packages.app.tables.item.options")
        .unwrap();
    let bag = opts.value.as_bag().unwrap();
    assert_eq!(bag.len(), 1);
    assert!(!bag
        .get_node("sysFields")
        .unwrap()
        .attrs
        .contains_key("draft"));
    let meta = &opts.attrs["_meta"];
    assert_eq!(
        meta,
        &genro_bag::Value::from(json!({"option_resets":["counter","sysFields"]}))
    );
    let t = Table::from_source(&source, "app.item")?.into_raw_sql();
    assert!(t.plan_query(kw! {columns:"$id,$__ins_ts"}).is_ok());
    for name in ["$__is_draft", "$_row_count"] {
        assert!(t.plan_query(kw! {columns:name}).is_err(), "{name}");
    }
    assert!(asqueel!(db[options[reset { name: "sysFields" }]]).is_err());
    assert!(asqueel!(db[options[reset { name: "typo" }]]).is_err());
    Ok(())
}

#[test]
fn imperative_reset_is_scoped_and_atomic() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::prelude::*;
    let mut m = ModelBuilder::new();
    let mut db = m.db("sales", kw! {implementation:"sqlite"})?;
    db.option("cachedFetch", kw! {})?;
    db.reset_option("cachedFetch")?;
    assert!(db.option("fullText", kw! {field:"body"}).is_err());
    let mut pkg = db.package("app", kw! {sqlprefix:false})?;
    pkg.column_type("money", "N", kw! {})?;
    pkg.reset_option("type")?;
    pkg.column_type("money", "I", kw! {})?;
    let mut t = pkg.table("doc", kw! {pkey:"id"})?;
    t.column("id", kw! {dtype:"I"})?;
    t.sys_fields(kw! {id:false,draft:true})?;
    assert!(t.reset_option("driver").is_err());
    assert!(t.reset_option("unknown").is_err());
    t.option("counter", kw! {})?;
    t.reset_option("counter")?;
    let source = m.finish()?;
    let t = Table::from_source(&source, "app.doc")?.into_raw_sql();
    assert!(t.plan_query(kw! {columns:"$id,$__is_draft"}).is_ok());
    assert!(t.plan_query(kw! {columns:"$_row_count"}).is_err());
    Ok(())
}

#[test]
#[ignore = "uses a disposable ASQUEEL_TEST_DSN with no _asql_ schema"]
fn postgres_catalog() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    let mut tx = db.transaction()?;
    tx.batch_execute(
        "CREATE SCHEMA _asql_;
        CREATE TABLE public.app_parent(id bigint);
        CREATE TABLE public.app_parent_atc(id text,maintable_id bigint,description text,
            info text,atc_type text,atc_download boolean,file_id text,_row_count integer,__del_ts timestamptz);
        CREATE TABLE public.app_parent_xtd(app_child_relidx bigint);
        CREATE TABLE public.app_child(sequence bigint);
        CREATE TABLE _asql_.attachment_file(id text,filepath text,size bigint,ref_count bigint,mimetype text);
        CREATE TABLE _asql_.counter(codekey text);
        CREATE TABLE _asql_.counter_block(counter_codekey text);
        CREATE TABLE _asql_._asql_cached_fetch(rowcount bigint,sort_order_by text,created timestamptz);
        INSERT INTO public.app_parent VALUES (7),(9);
        INSERT INTO public.app_parent_atc VALUES
            ('b',7,NULL,NULL,'other',false,NULL,2,NULL),
            ('a',7,'first',NULL,'invoice',true,'f',1,NULL);
        INSERT INTO _asql_.attachment_file VALUES ('f','example.pdf',7000,1,'application/pdf');
        INSERT INTO public.app_parent_xtd VALUES (42);
        INSERT INTO public.app_child VALUES (41);
        INSERT INTO _asql_.counter VALUES ('sales');
        INSERT INTO _asql_.counter_block VALUES ('sales'),('other'),('sales');
        INSERT INTO _asql_._asql_cached_fetch VALUES (12,NULL,CURRENT_TIMESTAMP);"
    )?;
    let result = catalog_queries()?
        .into_iter()
        .map(|plan| plan.fetch(&mut tx))
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        result.iter().map(Vec::len).collect::<Vec<_>>(),
        [2, 2, 1, 1, 1, 1, 1]
    );
    let mut counts = result[0]
        .iter()
        .map(|r| (r.get::<_, i64>(0), r.get::<_, i64>(1)))
        .collect::<Vec<_>>();
    counts.sort_unstable();
    assert_eq!(counts, [(7, 2), (9, 0)]);
    let links = &result[1];
    assert_eq!(links[0].get::<_, &str>("id"), "a");
    assert!(links[0].get::<_, bool>("atc_download"));
    assert_eq!(links[0].get::<_, &str>(6), "example.pdf");
    assert_eq!(links[1].get::<_, Option<&str>>(6), None);
    assert_eq!(result[2][0].get::<_, i64>(0), 42);
    assert_eq!(result[3][0].get::<_, i64>(0), 41);
    assert_eq!(result[4][0].get::<_, i64>(1), 2);
    assert_eq!(result[5][0].get::<_, i64>("size"), 7000);
    assert_eq!(result[6][0].get::<_, i64>("rowcount"), 12);
    assert_eq!(
        result[6][0].columns()[2].type_(),
        &postgres::types::Type::TIMESTAMPTZ
    );
    tx.rollback()?;
    Ok(())
}

#[test]
fn connection_options() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::asqueel;
    let db = asqueel!(db {implementation:"postgres"} [
        connection {name:"main",database:"app"} [options[driver {connect_timeout:1}]],
        connection {name:"reports",dsn:"dbname=reports"}[options[driver {sslmode:"require"}]],
        connection {name:"reports"}[options[reset {name:"driver"}, driver {application_name:"report"}]]
    ])?;
    let driver = db.get_node("db.connection_reports.options.driver").unwrap();
    assert!(driver.attrs.contains_key("application_name"));
    assert!(!driver.attrs.contains_key("sslmode"));
    assert!(db
        .get_node("db.connection_reports")
        .unwrap()
        .attrs
        .contains_key("dsn"));
    assert!(db
        .get_node("db.connection.options.driver")
        .unwrap()
        .attrs
        .contains_key("connect_timeout"));
    asqueel!(
        db[connection {
            database: ":memory:"
        }[options[driver {
            timeout: 1.5,
            cached_statements: 32,
            foreignKeys: true
        }]]]
    )?;
    assert!(asqueel!(
        db[connection {
            dsn: "dbname=app",
            host: "host"
        }]
    )
    .is_err());
    assert!(
        asqueel!(db[connection {dsn:"dbname=app"},connection {name:"main",user:"test"}]).is_err()
    );
    assert!(asqueel!(
        db[connection {
            name: "a.b",
            dsn: "dbname=app"
        }]
    )
    .is_err());
    assert!(
        asqueel!(db[connection { database: "app" }[options[driver { connect_timeout: 5 }]]])
            .is_err()
    );
    assert!(asqueel!(
        db {
            implementation: "postgres"
        }[connection { name: "app" }[options[driver { foreignKeys: false }]]]
    )
    .is_err());
    assert!(asqueel!(
        db[connection {
            name: "app",
            implementation: "postgres"
        }[options[driver { timeout: 0 }]]]
    )
    .is_err());
    Ok(())
}

#[test]
fn behavior_options() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{asqueel, kw, Table};
    let create = |tag: &str, fields: &[(&str, Value)]| {
        append(&mut Bag::new(), "options", "entry", tag, fields, |_, _| {
            Ok(())
        })
    };
    for (tag, field) in [
        ("counter", "scope"),
        ("broadcast", "columns"),
        ("hierarchical", "linked_to"),
        ("hierarchical", "caption_field"),
        ("hierarchical", "columns"),
        ("df", "source"),
    ] {
        create(tag, &[(field, Value::Null)])?;
        assert!(
            create(tag, &[(field, json!(" "))]).is_err(),
            "{tag}.{field}"
        );
    }
    for (tag, attrs) in [
        ("retention", vec![("field", json!("id"))]),
        (
            "retention",
            vec![("field", json!("id")), ("days", json!(-1))],
        ),
        ("enabled_when", vec![("preference", json!("   "))]),
        ("broadcast", vec![("columns", json!(["id", " id "]))]),
        ("archive", vec![("enabled", json!(1))]),
        ("sysrecords", vec![("records", json!({"code":false}))]),
        (
            "release",
            vec![("handlers", json!({"not_version":"handler"}))],
        ),
    ] {
        assert!(create(tag, &attrs).is_err(), "{tag}");
    }
    let source = asqueel!(db {implementation:"sqlite"}[
        packages[package {name:"app",sqlschema:"main",sqlprefix:false}[
            table {name:"events",pkey:"id"}[
                column {name:"id",dtype:"I"}, column {name:"state",dtype:"T"},
                options[
                    retention {field:"id",days:0}, broadcast {columns:"state"},
                    archive {}, enabled_when {preference:"app.flag"},
                    release {enabled:false},sysrecords {enabled:false}
                ]
            ]
        ]]
    ])?;
    let t = Table::from_source(&source, "app.events")?.into_raw_sql();
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE events(id integer,state text); INSERT INTO events VALUES(3,NULL),(4,'x');",
    )?;
    let rows = t
        .query(kw! {columns:"*",order_by:"$id"})?
        .query_sqlite(&db, |r| {
            assert_eq!(
                r.as_ref().column_names().collect::<Vec<_>>(),
                ["id", "state"]
            );
            Ok((r.get::<_, i32>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
    assert_eq!(rows, [(3, None), (4, Some("x".into()))]);
    let deferred = asqueel!(
        db[packages[package { name: "app" }[table { name: "t" }[options[sysrecords {
            records: json!({"code":{"id":1}})
        }]]]]]
    )?;
    assert!(matches!(
        Table::from_source(&deferred, "app.t"),
        Err(asqueel::Error::UnsupportedFeature(_))
    ));
    Ok(())
}

#[test]
fn package_requirements() {
    let check = |value| {
        asqueel::asqueel!(
            db[packages[package { name: "app" }[options[requires { packages: value }]]]]
        )
    };
    for value in [json!("core"), json!(["sys", "adm"])] {
        check(value).unwrap();
    }
    for value in [
        json!(""),
        json!("bad.name"),
        json!("a/b"),
        json!(["ok", "@name"]),
        json!(["a", 3]),
        json!("a\\b"),
        json!("$field"),
    ] {
        assert!(check(value).is_err());
    }
    assert!(asqueel::asqueel!(db[options[requires { packages: "core" }]]).is_err());
}

#[test]
fn system_field_payloads() {
    let check = |field, value| {
        append(
            &mut Bag::new(),
            "options",
            "entry",
            "sysFields",
            &[(field, value)],
            |_, _| Ok(()),
        )
    };
    for key in [
        "id", "ins", "upd", "user_ins", "user_upd", "ldel", "draft", "syscode",
    ] {
        check(key, json!(true)).unwrap();
        check(key, json!(false)).unwrap();
        for bad in [
            json!(null),
            json!(1),
            json!({"size":"36"}),
            json!({"sqlname":"replacement"}),
            json!({"indexed":"yes"}),
            json!({"name_long":17}),
        ] {
            assert!(check(key, bad.clone()).is_err(), "{key} {bad}");
        }
        if key != "syscode" {
            check(key,json!({"name_long":"Title","name_short":"T","comment":"text","group":"system","indexed":false})).unwrap();
        }
        assert_eq!(check(key, json!({"type":"uuid"})).is_ok(), key == "id");
    }
    assert!(check("id", json!({"type":"custom"})).is_err());
    assert!(check("syscode", json!({})).is_err());
}

#[test]
fn existing_cache_catalog_keeps_user_fields() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{asqueel, kw, Table};
    let source = asqueel!(db {implementation:"sqlite"}[
        options[cachedFetch {}],
        packages[package {name:"_asql_",sqlschema:"_asql_",sqlprefix:false}[
            table {name:"_asql_cached_fetch",pkey:"id"}[
                column {name:"extra",dtype:"T"},
                column {name:"id",dtype:"A"}
            ]
        ]]
    ])?;
    let path = "db.packages._asql_.tables._asql_cached_fetch.columns.rowcount";
    assert!(source.get_node(path).is_none());
    asqueel::declaration::validate_references(&source)?;
    let table = Table::from_source(&source, "_asql_._asql_cached_fetch")?.into_raw_sql();
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "ATTACH DATABASE ':memory:' AS _asql_;
        CREATE TABLE _asql_._asql_cached_fetch(id text,extra text,rowcount integer);
        INSERT INTO _asql_._asql_cached_fetch VALUES ('b',NULL,0),('a','kept',2);",
    )?;
    let rows = table
        .query(kw! {columns:"$id,$extra,$rowcount",order_by:"$id"})?
        .query_sqlite(&db, |row| {
            assert_eq!(
                row.as_ref().column_names().collect::<Vec<_>>(),
                ["id", "extra", "rowcount"]
            );
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
    assert_eq!(
        rows,
        [("a".into(), Some("kept".into()), 2), ("b".into(), None, 0)]
    );
    assert!(source.get_node(path).is_none());
    Ok(())
}
