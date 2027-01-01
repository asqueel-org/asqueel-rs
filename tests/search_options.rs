//! Constructor and model option probes independent of the Python compiler.
use asqueel::raw::RawCompiler;
use asqueel::{asqueel, kw, Error, Table};
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag,
};
use serde_json::{json, Value};

fn source(dimensions: u64, indexed: Value) -> Result<Bag, Error> {
    let source=asqueel!(db {implementation:"postgres"} [
        options[embeddingProfile {name:"text",model:"demo",dimensions:dimensions}],
        packages[package {name:"app",sqlschema:"pg_temp",sqlprefix:false}[
            table {name:"doc",pkey:"id"}[
                column {name:"id",dtype:"I"},
                column {name:"body",dtype:"T"},
                options[embedding {field:"body",indexed:indexed},fullText {field:"body",language:"simple"}]
            ]
        ]]
    ]).map_err(Error::InvalidModel)?;
    Ok(source)
}

fn documents(dimensions: u64, indexed: Value) -> Result<Table, Error> {
    Ok(Table::from_source(&source(dimensions, indexed)?, "app.doc")?.into_raw_sql())
}

fn compiler() -> Result<RawCompiler, Error> {
    let Encoded::Str(text) = source(3, json!(false))?
        .to_tytx(&asqueel::declaration::registry(), Transport::Json)
        .unwrap()
    else {
        unreachable!()
    };
    RawCompiler::new(&text)
}

fn search(method: &str, options: Value) -> Value {
    json!({"kind":"search","method":method,"table":"app.doc","options":options})
}

#[test]
fn raw_search_arguments() -> Result<(), Error> {
    let mut raw = compiler()?;
    for (method, opts) in [
        ("other", json!({})),
        ("tsQuery", json!({"where":"TRUE"})),
        ("tsQuery", json!({"for_update":true})),
        ("tsQuery", json!({"jc_unknown":1})),
        (
            "tsQuery",
            json!({"condition":"$id=:low","sqlparams":{"low":1},"low":2}),
        ),
        (
            "tsQuery",
            json!({"excludeDraft":true,"exclude_draft":false}),
        ),
        ("vectorQuery", json!({"vector":[1,0,0]})),
        ("vectorQuery", json!({"field":"body"})),
        (
            "vectorQuery",
            json!({"field":"body","vector":[1,0,0],"order_by":"$id"}),
        ),
        ("hybridQuery", json!({"field":"body","vector":[1,0,0]})),
        ("hybridQuery", json!({"querystring":"word"})),
        (
            "hybridQuery",
            json!({"querystring":"word","field":"body","vector":[1,0,0],"aliasPrefix":1}),
        ),
    ] {
        let request = json!({"steps":[search(method,opts)]});
        assert!(raw.compile(request.clone()).is_err(), "{request}");
        assert!(raw.query(request.clone()).is_err(), "{request}");
    }
    let no_text = raw.compile(json!({"steps":[search("tsQuery",json!({}))]}))?;
    assert_eq!(no_text["params"].get("fts_term"), Some(&Value::Null));
    Ok(())
}

#[test]
fn vector_index_options() {
    for indexed in [
        json!(true),
        json!({}),
        json!({"method":"hnsw","with_m":2,"with_ef_construction":4}),
        json!({"with_m":100,"with_ef_construction":1000}),
        json!({"method":"ivfflat","with_lists":1}),
        json!({"method":"ivfflat","with_lists":32768}),
    ] {
        documents(2000, indexed).unwrap();
    }
    documents(16000, json!(false)).unwrap();
    assert!(documents(16001, json!(false)).is_err());
    assert!(documents(2001, json!(true)).is_err());
    for indexed in [
        json!({"method":"btree"}),
        json!({"method":null}),
        json!({"method":"hnsw","with_m":true}),
        json!({"method":"ivfflat","with_lists":0}),
        json!({"method":"ivfflat","with_lists":32769}),
        json!({"method":"hnsw","with_lists":3}),
        json!({"method":"hnsw","with_m":40}),
        json!({"method":"ivfflat","with_m":10}),
        json!({"with_ef_construction":1001}),
        json!({"with_ef_construction":4,"with_m":3}),
        json!({"with_m":"8"}),
        json!({"opclass":"vector_l2_ops"}),
    ] {
        assert!(documents(3, indexed.clone()).is_err(), "{indexed}");
    }
}

#[test]
fn search_inputs() -> Result<(), Error> {
    let t = documents(3, json!(false))?;
    let text = t
        .ts_query(Value::Null, kw! {rank:false,snippet:false})?
        .plan()?;
    assert_eq!(text.params["fts_term"], Value::Null);
    assert_eq!(text.columns.len(), 1);
    let vec = json!([1, 0, 0]);
    let plan = t
        .vector_query("body", vec.clone(), kw! {columns:"$id"})?
        .plan()?;
    assert_eq!(plan.columns.last().unwrap().dtype.as_deref(), Some("R"));
    assert!(t
        .ts_query("a", kw! {sqlparams:json!({"fts_term":"old"})})
        .is_err());
    assert!(t
        .ts_query("a", vec![("rank", false.into()), ("rank", true.into())])
        .is_err());
    assert!(t
        .ts_query("a", kw! {sqlparams:vec![("x",json!(1)),("x",json!(2))]})
        .is_err());
    assert!(t
        .vector_query("body", vec.clone(), kw! {limit:Value::Null})
        .is_err());
    assert!(t
        .vector_query("body", vec.clone(), kw! {embedding_query:"other"})
        .is_err());
    assert!(t
        .hybrid_query("a", "body", Some(vec.clone()), kw! {offset:Value::Null})
        .is_err());
    assert!(t
        .hybrid_query("a", "body", Some(vec), kw! {mode:Value::Null})
        .is_err());
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN with pgvector and temporary tables"]
fn postgres_search() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    db.batch_execute(
        "CREATE TEMP TABLE doc(id integer PRIMARY KEY, body text,
        body_tsv tsvector GENERATED ALWAYS AS (to_tsvector('simple'::regconfig,body)) STORED,
        body_hash text GENERATED ALWAYS AS (md5(body)) STORED,
        body_emb vector(3),body_emb_hash text);
        INSERT INTO doc(id,body,body_emb) VALUES
        (1,'backup','[1,0,0]'),(2,'backup','[0,1,0]'),(3,'news','[1,0,0]'),
        (4,'backup',NULL),(5,'','[1,0,0]'),(6,NULL,NULL);",
    )?;
    // Signature exported by the Python profile for text / demo / empty version / 3.
    let stamp = "4e04f0559868cc021beff84481b08200e8a3c5106db77c5b1bc52e0dd046c7a6";
    db.execute(
        "UPDATE doc SET body_emb_hash=$1 || body_hash WHERE id<>1",
        &[&stamp],
    )?;
    let t = documents(3, json!(false))?;
    let vector = json!([1, 0, 0]);
    let mut raw = compiler()?;
    let request = json!({"steps":[
        search("hybridQuery",json!({"field":"body","querystring":"backup","vector":vector,
            "columns":"$id","condition":"$id>:cut","cut":0})),
        {"kind":"cte","name":"hits","parent":0},
        {"kind":"set","op":"UNION ALL","left":1,"right":1},
        {"kind":"derived","parent":2,"options":{"columns":"$id","order_by":"$id"}}
    ]});
    let named = raw.compile(request.clone())?;
    assert_eq!(
        named["scopes"]["targets"]["cut"].as_array().unwrap().len(),
        2
    );
    let read = raw.query(request.clone())?;
    let mut count_request = request;
    count_request["operation"] = json!("count");
    let count = raw.query(count_request)?;
    for (cut, expected) in [
        (0, vec![1, 1, 2, 2, 3, 3, 4, 4]),
        (2, vec![3, 3, 4, 4]),
        (4, vec![]),
    ] {
        let args = [("cut".into(), json!(cut))].into();
        let rows = read.rebind(&args)?.fetch(&mut db)?;
        assert_eq!(
            rows.iter()
                .map(|r| r.get::<_, i32>("id"))
                .collect::<Vec<_>>(),
            expected
        );
        let counts = count.rebind(&args)?.fetch(&mut db)?;
        assert_eq!(counts[0].get::<_, i64>(0), expected.len() as i64);
    }
    let query = t.vector_query("body", vector.clone(), kw! {columns:"$id"})?;
    let rows = query.compiled()?.fetch(&mut db)?;
    assert_eq!(
        rows.iter()
            .map(|r| (r.get::<_, i32>("id"), r.get::<_, f64>("distance")))
            .collect::<Vec<_>>(),
        [(3, 0.), (2, 1.)]
    );
    assert_eq!(rows[0].columns()[1].type_(), &postgres::types::Type::FLOAT8);
    // The operator returns a distance. An outer comparison returns a
    // predicate, including SQL UNKNOWN for an absent vector.
    let values=t.sql_query(kw!{
        columns:"$id,($body_emb <=> CAST(:target AS vector)) AS distance,($body_emb <=> CAST(:target AS vector)) < 0.5 AS nearby",
        where:"$id>=2 AND $id<=4", order_by:"$id",target:"[1,0,0]"
    });
    let plan = values.plan()?;
    assert_eq!(plan.columns[1].dtype.as_deref(), Some("R"));
    assert_eq!(plan.columns[2].dtype.as_deref(), Some("B"));
    let rows = values.compiled()?.fetch(&mut db)?;
    assert_eq!(rows[0].columns()[2].type_(), &postgres::types::Type::BOOL);
    assert_eq!(
        rows.iter()
            .map(|r| (r.get::<_, Option<f64>>(1), r.get::<_, Option<bool>>(2)))
            .collect::<Vec<_>>(),
        [
            (Some(1.), Some(false)),
            (Some(0.), Some(true)),
            (None, None)
        ]
    );
    let no_text = t.ts_query(Value::Null, kw! {columns:"$id"})?;
    assert!(no_text.compiled()?.fetch(&mut db)?.is_empty());
    let rerank = t.hybrid_query(
        "backup",
        "body",
        Some(vector.clone()),
        kw! {mode:"rerank",columns:"$id"},
    )?;
    let rows = rerank.compiled()?.fetch(&mut db)?;
    assert_eq!(
        rows.iter()
            .map(|r| (r.get::<_, i32>("id"), r.get::<_, Option<f64>>("distance")))
            .collect::<Vec<_>>(),
        [(2, Some(1.)), (1, None), (4, None)]
    );
    let fused = t.hybrid_query(
        "backup",
        "body",
        Some(vector),
        kw! {columns:"$id",candidates:4,limit:4},
    )?;
    let rows = fused.compiled()?.fetch(&mut db)?;
    assert_eq!(
        rows.iter()
            .map(|r| r.get::<_, i32>("pkey"))
            .collect::<Vec<_>>(),
        [2, 1, 3, 4]
    );
    assert_eq!(rows[0].get::<_, i64>("vector_position"), 2);
    assert_eq!(rows[1].get::<_, Option<f64>>("distance"), None);
    assert_eq!(rows[2].get::<_, Option<i64>>("text_position"), None);
    Ok(())
}

#[test]
fn full_text_options() -> Result<(), Box<dyn std::error::Error>> {
    let source = asqueel!(db {implementation:"postgres"} [
        options[fullTextCatalog {table:"app.document",language:"italian"}],
        packages[package {name:"app",sqlschema:"pg_temp",sqlprefix:false}[
            table {name:"doc",pkey:"id"}[
                column {name:"id",dtype:"I"}, column {name:"body",dtype:"T"},column {name:"notes",dtype:"T"},
                options[fullText {field:"body",language:""},fullText {field:"notes",mode:"document",maintable_pkey:""}]
            ]
        ]]
    ])?;
    let t = Table::from_source(&source, "app.doc")?.into_raw_sql();
    let local = t.ts_query("word", kw! {})?.plan()?;
    assert_eq!(local.params["fts_language"], "italian");
    assert_eq!(local.columns.len(), 3);
    for args in [
        kw! {rank:"false"},
        kw! {snippet:json!(0)},
        kw! {field:"missing"},
    ] {
        assert!(t.ts_query("word", args).is_err());
    }
    let catalog = Table::from_source(&source, "app.document")?.into_raw_sql();
    let all = catalog.plan_query(kw! {columns:"*"})?;
    assert_eq!(
        all.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        [
            "id",
            "source_fkey",
            "source_column",
            "document_language",
            "document_text",
            "name",
            "document_type",
            "document",
            "document_hash",
            "preprocess",
            "extraction_error",
            "extraction_ts",
            "document_tsv",
            "app_doc_id"
        ]
    );
    assert!(catalog.ts_query("term", kw! {field:"notes"}).is_err());
    assert_eq!(
        catalog
            .ts_query("term", kw! {columns:"$name,$app_doc_id,@app_doc_id.body"})?
            .plan()?
            .params["fts_language"],
        "italian"
    );
    for (backend, mode, language, dtype) in [
        ("sqlite", "local", "simple", "T"),
        ("postgres", "document", "simple", "T"),
        ("postgres", "local", "bad name", "T"),
        ("postgres", "local", "simple", "I"),
    ] {
        let src = asqueel!(db {implementation:backend} [
            packages[package {name:"app"}[
                table {name:"doc",pkey:"id"}[
                    column {name:"id",dtype:"I"},column {name:"body",dtype:dtype},
                    options[fullText {field:"body",mode:mode,language:language}]
                ]
            ]]
        ])?;
        assert!(
            Table::from_source(&src, "app.doc").is_err(),
            "{backend} {mode} {language} {dtype}"
        );
    }
    Ok(())
}

#[test]
fn unused_search_bindings_report_the_inputs_of_each_candidate() -> Result<(), Error> {
    let mut raw = compiler()?;
    let lexical = json!({"name":"unknown","input_parameters":["fts_language","fts_term"]});
    let semantic = json!({"name":"unknown","input_parameters":["embedding_query"]});
    for (method, opts, expected) in [
        ("tsQuery", json!({"unknown":1}), json!([lexical])),
        (
            "vectorQuery",
            json!({"field":"body","vector":[1,0,0],"unknown":1}),
            json!([semantic]),
        ),
        (
            "hybridQuery",
            json!({"querystring":"word","field":"body","vector":[1,0,0],"unknown":1}),
            json!([lexical, semantic]),
        ),
    ] {
        let request = json!({"steps":[search(method,opts)]});
        let named = raw.compile(request.clone())?;
        assert_eq!(named["warnings"], expected, "{method}");
        assert_eq!(
            serde_json::to_value(raw.query(request)?.warnings).unwrap(),
            expected
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires PostgreSQL with pgvector"]
fn embedding_jobs_reject_stale_and_duplicate_results() -> Result<(), Box<dyn std::error::Error>> {
    use asqueel::{CompiledQuery, FetchConnection, PostgresSession};
    let mut db = PostgresSession::connect(&std::env::var("ASQUEEL_TEST_DSN")?)?;
    let table = documents(3, json!(false))?;
    let sql = |s: &str| CompiledQuery::new(s.to_owned(), Default::default());
    db.fetch_query(&sql("CREATE TEMP TABLE doc(id integer PRIMARY KEY,body text,body_hash text GENERATED ALWAYS AS (md5(body)) STORED,body_emb vector(3),body_emb_hash text)"))?;
    db.fetch_query(&sql("INSERT INTO doc VALUES (1,'first'),(2,'second')"))?;
    let job = table.embedding_jobs(&mut db, "body", 1, None)?.remove(0);
    assert_eq!(job["pkey"], 1);
    assert_eq!(
        table.embedding_jobs(&mut db, "body", 1, Some(json!(1)))?[0]["pkey"],
        2
    );
    db.fetch_query(&sql("UPDATE doc SET body='new' WHERE id=1"))?;
    let vector = json!([1, 0, 0]);
    assert!(!table.store_embedding(&mut db, &job, &vector)?);
    let next = table.embedding_jobs(&mut db, "body", 1, None)?.remove(0);
    assert!(table.store_embedding(&mut db, &next, &vector)?);
    assert!(!table.store_embedding(&mut db, &next, &vector)?);
    assert_eq!(
        table.embedding_jobs(&mut db, "body", 1, None)?[0]["pkey"],
        2
    );
    db.rollback()?;
    Ok(())
}
