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
