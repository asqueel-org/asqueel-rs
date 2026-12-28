use asqueel::{kw, Table};
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag,
};

#[test]
fn relation_paths_preserve_hops_and_explicit_aliases() {
    let model = asqueel::asqueel!(db [packages [package {name:"invc"} [
        table {name:"customer"} [
            column {name:"state"} [relation {related_column:"invc.state.code"}],
            column {name:"_state_name"},
        ],
        table {name:"state"} [
            column {name:"code"},column {name:"name"},
            column {name:"parent"} [relation {related_column:"invc.state.code"}],
        ],
    ]]])
    .unwrap();
    let table = Table::from_source(&model, "invc.customer").unwrap();
    let plan = table
        .plan_query(
            kw! {columns:"$_state_name,@state.name,@state.@parent.name,@state.name AS state_name"},
        )
        .unwrap();
    assert_eq!(
        plan.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        [
            "_state_name",
            "_at_state_name",
            "_at_state_at_parent_name",
            "state_name"
        ]
    );
    assert!(plan.sql.contains(r#""t1"."name" AS "_at_state_name""#));
    assert!(plan.sql.contains(r#""t1"."name" AS state_name"#));
}

#[test]
#[ignore = "requires INVOICE_MODEL and ASQUEEL_TEST_DSN pointing to an empty PostgreSQL database"]
fn invoice_relation_projection() -> Result<(), Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(std::env::var("INVOICE_MODEL")?)?;
    let source = Bag::from_tytx(
        &asqueel::declaration::registry(),
        &Encoded::from(text.as_str()),
        Transport::Json,
        true,
    )?;
    let table = Table::from_source(&source, "invc.customer")?.into_raw_sql();
    let mut client =
        postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    client.batch_execute(
        "BEGIN; CREATE SCHEMA invc;
        CREATE TABLE invc.invc_customer(id text,account_name text,state varchar(5));
        CREATE TABLE invc.invc_state(code varchar(5),name varchar(100));
        INSERT INTO invc.invc_customer VALUES ('0','Bea','NSW');
        INSERT INTO invc.invc_customer SELECT i::text,'Ada ' || i,'VIC' FROM generate_series(1,12) AS i;
        INSERT INTO invc.invc_state VALUES ('VIC','Victoria'),('NSW','New South Wales');",
    )?;
    for (suffix, name, alias) in [
        ("", "_at_state_name", r#""_at_state_name""#),
        (" AS state_name", "state_name", "state_name"),
    ] {
        let opts = || kw! {columns:format!("$id,$account_name,@state.name{suffix}"),where:"$state=:state",sqlparams:kw!{state:"VIC"},limit:10};
        let plan = table.plan_query(opts())?;
        assert_eq!(
            plan.sql,
            format!(
                r#"SELECT "t0"."id" AS "id",
"t0"."account_name" AS "account_name",
"t1"."name" AS {alias}
 FROM "invc"."invc_customer" AS "t0"
       LEFT JOIN "invc"."invc_state" AS "t1" ON (("t0"."state")="t1"."code")
WHERE ("t0"."state"=:state)
LIMIT 10"#
            )
        );
        assert_eq!(
            plan.columns
                .iter()
                .map(|c| (c.name.as_str(), c.dtype.as_deref(), c.source.as_deref()))
                .collect::<Vec<_>>(),
            [
                ("id", Some("A"), Some("invc.customer.id")),
                (
                    "account_name",
                    Some("T"),
                    Some("invc.customer.account_name")
                ),
                (name, Some("T"), Some("invc.state.name"))
            ]
        );
        let rows = table.query(opts())?.fetch(&mut client)?;
        assert_eq!(rows.len(), 10);
        assert_eq!(
            rows[0]
                .columns()
                .iter()
                .map(|c| c.name())
                .collect::<Vec<_>>(),
            ["id", "account_name", name]
        );
        let mut ids = std::collections::HashSet::new();
        for row in rows {
            let id = row.try_get::<_, String>("id")?;
            assert_eq!(
                row.try_get::<_, String>("account_name")?,
                format!("Ada {id}")
            );
            assert_eq!(row.try_get::<_, String>(name)?, "Victoria");
            assert!(ids.insert(id));
        }
    }
    client.batch_execute("ROLLBACK")?;
    Ok(())
}
