use asqueel::{cached_fetch, prelude::*};
use postgres::{Client, NoTls};

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn replacement_is_bound_ordered_and_atomic() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, NoTls)?;
    cached_fetch::install(&mut client)?;
    client.batch_execute("CREATE TEMP TABLE item (item_key int primary key, grp text, score int);
        INSERT INTO item VALUES (4, 'O''Neil', 1), (2, 'O''Neil', 9), (1, 'O''Neil', 9), (3, 'Other', 20)")?;
    let source = asqueel::asqueel!(db { implementation: "postgres" } [packages [
        package { name: "app", sqlschema: "pg_temp", sqlprefix: false } [
            table { name: "item", pkey: "id" } [
                column { name: "id", dtype: "I", sqlname: "item_key" },
                column { name: "grp" }, column { name: "score", dtype: "I" },
            ]
        ]
    ]])?;
    let item = Table::from_source(&source, "app.item")?;
    let key = format!("test_{}:items", std::process::id());
    let snapshot = item.cached(&key)?;
    assert_eq!(
        item.fetch(&mut client, kw! { destinationName: &*key, columns: "$id" })?,
        4
    );
    assert_eq!(
        item.fetch(
            &mut client,
            kw! { destinationName: &*key, columns: "$id",
            where: "$grp = :grp", sqlparams: kw! { grp: "O'Neil" }, order_by: "$score DESC" }
        )?,
        3
    );
    // PostgreSQL raises division_by_zero inside CTAS, after the old snapshot was dropped.
    let error = item
        .fetch(
            &mut client,
            kw! { destinationName: &*key, columns: "$id", where: "$id / ($id - $id) = 0" },
        )
        .unwrap_err();
    assert!(
        matches!(error, cached_fetch::CacheError::Postgres(ref e)
        if e.code() == Some(&postgres::error::SqlState::DIVISION_BY_ZERO)),
        "{error}"
    );
    let rows = snapshot.fetch(&mut client, kw! { start: 0, count: 5 })?;
    assert_eq!(
        rows.iter()
            .map(|r| r.get::<_, i32>("id"))
            .collect::<Vec<_>>(),
        [1, 2, 4]
    );
    assert!(snapshot
        .fetch(&mut client, kw! { start: 3, count: 2 })?
        .is_empty());
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn sort_search_and_cleanup() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, NoTls)?;
    cached_fetch::install(&mut client)?;
    client.batch_execute("CREATE TEMP TABLE item (item_key int primary key, grp text, score int);
        INSERT INTO item VALUES (4, 'O''Neil', 1), (2, 'O''Neil', 9), (1, 'Mc_Coy', 9), (3, 'Other', 20)")?;
    let source = asqueel::asqueel!(db { implementation: "postgres" } [packages [
        package { name: "app", sqlschema: "pg_temp", sqlprefix: false } [
            table { name: "item", pkey: "id" } [
                column { name: "id", dtype: "I", sqlname: "item_key" },
                column { name: "grp" }, column { name: "score", dtype: "I" },
            ]
        ]
    ]])?;
    let item = Table::from_source(&source, "app.item")?;
    let owner = format!("sorted_{}", std::process::id());
    let key = format!("{owner}:items");
    let snapshot = item.cached(&key)?;
    assert_eq!(
        item.fetch(
            &mut client,
            kw! { destinationName: &*key, columns: "$id,$grp", order_by: "$id" }
        )?,
        4
    );
    let ids = |client: &mut Client| -> Result<Vec<i32>, Box<dyn std::error::Error>> {
        Ok(snapshot
            .fetch(client, kw! { start: 0, count: 10 })?
            .iter()
            .map(|r| r.get::<_, i32>("id"))
            .collect())
    };
    assert_eq!(snapshot.sort(&mut client, Some("id DESC"))?, 4);
    assert_eq!(ids(&mut client)?, [4, 3, 2, 1]);
    // The search keeps the sort; every word must match and wildcards are literal.
    assert_eq!(snapshot.search(&mut client, Some("o'neil"))?, 2);
    assert_eq!(ids(&mut client)?, [4, 2]);
    let groups = snapshot.query(
        &mut client,
        kw! {columns:"COUNT(*) AS n",having:"COUNT(*) > 1"},
    )?;
    assert_eq!(groups[0].get::<_, i64>("n"), 2);
    assert_eq!(
        snapshot.count(
            &mut client,
            kw! {columns:"$id, COUNT(*) AS n", group_by:"$id",limit:1}
        )?,
        2
    );
    assert_eq!(snapshot.search(&mut client, Some("mc_"))?, 1);
    assert_eq!(snapshot.search(&mut client, Some("mc%"))?, 0);
    assert_eq!(snapshot.sort(&mut client, None)?, 0);
    assert_eq!(snapshot.search(&mut client, None)?, 4);
    assert_eq!(ids(&mut client)?, [1, 2, 3, 4]);
    assert!(snapshot.sort(&mut client, Some("missing")).is_err());
    assert!(snapshot.sort(&mut client, Some(" ")).is_err());
    assert!(snapshot.search(&mut client, Some(" ")).is_err());
    assert_eq!(cached_fetch::cleanup(&mut client, &owner)?, 1);
    assert_eq!(cached_fetch::cleanup(&mut client, &owner)?, 0);
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn grouped_cache_parity() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, NoTls)?;
    cached_fetch::install(&mut client)?;
    client.batch_execute("CREATE TEMP TABLE customer (id bigint primary key, state text);
        CREATE TEMP TABLE invoice (id bigint primary key, cid bigint, amount bigint, label text);
        INSERT INTO customer VALUES (1,'VIC'),(2,'NSW');
        INSERT INTO invoice VALUES (1,1,10,'yes'),(2,1,20,'yes'),(3,2,15,'yes'),(4,NULL,17,'yes'),(5,1,900,'no')")?;
    let source = asqueel::asqueel!(db { implementation: "postgres" } [packages [
        package { name: "app", sqlschema: "pg_temp", sqlprefix: false } [
            table { name:"customer",pkey:"id" } [
                column {name:"id",dtype:"L"},column {name:"state",dtype:"T"}
            ],
            table {name:"invoice",pkey:"id"} [
                column {name:"id",dtype:"L"},
                column {name:"cid",dtype:"L"} [relation {related_column:"app.customer.id"}],
                column {name:"amount",dtype:"L"},column {name:"label",dtype:"T"}
            ]
        ]
    ]])?;
    let invoice = Table::from_source(&source, "app.invoice")?;
    let owner = format!("rs{}", std::process::id());
    let key = format!("{owner}:invoices");
    invoice.fetch(&mut client,kw!{destinationName:&*key,columns:"$id, $cid AS client, @cid.state AS state, $amount, $label, $amount * 2 AS doubled",order_by:"$id"})?;
    let cache = invoice.cached(&key)?;
    assert_eq!(cache.search(&mut client, Some("yes"))?, 4);
    cache.sort(&mut client, Some("amount DESC"))?;
    client.batch_execute("UPDATE customer SET state='WA' WHERE id=1")?;
    let mut keys = vec![key];
    if let Ok(others) = std::env::var("ASQUEEL_PARITY_KEYS") {
        keys.extend(others.split(',').map(str::to_owned));
    }
    for key in &keys {
        let cache = invoice.cached(key)?;
        let grouped = || {
            kw! {columns:"$state, COUNT(*) AS n, SUM($amount)::bigint AS total",
            where:"$amount >= :minimum",group_by:"$state",having:"SUM($amount) >= :threshold",
            order_by:"total DESC, $state",limit:1,offset:1,sqlparams:kw!{minimum:10,threshold:17}}
        };
        assert_eq!(cache.count(&mut client, grouped())?, 2);
        let rows = cache.query(&mut client, grouped())?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, Option<String>>("state"), None);
        assert_eq!(rows[0].get::<_, i64>("n"), 1);
        assert_eq!(rows[0].get::<_, i64>("total"), 17);
        let rows = cache.query(
            &mut client,
            kw! {columns:"$state, @client.state AS live",where:"$id=1"},
        )?;
        assert_eq!(rows[0].get::<_, String>("state"), "VIC");
        assert_eq!(rows[0].get::<_, String>("live"), "WA");
    }
    if keys.len() == 1 {
        cached_fetch::cleanup(&mut client, &owner)?;
    } else {
        println!("PARITY_KEY={}", keys[0]);
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn computed_cache_freezes_sql_only() -> Result<(), Box<dyn std::error::Error>> {
    let dsn = std::env::var("ASQUEEL_TEST_DSN")?;
    let mut client = Client::connect(&dsn, NoTls)?;
    cached_fetch::install(&mut client)?;
    client.batch_execute("CREATE TEMP TABLE bill(id integer PRIMARY KEY,amount integer);INSERT INTO bill VALUES(1,7)")?;
    let source = asqueel::asqueel!(db {implementation:"postgres"} [package {name:"app",sqlschema:"pg_temp",sqlprefix:false} [
        table {name:"bill",pkey:"id"} [column {name:"id",dtype:"I"},column {name:"amount",dtype:"I"},
        computedColumn {name:"score",depends_on:"$amount",dtype:"I"}]
    ]])?;
    let bill = Table::from_source(&source, "app.bill")?;
    let owner = format!("computed{}", std::process::id());
    let key = format!("{owner}:bill");
    bill.fetch(
        &mut client,
        kw! {destinationName:&*key,columns:"$id,$score AS points",order_by:"$id"},
    )?;
    client.batch_execute("UPDATE bill SET amount=100")?;
    let mut session = asqueel::PostgresSession::connect(&dsn)?;
    session.register_computed("app.bill", "computedColumn_score", |s, row, _| {
        Ok(serde_json::json!(
            row["amount"].as_i64().unwrap() * s.current_env()["factor"].as_i64().unwrap()
        ))
    });
    let cached = bill.cached(&key)?;
    for factor in [2, 3] {
        session
            .current_env_mut()
            .insert("factor".into(), factor.into());
        let rows = cached.fetch_records(&mut client, &mut session, kw! {columns:"$points"})?;
        assert_eq!(
            serde_json::json!(rows),
            serde_json::json!([{"points":factor*7}])
        );
    }
    assert!(cached.sort(&mut client, Some("points")).is_err());
    cached_fetch::cleanup(&mut client, &owner)?;
    Ok(())
}
