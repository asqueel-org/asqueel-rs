//! Exercise the raw compiler against physical rows, including missing owners and ties.
use asqueel::prelude::*;
use serde_json::json;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn model(dialect: &str, schema: &str) -> Test<Table> {
    table(dialect, schema, "app.customer")
}
fn table(dialect: &str, schema: &str, name: &str) -> Test<Table> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("sales", kw! {implementation:dialect})?;
    let mut pkg = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
    let mut customer = pkg.table("customer", kw! {pkey:"id"})?;
    customer.column("id", kw! {dtype:"I"})?;
    customer.sub_query_column(
        "distinct_entries",
        json!({"table":"app.sale","where":"$owner=#THIS.id","distinct":true,"order_by":"$id DESC","offset":2,"limit":1}),
        kw!{aggr:"to_json($owner AS client, $amount AS value)"},
    )?;
    customer.virtual_relation(
        "recent",
        kw! {relation:"@orders",order_by:"$score DESC",limit:2},
    )?;
    customer.virtual_relation(
        "last_sale",
        kw! {relation:"@orders",order_by:"$id DESC",limit:1},
    )?;
    customer.virtual_relation("recent_copy", kw! {relation:"@recent"})?;
    customer.virtual_relation("winner",kw!{query:json!({"table":"app.sale","where":"$owner=:var_id","columns":"$kind,SUM($amount) AS total","group_by":"$kind"}),var_id:"$id",order_by:"$total DESC",limit:1})?;
    customer.virtual_relation(
        "projected_sales",
        kw! {relation:"@orders",query:json!({"columns":"$owner,$id,$label"})},
    )?;
    customer.virtual_relation(
        "expanded",
        kw! {relation:"@orders",query:json!({"columns":"*,$id + 1 AS successor"}),limit:1},
    )?;
    customer.virtual_relation("top_scores",kw!{relation:"@orders",query:json!({"columns":"$id,$score"}),order_by:"$score DESC",limit:2})?;
    customer.virtual_relation("sorted_sales",kw!{relation:"@orders",query:json!({"columns":"$id,$score"}),order_by:"$score DESC,$id DESC"})?;
    customer.virtual_relation("by_kind",kw!{relation:"@orders",query:json!({"columns":"$kind as category,SUM($amount) as value_sum","group_by":"$kind"}),order_by:"$category DESC",limit:1})?;
    customer.virtual_relation(
        "wrong_key",
        kw! {relation:"@orders",query:json!({"columns":"@owner.id AS id,$amount"}),limit:1},
    )?;
    customer.virtual_relation("groups",kw!{relation:"@orders",query:json!({"columns":"$kind,SUM($amount) AS total","group_by":"$kind","having":"SUM($amount)>0"}),order_by:"$total DESC",limit:2})?;
    customer.virtual_relation(
        "recursive",
        kw! {relation:"@orders",condition:"$id=:var_key",var_key:"$loop_key"},
    )?;
    customer.virtual_relation("above_average", kw!{relation:"@orders",condition:"$amount > :var_avg AND :var_avg IS NOT NULL",var_avg:"@orders.avg($amount)"})?;
    customer.virtual_relation("top_above",kw!{relation:"@orders",condition:"$amount > :var_avg",var_avg:"@orders.avg($amount)",order_by:"$id",limit:2})?;
    customer.virtual_relation("above_pick", kw!{relation:"@orders",condition:"$amount > :var_base",var_base:"COALESCE(@orders.@min($id).amount,0) - :cut"})?;
    customer.virtual_relation("literal", kw!{relation:"@orders",condition:"':var_ignore' = ':var_ignore' /* :var_ignore */",var_ignore:"$missing"})?;
    customer.virtual_relation(
        "var_cycle",
        kw! {relation:"@orders",condition:"$id=:var_key",var_key:"@var_cycle.count()"},
    )?;
    customer.formula_column("loop_key", json!("@recursive.count()"), kw! {})?;
    customer.formula_column("qualified", json!("@orders.exists($amount>10)"), kw! {})?;
    let total = json!({"table":"app.sale","where":"$owner=#THIS.id","columns":"SUM($amount)"});
    customer.formula_column(
        "marked",
        json!("'#total #THIS.id ' || CAST(#total + #THIS.id AS TEXT)"),
        kw! {select_total:total.clone()},
    )?;
    customer.formula_column("unused_total", json!("'#total'"), kw! {select_total:total})?;
    let mut sale = pkg.table("sale", kw! {pkey:"id"})?;
    for name in ["id", "score", "amount", "kind"] {
        sale.column(name, kw! {dtype:"I"})?;
    }
    sale.column("day", kw! {dtype:"D"})?;
    sale.column("moment", kw! {dtype:"DH"})?;
    sale.column("label", kw! {dtype:"T"})?;
    sale.column("owner", kw! {dtype:"I"})?
        .relation("app.customer.id", kw! {relation_name:"orders"})?;
    sale.virtual_relation(
        "direct_peers",
        kw! {relation:"@owner.@orders",condition:"$id<>#THIS.id"},
    )?;
    sale.virtual_relation("source_peers",kw!{relation:"@owner.@orders",query:json!({"columns":"$id,$amount","where":"$id<>#THIS.id"})})?;
    sale.virtual_relation("first_peer",kw!{relation:"@owner.@orders",query:json!({"columns":"$id,$amount"}),condition:"$id<>:var_current",var_current:"$id",order_by:"$id",limit:1})?;
    sale.virtual_relation("peers",kw!{relation:"@owner.@orders",query:json!({"columns":"$id,$amount"}),condition:"$id<>:var_current",var_current:"$id"})?;
    Ok(Table::from_source(&m.finish()?, name)?.into_raw_sql())
}
fn clause_query(dialect: &str, schema: &str) -> Test<asqueel::CompiledQuery> {
    let sale = table(dialect, schema, "app.sale")?;
    Ok(sale.query(kw!{
        columns:r#"$owner AS customer,$kind,MAX($amount) AS "Max value",COALESCE(MAX($amount),0) AS filled"#,
        where:"$id<>:skip",skip:10,group_by:"$owner,$kind",
        having:"COUNT(*)>=:minimum OR MAX($amount) IS NULL",minimum:2,
        order_by:"MAX($amount) DESC NULLS FIRST,$kind ASC"
    })?)
}

#[test]
fn join_dependency_tracks_foreign_key() -> Test {
    for dialect in ["sqlite", "postgres", "mysql", "duckdb", "mssql"] {
        let sale = table(dialect, "main", "app.sale")?;
        let plan = sale.plan_query(kw! {columns:"@owner.id AS customer",order_by:"@owner.id"})?;
        for clause in ["select", "order_by"] {
            let refs = &plan
                .dependencies
                .clauses
                .iter()
                .find(|c| c.name == clause)
                .unwrap()
                .references;
            let fields = refs[0]
                .fields
                .iter()
                .map(|f| (f.table.as_str(), f.name.as_str()))
                .collect::<Vec<_>>();
            assert_eq!(fields, [("app.sale", "owner"), ("app.customer", "id")]);
        }
    }
    Ok(())
}

#[test]
fn malformed_clauses() -> Test {
    for dialect in ["sqlite", "postgres", "duckdb", "mysql", "mssql"] {
        let t = table(dialect, "main", "app.sale")?;
        for options in [
            kw! {columns:"$id,$absent AS other"},
            kw! {columns:"MAX($id) AS \"unterminated"},
            kw! {columns:"$id",where:"$absent>:min",min:2},
            kw! {columns:"$kind",group_by:"$kind,$absent"},
            kw! {columns:"$kind",group_by:"$kind",having:"MAX($absent)>0"},
            kw! {columns:"$kind",order_by:"$kind DESC,COALESCE($absent,0) ASC NULLS LAST"},
            kw! {columns:"COALESCE($id,0"},
        ] {
            assert!(t.plan_query(options).is_err(), "{dialect}");
        }
        let missing = t.query(kw! {columns:"$id",where:"$id=:missing"})?;
        assert_eq!(missing.missing_parameters, ["missing"]);
    }
    Ok(())
}
const MARKED: &str = "#total #THIS.id 26";
const NATIVE_TEXT: &str = "it's  a as b ,c\nsecond";
fn native_projection(t: &Table) -> Test<asqueel::CompiledQuery> {
    assert!(t.query(kw! {columns:"$unused_total"}).is_err());
    Ok(t.query(kw!{columns:"$marked, 'it''s  a as b ,c\nsecond' aS title, $id /* ignored , AS ) $missing #total */\nAS\tkey_id, @orders.aggregate(sum($amount) aS net)",where:"$id=1"})?)
}

fn ordered_selector(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(kw!{
        columns:"$id AS key_id, @orders.@(order_by=COALESCE($score,0) DESC, $id ASC, limit=1).id AS first_sale, @orders.@(order_by='$score DESC, $id DESC').id AS last_sale",
        order_by:r#"COALESCE($id,0)DESC, "key_id", $id"#,
        where:"$id=1"
    })?)
}

fn nested_order(t: &Table) -> Test<asqueel::CompiledQuery> {
    let trace = std::env::var_os("ASQUEEL_PAROL_TRACE").is_some();
    if trace {
        eprintln!("nested order begin");
    }
    let q = t.query(kw!{columns:"$id,@orders.@max($id).@owner.@orders.@(order_by='CASE WHEN $id=:preferred THEN 0 ELSE 1 END,$id DESC').id AS chosen",order_by:"$id",preferred:11})?;
    if trace {
        eprintln!("nested order end");
    }
    Ok(q)
}

fn ordered_measures(t: &Table, relation: &str) -> Test<asqueel::CompiledQuery> {
    let columns=format!("$id,@{relation}.aggregate(sum($id,',') AS ids,to_json($id) AS entries,count() AS n, order_by='CASE WHEN $id=:preferred THEN 0 ELSE 1 END,$id DESC')");
    Ok(t.query(kw! {columns:columns,order_by:"$id",sqlparams:json!({"preferred":11})})?)
}

fn check_ordered_measures(rows: &[(i32, String, serde_json::Value, i64)], preferred: i32) {
    let ids = if preferred == 11 {
        [11, 13, 12, 10]
    } else {
        [10, 13, 12, 11]
    };
    let joined = ids.map(|n| n.to_string()).join(",");
    assert_eq!(
        rows,
        &[
            (1, joined, json!(ids.map(|id| json!({"id":id}))), 4),
            (2, "14".into(), json!([{"id":14}]), 1),
            (3, "".into(), json!([]), 0)
        ]
    );
}

const DATA: &str = "CREATE TABLE customer(id integer primary key);
CREATE TABLE sale(id integer primary key,owner integer,kind integer,score integer,amount integer);
INSERT INTO customer VALUES (1),(2),(3);
INSERT INTO sale VALUES (10,1,1,2,12),(11,1,1,5,4),(12,1,2,5,6),(13,1,2,NULL,3),(14,2,1,NULL,NULL);
ALTER TABLE sale ADD COLUMN day date;
ALTER TABLE sale ADD COLUMN label text;
ALTER TABLE sale ADD COLUMN moment timestamp NULL;
UPDATE sale SET moment='2024-12-01 03:04:05' WHERE id IN (10,11,14);
UPDATE sale SET moment='2025-01-02 04:04:06' WHERE id=12;
UPDATE sale SET day='2024-12-01',label='A' WHERE id IN (10,11,14);";
// Both the DISTINCT prefix and the multi-byte string affect the child spans.
fn retained_operand(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(kw!{
        columns:"@orders.sum(DISTINCT CASE WHEN $label='caffè' THEN 0 ELSE COALESCE(@owner.@orders.@min($id).amount,0)+:bonus END) AS adjusted",
        order_by:"$id",sqlparams:json!({"bonus":1})
    })?)
}

fn retained_order(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(kw!{
        columns:"@orders.@(order_by=CASE WHEN $label='caffè' THEN 0 ELSE COALESCE($score,:floor) END DESC, $id DESC).id AS picked",
        order_by:"$id",sqlparams:json!({"floor":0})
    })?)
}

fn retained_measure(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(kw!{
        columns:"@orders.aggregate(sum(CASE WHEN $label='caffè' THEN 0 ELSE COALESCE(@owner.@orders.@min($id).amount,0)+:bonus END) AS adjusted,pivot=($kind,[1,2]))",
        order_by:"$id",sqlparams:json!({"bonus":1})
    })?)
}

const EXPECTED_MEASURE: [(Option<i64>, Option<i64>); 3] =
    [(Some(26), Some(26)), (Some(1), None), (None, None)];
const PROJECTED: &str =
    "@projected_sales.@min($id).label AS caption,@projected_sales.@max($id).@owner.id AS related";
const EXPECTED_PROJECTED: [(Option<&str>, Option<i32>); 3] =
    [(Some("A"), Some(1)), (Some("A"), Some(2)), (None, None)];
const PIVOT: &str = concat!(
    "@orders.aggregate(count() AS n,pivot=(EXTRACT(YEAR FROM $day),[2024,2025])),",
    "@orders.aggregate(count() AS m,pivot=($label,['A','B'])),",
    "@orders.aggregate(count() AS k,pivot=($kind,[-1,1])),",
    "@orders.aggregate(count() AS mo,pivot=(EXTRACT(MONTH FROM $moment),[12,1])),",
    "@orders.aggregate(count() AS dy,pivot=(EXTRACT(DAY FROM $moment),[1:3])),",
    "@orders.aggregate(count() AS hr,pivot=(EXTRACT(HOUR FROM $moment),[3,4])),",
    "@orders.aggregate(count() AS mi,pivot=(EXTRACT(MINUTE FROM $moment),[4,5])),",
    "@orders.aggregate(count() AS ss,pivot=(EXTRACT(SECOND FROM $moment),[5,6]))"
);
const BUCKETS: [i64; 16] = [2, 0, 2, 0, 0, 2, 2, 1, 2, 1, 2, 1, 3, 0, 2, 1];

fn correlated(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(kw!{
        columns:"CASE WHEN @orders.exists(  $owner=#THIS.id AND $label='A' AND @owner.@orders.exists( $amount > #THIS.id + :gap ) ) THEN 1 ELSE 0 END AS higher, @winner.@(condition=$kind=#THIS.id).kind AS same_kind, @orders.@(condition='$owner=#THIS.id', order_by=$id DESC).id AS quoted_id",
        order_by:"$id",sqlparams:json!({"gap":8})
    })?)
}

const EXPECTED_CORRELATED: [[Option<i32>; 3]; 3] = [
    [Some(1), Some(1), Some(13)],
    [Some(0), None, Some(14)],
    [Some(0), None, None],
];

const IMPLICIT: &str = "@last_sale.id AS sale_id,@last_sale.@owner.id AS customer_id,@last_sale.@owner.@winner.kind AS winning_kind";
const EXPECTED_IMPLICIT: [[Option<i32>; 3]; 3] = [
    [Some(13), Some(1), Some(1)],
    [Some(14), Some(2), Some(1)],
    [None, None, None],
];

const NESTED:&str="@recent.@().id,@orders.@max($score).@owner.@orders.count(),@orders.@max($score).@owner.@orders.@min($id).id";

const WINNER: &str =
    "@winner.@(order_by=$total ASC).kind AS first_kind, @winner.@($kind=2).kind AS second_kind";
fn flags(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(kw!{
        columns:"$id,@orders.exists($amount>:floor) AS hit,NOT @orders.exists($amount>:floor) AS absent",
        where:"$id>=:start AND (@orders.exists($amount>:floor) OR $id=3)",
        order_by:"NOT @orders.exists($amount>:floor) DESC NULLS LAST,$id ASC",
        floor:10,start:1,limit:2
    })?)
}

#[test]
fn mysql_null_safe_equality() -> Test {
    let t = model("mysql", "app")?;
    let q = t.plan_query(
        kw! {columns:"($id <=> 1) AS matched, '<=>' AS label, ($id <=> NULL) AS missing"},
    )?;
    assert_eq!(
        q.columns
            .iter()
            .map(|c| c.dtype.as_deref())
            .collect::<Vec<_>>(),
        [Some("B"), None, Some("B")]
    );
    Ok(())
}

#[test]
fn nested_aggregate_operands_are_scalar_sources_on_sql_server() -> Test {
    for dialect in ["mssql", "postgres"] {
        let t = model(dialect, "dbo")?;
        let q = t.plan_query(kw! {
            columns:"MAX(COALESCE(@orders.sum($amount),0)) AS key, SUM(@orders.count()) AS n"
        })?;
        if dialect == "mssql" {
            assert_eq!(q.sql.matches("CROSS APPLY").count(), 2, "{}", q.sql);
            assert!(q.sql.contains("AS \"key\""));
        } else {
            assert!(!q.sql.contains("CROSS APPLY"));
        }
        let ordinary = t.plan_query(kw! {columns:"@orders.sum($amount) AS total"})?;
        assert!(!ordinary.sql.contains("CROSS APPLY"));
    }
    Ok(())
}

#[test]
fn predicate_sort() -> Test {
    let t = model("mssql", "dbo")?;
    let q = flags(&t)?;
    let projected = q.sql.split(" AS \"hit\"").next().unwrap();
    assert!(projected.contains("THEN 1 ELSE 0 END"), "{projected}");
    assert_eq!(projected.matches("EXISTS").count(), 1);
    let mixed = t.query(kw! {columns:"@orders.exists() AND $id=NULL AS maybe"})?;
    assert!(mixed.sql.contains("WHEN NOT ("), "{}", mixed.sql);
    let order = q.sql.rsplit_once("ORDER BY ").unwrap().1;
    assert!(
        !order.contains("NULLS LAST") && !order.contains("ORDER BY NOT"),
        "{order}"
    );
    assert!(
        order.starts_with("CASE WHEN CASE WHEN NOT EXISTS"),
        "{order}"
    );
    Ok(())
}

fn plan_hint(t: &Table, hint: Option<bool>) -> Test<asqueel::CompiledQuery> {
    let q=t.sql_query(kw!{columns:"$id,@recent.sum($amount) AS s,@recent.count() AS n,@recent.@min($amount).id AS cheapest,@orders.@max($score).id AS best,@winner.kind AS winner,@orders.aggregate(count() AS cnt,pivot=($kind,[1:3])),@orders.count(DISTINCT $kind) AS kinds,CASE WHEN @recent.exists($amount>:bound) THEN 1 ELSE 0 END AS hit,CASE WHEN $qualified THEN 1 ELSE 0 END AS any_hit,@groups.count() AS grouped", sqlparams:json!({"bound":9})});
    let result = q
        .cte("totals", hint)?
        .query(kw! {columns:"*",order_by:"$id"})
        .compiled()?;
    assert_eq!(result.params.len(), 1);
    Ok(result)
}
fn expected() -> Vec<Vec<Option<i64>>> {
    vec![
        vec![
            Some(1),
            Some(10),
            Some(2),
            Some(11),
            Some(12),
            Some(1),
            Some(2),
            Some(2),
            Some(2),
            Some(0),
            Some(1),
            Some(2),
        ],
        vec![
            Some(2),
            None,
            Some(1),
            Some(14),
            Some(14),
            Some(1),
            Some(1),
            Some(0),
            Some(1),
            Some(0),
            Some(0),
            Some(0),
        ],
        vec![
            Some(3),
            None,
            Some(0),
            None,
            None,
            None,
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
        ],
    ]
}
#[test]
#[ignore = "uses ASQUEEL_TEST_DSN and temporary tables"]
fn postgres_collections() -> Test {
    let mut c = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    c.batch_execute(&DATA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
    let native = native_projection(&model("postgres", "pg_temp")?)?.fetch(&mut c)?;
    assert_eq!(native[0].get::<_, String>("marked"), MARKED);
    assert_eq!(native[0].get::<_, String>("title"), NATIVE_TEXT);
    assert_eq!(native[0].get::<_, i32>("key_id"), 1);
    assert_eq!(native[0].get::<_, i64>("net"), 25);
    let selected = ordered_selector(&model("postgres", "pg_temp")?)?.fetch(&mut c)?;
    assert_eq!(selected[0].get::<_, i32>("first_sale"), 11);
    assert_eq!(selected[0].get::<_, i32>("last_sale"), 12);
    let rows = clause_query("postgres", "pg_temp")?.fetch(&mut c)?;
    assert_eq!(
        rows.iter()
            .map(|r| [r.get::<_, Option<i32>>(0), r.get(1), r.get(2), r.get(3)])
            .collect::<Vec<_>>(),
        [
            [Some(2), Some(1), None, Some(0)],
            [Some(1), Some(2), Some(6), Some(6)]
        ]
    );
    let t = model("postgres", "pg_temp")?;
    let escaped = t.query(kw! {
        columns:r"$id,E'it\'s :owner #ENV(no)' AS txt",
        where:"$id /* /* inner */ @ghost.id :hidden */ = :owner",owner:1
    })?;
    for owner in [1, 2, 3] {
        let rows = escaped
            .rebind(&[("owner".into(), json!(owner))].into())?
            .fetch(&mut c)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, i32>("id"), owner);
        assert_eq!(rows[0].get::<_, String>("txt"), "it's :owner #ENV(no)");
    }
    let query = t.query(kw!{
        columns:r#"$id,$tag$' , AS :owner @missing.id #ENV(no) $tag$ AS "a$$b",@orders.aggregate(sum($id,$s$, :owner $s$) AS ids, order_by='$id')"#,
        where:"$id=:owner AND $$:hidden$$=$q$:hidden$q$",owner:1
    })?;
    for (owner, expected) in [
        (1, "10, :owner 11, :owner 12, :owner 13"),
        (2, "14"),
        (3, ""),
    ] {
        let bound = query.rebind(&[("owner".into(), json!(owner))].into())?;
        let rows = bound.fetch(&mut c)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, i32>("id"), owner);
        assert_eq!(
            rows[0].get::<_, String>("a$$b"),
            "' , AS :owner @missing.id #ENV(no) "
        );
        assert_eq!(rows[0].get::<_, String>("ids"), expected);
    }
    let q = nested_order(&t)?;
    for preferred in [11, 10] {
        let q = q.rebind(&[("preferred".into(), json!(preferred))].into())?;
        let rows = q
            .fetch(&mut c)?
            .iter()
            .map(|r| (r.get::<_, i32>(0), r.get::<_, Option<i32>>(1)))
            .collect::<Vec<_>>();
        assert_eq!(rows, [(1, Some(preferred)), (2, Some(14)), (3, None)]);
    }
    for relation in ["orders", "projected_sales"] {
        let q = ordered_measures(&t, relation)?;
        for preferred in [11, 10] {
            let q = q.rebind(&[("preferred".into(), json!(preferred))].into())?;
            let rows = q
                .fetch(&mut c)?
                .iter()
                .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
                .collect::<Vec<_>>();
            check_ordered_measures(&rows, preferred);
        }
    }
    let q = flags(&t)?;
    let rows = q.fetch(&mut c)?;
    assert_eq!(
        rows.iter()
            .map(|r| (r.get::<_, i32>(0), r.get::<_, bool>(1), r.get::<_, bool>(2)))
            .collect::<Vec<_>>(),
        [(3, false, true), (1, true, false)]
    );
    let empty = q
        .rebind(&[("floor".into(), json!(null))].into())?
        .fetch(&mut c)?;
    assert_eq!(empty.len(), 1);
    assert_eq!(empty[0].get::<_, i32>(0), 3);
    let names = t.plan_query(kw!{columns:r#"@orders.aggregate(sum($amount) AS "Order Total",count() AS "Number of orders")"#})?;
    assert_eq!(names.columns[0].name, "Order Total");
    assert_eq!(names.columns[1].name, "Number of orders");
    let nested = t.query(kw! {columns:NESTED,order_by:"$id"})?;
    let pivot = t.query(kw! {columns:PIVOT,where:json!({"id":[1]})})?;
    let picked = retained_order(&t)?.fetch(&mut c)?;
    assert_eq!(
        picked
            .iter()
            .map(|r| r.get::<_, Option<i32>>(0))
            .collect::<Vec<_>>(),
        [Some(12), Some(14), None]
    );
    let measures = retained_measure(&t)?.fetch(&mut c)?;
    assert_eq!(
        measures
            .iter()
            .map(|r| (r.get::<_, Option<i64>>(0), r.get::<_, Option<i64>>(1)))
            .collect::<Vec<_>>(),
        EXPECTED_MEASURE
    );
    let adjusted = retained_operand(&t)?.fetch(&mut c)?;
    assert_eq!(
        adjusted
            .iter()
            .map(|r| r.get::<_, Option<i64>>(0))
            .collect::<Vec<_>>(),
        [Some(13), Some(1), None]
    );
    let projected = t
        .query(kw! {columns:PROJECTED,order_by:"$id"})?
        .fetch(&mut c)?;
    assert_eq!(
        projected
            .iter()
            .map(|r| (r.get::<_, Option<&str>>(0), r.get::<_, Option<i32>>(1)))
            .collect::<Vec<_>>(),
        EXPECTED_PROJECTED
    );
    let correlated_rows = correlated(&t)?.fetch(&mut c)?;
    assert_eq!(
        correlated_rows
            .iter()
            .map(|r| [r.get::<_, Option<i32>>(0), r.get(1), r.get(2)])
            .collect::<Vec<_>>(),
        EXPECTED_CORRELATED
    );
    let implicit = t
        .query(kw! {columns:IMPLICIT,order_by:"$id"})?
        .fetch(&mut c)?;
    assert_eq!(
        implicit
            .iter()
            .map(|r| [r.get::<_, Option<i32>>(0), r.get(1), r.get(2)])
            .collect::<Vec<_>>(),
        EXPECTED_IMPLICIT
    );
    let winners = t
        .query(kw! {columns:WINNER,order_by:"$id"})?
        .fetch(&mut c)?;
    assert_eq!(
        winners
            .iter()
            .map(|r| (r.get::<_, Option<i32>>(0), r.get::<_, Option<i32>>(1)))
            .collect::<Vec<_>>(),
        [(Some(2), Some(2)), (Some(1), None), (None, None)]
    );
    let names = t
        .query(kw! {columns:"@orders.@max($score).@owner.@winner.kind AS picked",order_by:"$id"})?
        .fetch(&mut c)?;
    assert_eq!(
        names
            .iter()
            .map(|r| r.get::<_, Option<i32>>(0))
            .collect::<Vec<_>>(),
        [Some(1), Some(1), None]
    );
    let rows = nested.fetch(&mut c)?;
    assert_eq!(
        rows[0].columns()[1].name(),
        "_at_orders_at_max_score_at_owner_at_orders_count"
    );
    assert_eq!(
        rows.iter()
            .map(|r| (
                r.get::<_, Option<i32>>(0),
                r.get::<_, Option<i64>>(1),
                r.get::<_, Option<i32>>(2)
            ))
            .collect::<Vec<_>>(),
        [
            (Some(12), Some(4), Some(10)),
            (Some(14), Some(1), Some(14)),
            (None, None, None)
        ]
    );
    let row = &pivot.fetch(&mut c)?[0];
    assert_eq!(
        (0..BUCKETS.len())
            .map(|i| row.get::<_, i64>(i))
            .collect::<Vec<_>>(),
        BUCKETS
    );
    for (ids, n) in [(json!([1, 3]), 1), (json!([]), 3), (json!([null, 2]), 0)] {
        let query =
            t.query(kw! {columns:"$id",where:"$id NOT IN :ids",sqlparams:json!({"ids":ids})})?;
        assert_eq!(query.fetch(&mut c)?.len(), n);
    }
    let q = plan_hint(&t, Some(true))?;
    // The limited @recent source is shared on PostgreSQL, unlike SQLite.
    assert!(q.sql.contains("LEFT JOIN LATERAL"), "{}", q.sql);
    let rows = q.fetch(&mut c)?;
    let result: Vec<Vec<Option<i64>>> = rows
        .iter()
        .map(|r| {
            (0..r.len())
                .map(|i| {
                    if *r.columns()[i].type_() == postgres::types::Type::INT4 {
                        r.get::<_, Option<i32>>(i).map(i64::from)
                    } else {
                        r.get(i)
                    }
                })
                .collect()
        })
        .collect();
    assert_eq!(result, expected());
    Ok(())
}
#[test]
fn sqlite_collections() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let native = native_projection(&model("sqlite", "main")?)?.query_sqlite(&db, |r| {
        Ok((
            r.get::<_, String>("marked")?,
            r.get::<_, String>("title")?,
            r.get::<_, i32>("key_id")?,
            r.get::<_, i64>("net")?,
        ))
    })?;
    assert_eq!(native, [(MARKED.into(), NATIVE_TEXT.into(), 1, 25)]);
    let selected = ordered_selector(&model("sqlite", "main")?)?.query_sqlite(&db, |r| {
        Ok((
            r.get::<_, i32>("first_sale")?,
            r.get::<_, i32>("last_sale")?,
        ))
    })?;
    assert_eq!(selected, [(11, 12)]);
    let rows = clause_query("sqlite", "main")?.query_sqlite(&db, |r| {
        Ok([r.get::<_, Option<i32>>(0)?, r.get(1)?, r.get(2)?, r.get(3)?])
    })?;
    assert_eq!(
        rows,
        [
            [Some(2), Some(1), None, Some(0)],
            [Some(1), Some(2), Some(6), Some(6)]
        ]
    );
    let t = model("sqlite", "main")?;
    let q = nested_order(&t)?;
    for preferred in [11, 10] {
        let q = q.rebind(&[("preferred".into(), json!(preferred))].into())?;
        let rows = q.query_sqlite(&db, |r| {
            Ok((r.get::<_, i32>(0)?, r.get::<_, Option<i32>>(1)?))
        })?;
        assert_eq!(rows, [(1, Some(preferred)), (2, Some(14)), (3, None)]);
    }
    for relation in ["orders", "projected_sales"] {
        let q = ordered_measures(&t, relation)?;
        for preferred in [11, 10] {
            let q = q.rebind(&[("preferred".into(), json!(preferred))].into())?;
            let rows = q.query_sqlite(&db, |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    serde_json::from_str(&r.get::<_, String>(2)?).unwrap(),
                    r.get(3)?,
                ))
            })?;
            check_ordered_measures(&rows, preferred);
        }
    }
    let q = flags(&t)?;
    let rows = q.query_sqlite(&db, |r| {
        Ok((
            r.get::<_, i32>(0)?,
            r.get::<_, bool>(1)?,
            r.get::<_, bool>(2)?,
        ))
    })?;
    assert_eq!(rows, [(3, false, true), (1, true, false)]);
    let empty = q
        .rebind(&[("floor".into(), json!(null))].into())?
        .query_sqlite(&db, |r| r.get::<_, i32>(0))?;
    assert_eq!(empty, [3]);
    let names = t.plan_query(kw!{columns:r#"@orders.aggregate(sum($amount) AS "Order Total",count() AS "Number of orders")"#})?;
    assert_eq!(names.columns[0].name, "Order Total");
    assert_eq!(names.columns[1].name, "Number of orders");
    let nested = t.query(kw! {columns:NESTED,order_by:"$id"})?;
    let pivot = t.query(kw! {columns:PIVOT,where:json!({"id":[1]})})?;
    let picked = retained_order(&t)?.query_sqlite(&db, |r| r.get::<_, Option<i32>>(0))?;
    assert_eq!(picked, [Some(12), Some(14), None]);
    let measures = retained_measure(&t)?.query_sqlite(&db, |r| {
        Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<i64>>(1)?))
    })?;
    assert_eq!(measures, EXPECTED_MEASURE);
    let adjusted = retained_operand(&t)?.query_sqlite(&db, |r| r.get::<_, Option<i64>>(0))?;
    assert_eq!(adjusted, [Some(13), Some(1), None]);
    let projected = t
        .query(kw! {columns:PROJECTED,order_by:"$id"})?
        .query_sqlite(&db, |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i32>>(1)?))
        })?;
    assert_eq!(
        projected
            .iter()
            .map(|(label, id)| (label.as_deref(), *id))
            .collect::<Vec<_>>(),
        EXPECTED_PROJECTED
    );
    let correlated_rows = correlated(&t)?.query_sqlite(&db, |r| {
        Ok([r.get::<_, Option<i32>>(0)?, r.get(1)?, r.get(2)?])
    })?;
    assert_eq!(correlated_rows, EXPECTED_CORRELATED);
    let implicit = t
        .query(kw! {columns:IMPLICIT,order_by:"$id"})?
        .query_sqlite(&db, |r| {
            Ok([r.get::<_, Option<i32>>(0)?, r.get(1)?, r.get(2)?])
        })?;
    assert_eq!(implicit, EXPECTED_IMPLICIT);
    let winners = t
        .query(kw! {columns:WINNER,order_by:"$id"})?
        .query_sqlite(&db, |r| {
            Ok((r.get::<_, Option<i32>>(0)?, r.get::<_, Option<i32>>(1)?))
        })?;
    assert_eq!(winners, [(Some(2), Some(2)), (Some(1), None), (None, None)]);
    let names = t
        .query(kw! {columns:"@orders.@max($score).@owner.@winner.kind AS picked",order_by:"$id"})?
        .query_sqlite(&db, |r| r.get::<_, Option<i32>>(0))?;
    assert_eq!(names, [Some(1), Some(1), None]);
    let values = nested.query_sqlite(&db, |r| {
        Ok((
            r.get::<_, Option<i32>>(0)?,
            r.get::<_, Option<i64>>(1)?,
            r.get::<_, Option<i32>>(2)?,
        ))
    })?;
    assert_eq!(
        values,
        [
            (Some(12), Some(4), Some(10)),
            (Some(14), Some(1), Some(14)),
            (None, None, None)
        ]
    );
    let rows = pivot.query_sqlite(&db, |r| {
        (0..BUCKETS.len())
            .map(|i| r.get(i))
            .collect::<Result<Vec<i64>, _>>()
    })?;
    assert_eq!(rows, [BUCKETS.to_vec()]);
    let q = plan_hint(&t, Some(true))?;
    assert!(!q.sql.contains("LATERAL"));
    let rows = q.query_sqlite(&db, |r| {
        (0..r.as_ref().column_count())
            .map(|i| r.get(i))
            .collect::<Result<Vec<Option<i64>>, _>>()
    })?;
    assert_eq!(rows, expected());
    Ok(())
}
#[test]
fn malformed_collections() -> Test {
    for (dialect, schema) in [("postgres", "pg_temp"), ("sqlite", "main")] {
        let t = model(dialect, schema)?;
        assert!(
            matches!(t.plan_query(kw!{columns:"$loop_key"}), Err(asqueel::Error::CyclicFormula(ref key)) if key == "loop_key")
        );
        assert!(matches!(
            t.plan_query(kw!{columns:"@orders.exists(@owner.@orders.exists($amount > #THIS.amount))"}),
            Err(asqueel::Error::UnknownColumn(ref key)) if key == "app.customer.amount"
        ));
        for columns in [
            "@winner.@min($total).kind",
            "@orders.aggr(count())",
            "@orders.count(*)",
            "@orders.sum()",
            "@orders.sum($id as x)",
            "@orders.aggregate(sum($amount) AS two words)",
            "@orders.aggregate(sum($amount AS total))",
            "@orders.sum($score,)",
            "@orders.@max($score).@owner.@orders.exists()",
            "@orders.avg($id,$score)",
            "@orders.exists($id,$score)",
            "@orders.@max().id",
            "@orders.@(limit=2).id",
            "@orders.@min('$score').id",
            "@orders.@(order_by='$score DESC NULLS FIRST').id",
            "@orders.@(order_by='$score ASC DESC').id",
            "@orders.@(order_by=$score ASC, order_by=$id).id",
            "@   ($id=1).id",
            "@orders.@().id,@ ().id",
            "@winner.missing",
            "@recent_copy.sum($amount)",
            "@orders.aggregate(count(),pivot=(EXTRACT(WEEK FROM $moment),[1]))",
            "@orders.aggregate(count(),pivot=(EXTRACT(HOUR FROM $moment),['one']))",
            "@orders.aggregate(count(),pivot=($kind,[2:2]))",
            "@orders.aggregate(count(),pivot=($kind,[1:1026]))",
            "@orders.aggregate(count(),pivot=($kind,[1,1]))",
            "@orders.aggregate(count(),pivot=($kind,[1,'a']))",
            "@orders.aggregate(to_json($id),pivot=($kind,[1]))",
            r#"@orders.aggregate(count() AS "Order Count",pivot=($kind,[1]))"#,
            r#"@orders.aggregate(sum($amount) AS "Order Total",pivot=($kind,[1]))"#,
            "@orders.aggregate(count() AS n, sum($amount) AS N, pivot=($kind,[1]))",
            "@orders.aggregate(count() AS n, sum($amount) AS s, pivot=($kind,[0:513]))",
        ] {
            assert!(t.plan_query(kw! {columns:columns}).is_err(), "{columns}");
        }
    }
    Ok(())
}

#[test]
#[ignore = "run tests/raw_dialects.py"]
fn export_dialects() -> Test {
    let path = std::env::var("ASQUEEL_DIALECT_CASES")?;
    let mut report = json!({"ddl":DATA,"expected":expected()});
    let mysql_schema = std::env::var("ASQUEEL_MYSQL_SCHEMA").unwrap_or("raw_test".into());
    for (dialect, schema) in [
        ("duckdb", "main"),
        ("mysql", mysql_schema.as_str()),
        ("mssql", "dbo"),
    ] {
        let t = model(dialect, schema)?;
        let pack = |q: asqueel::CompiledQuery| json!({"sql":q.sql,"params":q.params});
        let clauses = clause_query(dialect, schema)?;
        if dialect != "duckdb" {
            assert!(clauses.sql.contains("CASE WHEN MAX("), "{}", clauses.sql);
            assert!(!clauses.sql.contains("CASE WHEN 3 IS NULL"));
        }
        let rows = plan_hint(&t, None)?;
        if dialect == "mssql" {
            assert!(!rows.sql.contains("LATERAL"), "{dialect}: {}", rows.sql);
        }
        let page = t.query(
            kw! {columns:"$id,@orders.exists() AS has_sales",order_by:"$id",limit:1,offset:1},
        )?;
        let pivot = t.query(kw! {columns:PIVOT,where:json!({"id":[1]})})?;
        let grouped=t.query(kw!{columns:"$id,@orders.sum($amount) AS total",where:"@orders.count()>=:min",min:1,order_by:"$id"})?;
        if dialect == "mssql" {
            assert!(rows.sql.contains("TOP ("));
            assert!(page.sql.contains("FETCH NEXT 1 ROWS ONLY"));
            assert!(page.sql.contains("CASE WHEN EXISTS"));
        }
        if dialect != "duckdb" {
            assert!(t.sql_query(kw! {}).cte("x", Some(true)).is_err());
            assert!(t
                .query(kw! {columns:"@orders.aggregate(to_json($id))"})
                .is_err());
        } else {
            report["json"] = pack(
                t.query(kw! {columns:"@recent.aggregate(to_json($id) AS items)",order_by:"$id"})?,
            );
        }
        let nested = t.query(kw! {columns:NESTED,order_by:"$id"})?;
        let correlated_rows = correlated(&t)?;
        let picked = retained_order(&t)?;
        let measures = retained_measure(&t)?;
        let adjusted = retained_operand(&t)?;
        let projected = t.query(kw! {columns:PROJECTED,order_by:"$id"})?;
        let implicit = t.query(kw! {columns:IMPLICIT,order_by:"$id"})?;
        let winner = t.query(kw! {columns:WINNER,order_by:"$id"})?;
        let flags = flags(&t)?;
        let rebound = flags.rebind(&[("floor".into(), json!(null))].into())?;
        let snapshot = serde_json::from_value(json!({
            "columns":{"app.customer":[
                {"name":"rated","sql_formula":true,"dtype":"I"},
                {"name":"region","sql_formula":"#ENV(region)"},
                {"name":"peak","select":"sales","dtype":"I"}
            ]},
            "methods":{"app.customer":{
                "sql_formula_rated":{"sql_formula":"$id * :scale","var_scale":4},
                "env_region":"'east'",
                "subquery_sales":{"table":"app.sale","where":"$owner=#THIS.id AND $id>:scale","columns":"MAX($amount)","sqlparams":{"scale":10}}
            }}
        }))?;
        let inputs = t
            .clone()
            .with_application_inputs(snapshot)?
            .query(kw! {columns:"$id,$rated,$region,$peak",order_by:"$id"})?;
        report[dialect] = json!({"flags":pack(flags),"rebound":pack(rebound),"inputs":pack(inputs),"clauses":pack(clauses),"nested":pack(nested),"correlated":pack(correlated_rows),"implicit":pack(implicit),"winner":pack(winner),"projected":pack(projected),"adjusted":pack(adjusted),"picked":pack(picked),"measures":pack(measures),"rows":pack(rows),"page":pack(page),"pivot":pack(pivot),"grouped":pack(grouped)});
        if dialect == "mssql" {
            let q=t.query(kw!{columns:"(@orders.exists()) AS hit,NOT (@orders.exists()) AS absent,@orders.exists() AND $id=NULL AS maybe,@orders.exists() OR $id=NULL AS possible",order_by:"$id"})?;
            report[dialect]["nullable_flags"] = pack(q);
        }
    }
    std::fs::write(path, serde_json::to_vec_pretty(&report)?)?;
    Ok(())
}

#[test]
fn selector_retains_leaf_metadata() -> Test {
    for dialect in ["postgres", "sqlite", "duckdb", "mysql", "mssql"] {
        let t = model(dialect, "main")?;
        let plan = t.plan_query(kw!{
            columns:"@orders.@max($score).label AS best,@orders.@max($id).@owner.id AS client,@orders.@max($score).@owner.@orders.@min($id).day AS earliest,@orders.sum($amount) AS total,@projected_sales.@min($id).label AS caption,@projected_sales.@max($id).@owner.id AS related"
        })?;
        assert_eq!(plan.columns.len(), 6);
        // The sum of an integer column follows the backend widening.
        let sum = match dialect {
            "mysql" => "N",
            "mssql" => "I",
            _ => "L",
        };
        for (c, (alias, dtype, source)) in plan.columns.iter().zip([
            ("best", Some("T"), Some("app.sale.label")),
            ("client", Some("I"), Some("app.customer.id")),
            ("earliest", Some("D"), Some("app.sale.day")),
            ("total", Some(sum), None),
            ("caption", Some("T"), Some("app.sale.label")),
            ("related", Some("I"), Some("app.customer.id")),
        ]) {
            assert_eq!(
                (c.name.as_str(), c.dtype.as_deref(), c.source.as_deref()),
                (alias, dtype, source)
            );
        }
    }
    Ok(())
}

#[test]
fn virtual_inputs_use_owner_expressions() -> Test {
    let t = model("sqlite", "main")?;
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let q=t.query(kw!{columns:"$id,@above_average.count() AS n,@above_pick.count() AS m,@literal.count() AS l",order_by:"$id",sqlparams:kw!{cut:7}})?;
    assert!(
        matches!(t.plan_query(kw!{columns:"@var_cycle.count() AS n"}),Err(asqueel::Error::Relation(msg)) if msg.contains("Cyclic virtual relation expression"))
    );
    assert!(!q.sql.contains("__asq_v"));
    assert!(q.sql.contains("':var_ignore'"));
    let rows = q.query_sqlite(&db, |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    assert_eq!(rows, [(1, 1, 2, 4), (2, 0, 0, 1), (3, 0, 0, 0)]);
    Ok(())
}

#[test]
fn nested_virtual_measure_keeps_the_limit_on_its_owner() -> Test {
    let table = model("sqlite", "main")?;
    for columns in [
        "@top_above.count() AS n",
        "@top_above.aggregate(count() AS n)",
    ] {
        let plan = table.plan_query(kw! {columns:columns})?;
        let reference = &plan
            .dependencies
            .clauses
            .iter()
            .find(|c| c.name == "select")
            .unwrap()
            .references[0];
        let measures = reference
            .many
            .iter()
            .map(|m| (m.path.as_str(), m.limit_per_owner))
            .collect::<Vec<_>>();
        assert_eq!(measures, [("@top_above", Some(2)), ("@orders", None)]);
    }
    Ok(())
}

#[test]
fn scalar_only_bundle_validates_its_order_in_collection_scope() -> Test {
    for dialect in ["sqlite", "postgres", "duckdb", "mysql", "mssql"] {
        let t = model(dialect, "main")?;
        for (relation, valid, invalid) in [
            ("orders", "$amount", "$missing"),
            ("groups", "$total", "$amount"),
        ] {
            let ordered = |order: &str| {
                format!("@{relation}.aggregate(count() AS n,count() AS m, order_by='{order}')")
            };
            for term in [
                invalid,
                "",
                "MAX(",
                "@owner.@orders.aggr(count())",
                ":__asq_p",
                "$id + :missing",
            ] {
                let query = ordered(term);
                assert!(
                    t.plan_query(kw! {columns:query.clone()}).is_err(),
                    "{dialect} {query}"
                );
            }
            let unordered = format!("@{relation}.aggregate(count() AS n,count() AS m)");
            let base = t.plan_query(kw! {columns:unordered})?;
            let plan = t.plan_query(kw! {columns:ordered(valid)})?;
            assert_eq!(base.sql, plan.sql);
            assert_eq!(base.params, plan.params);
        }
        let plain = t.plan_query(kw! {columns:"@orders.aggregate(count() AS n)"})?;
        let related = t.plan_query(
            kw! {columns:"@orders.aggregate(count() AS n, order_by='@owner.id DESC')"},
        )?;
        assert_eq!(plain.sql, related.sql);
    }
    Ok(())
}

#[test]
fn projected_declaration_owner() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = table("sqlite", "main", "app.sale")?;
    let q = t.query(kw! {columns:"@first_peer.id AS next_id",order_by:"$id"})?;
    let selected = q.query_sqlite(&db, |r| r.get::<_, Option<i32>>(0))?;
    assert_eq!(selected, [Some(11), Some(10), Some(10), Some(10), None]);
    let q = t.query(kw! {columns:"$id,@peers.count() AS n",order_by:"$id"})?;
    let rows = q.query_sqlite(&db, |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)?)))?;
    assert_eq!(rows, [(10, 3), (11, 3), (12, 3), (13, 3), (14, 0)]);
    Ok(())
}

#[test]
fn separate_owner_nodes() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = table("sqlite", "main", "app.sale")?;
    for name in ["source_peers", "direct_peers"] {
        let q = t.query(kw! {columns:format!("$id,@{name}.count() AS n"),order_by:"$id"})?;
        let rows = q.query_sqlite(&db, |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)?)))?;
        assert_eq!(
            rows,
            [(10, 3), (11, 3), (12, 3), (13, 3), (14, 0)],
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn named_choice_before_call() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = model("sqlite", "main")?;
    let q = t.query(kw!{columns:"$id,@last_sale.@owner.@orders.@min($id).id AS earliest,@last_sale.@owner.@orders.count() AS n",order_by:"$id"})?;
    let rows = q.query_sqlite(&db, |r| {
        Ok((
            r.get::<_, i32>(0)?,
            r.get::<_, Option<i32>>(1)?,
            r.get::<_, Option<i32>>(2)?,
        ))
    })?;
    assert_eq!(
        rows,
        [
            (1, Some(10), Some(4)),
            (2, Some(14), Some(1)),
            (3, None, None)
        ]
    );
    Ok(())
}

#[test]
fn single_row_calls_are_rejected_in_each_clause() -> Test {
    for dialect in ["postgres", "sqlite", "mysql", "duckdb", "mssql"] {
        let t = model(dialect, "main")?;
        for opts in [
            kw! {columns:"COALESCE(@last_sale.count(),0)"},
            kw! {columns:"$id",where:"@last_sale.exists()"},
            kw! {columns:"$id",order_by:"@winner.sum($total)"},
            kw! {columns:"$id",group_by:"$id",having:"@last_sale.count()>0"},
            kw! {columns:"$id",group_by:"$id,@winner.count()"},
            kw! {columns:"@winner.@min($total).kind AS first_kind, @winner.@($kind=2).kind AS second_kind"},
        ] {
            assert!(
                matches!(t.plan_query(opts),Err(asqueel::Error::Relation(ref message)) if message=="@ requires a result field after the call")
            );
        }
    }
    Ok(())
}

#[test]
fn projected_keys_follow_expansion_and_aliases() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = model("sqlite", "main")?;
    let q=t.query(kw!{columns:"@expanded.successor AS successor,@expanded.@owner.id AS customer,@by_kind.category AS category,@by_kind.value_sum AS total",order_by:"$id"})?;
    let rows = q.query_sqlite(&db, |r| {
        Ok([r.get::<_, Option<i32>>(0)?, r.get(1)?, r.get(2)?, r.get(3)?])
    })?;
    assert_eq!(
        rows,
        [
            [Some(11), Some(1), Some(2), Some(9)],
            [Some(15), Some(2), Some(1), None],
            [None; 4]
        ]
    );
    assert!(
        matches!(t.plan_query(kw!{columns:"@wrong_key.amount"}),Err(asqueel::Error::Relation(ref message)) if message.contains("Project the primary key"))
    );
    Ok(())
}

#[test]
fn nested_comments_follow_the_dialect() -> Test {
    for dialect in ["postgres", "duckdb", "mssql", "sqlite", "mysql"] {
        let t = model(dialect, "main")?;
        let expr = "$id /* Δ /* inner */ + $missing";
        let error = t.plan_query(kw! {columns:expr}).unwrap_err().to_string();
        if matches!(dialect, "sqlite" | "mysql") {
            assert!(error.contains("app.customer.missing"), "{dialect} {error}");
            continue;
        }
        assert!(
            error.contains("unterminated SQL comment"),
            "{dialect} {error}"
        );
        let expr = "$id /* Δ /* inner */ $ignored */ + $missing";
        let error = t.plan_query(kw! {columns:expr}).unwrap_err().to_string();
        assert!(error.contains("app.customer.missing"), "{dialect} {error}");
        let plan = t.plan_query(kw! {
            columns:"$id /* Δ /* @ghost.id */ :hidden, $missing */ AS key_id",
            where:"$id /* /* inner */ @ghost.id */ = :owner",owner:1
        })?;
        assert_eq!(plan.params.len(), 1);
        assert_eq!(plan.columns[0].name, "key_id");
        assert_eq!(plan.dependencies.clauses[0].references.len(), 1);
    }
    Ok(())
}

#[test]
fn escaped_literals_resume_at_the_closing_quote() -> Test {
    for dialect in ["postgres", "duckdb"] {
        let t = model(dialect, "main")?;
        let q = t.plan_query(kw! {
            columns:r"E'it\'s Δ, :owner #ENV(no) = (' AS txt, $id",
            where:r"e':other' = E':other' AND :other = $id AND $id=:owner",other:"$id",owner:1
        })?;
        assert_eq!(q.columns[0].name, "txt");
        assert!(q.columns[0].dtype.is_none());
        assert_eq!(q.dependencies.clauses[0].references.len(), 1);
        assert!(!q.sql.contains(":other"), "{}", q.sql);
        assert_eq!(q.params["owner"], 1);
        for expr in [
            r"E'it\'s, --' AS txt, $missing",
            r"e'Δ #ENV(no)' AS txt, $missing",
            "e'$missing' AS txt",
        ] {
            let err = t.plan_query(kw! {columns:expr}).unwrap_err();
            assert!(err.to_string().contains("app.customer.missing"), "{err}");
        }
    }
    Ok(())
}

#[test]
fn dollar_literals_are_not_references_or_parameters() -> Test {
    for dialect in ["postgres", "duckdb"] {
        let t = model(dialect, "main")?;
        let q = t.plan_query(kw!{
            columns:r#"$body$Δ $id, @ghost.field AS test, :hidden ' = $body$ AS "a$$b",@orders.exists($amount>:floor AND $$@ghost.field $unused$$=$q$@ghost.field $unused$q$) AS hit"#,
            where:"$id=:owner", floor:2,owner:1
        })?;
        assert_eq!(q.columns[0].name, "a$$b");
        assert!(q.columns[0].dtype.is_none());
        assert_eq!(q.params.len(), 2);
        assert!(q
            .sql
            .contains("$body$Δ $id, @ghost.field AS test, :hidden ' = $body$"));
        let selected = &q.dependencies.clauses[0];
        assert_eq!(selected.references.len(), 1, "{selected:?}");
        assert_eq!(selected.references[0].many[0].inputs, ["amount"]);
        assert_eq!(q.dependencies.clauses[1].references[0].path, "id");
        for expr in [
            "$$x, $ignored$$ AS txt, $missing",
            "$tag$#ENV(ghost), ) -- $tag$ AS txt, $missing",
            "$u$Δ ' /* @ghost.id $u$ AS txt, $missing",
        ] {
            let err = t.plan_query(kw! {columns:expr}).unwrap_err();
            assert!(err.to_string().contains("app.customer.missing"), "{err}");
        }
        for malformed in ["$$unclosed", "$left$wrong$right$"] {
            assert!(
                t.plan_query(kw! {columns:malformed}).is_err(),
                "{malformed}"
            );
        }
    }
    Ok(())
}

#[test]
fn distinct_predicate_order_pages_the_projected_rows() -> Test {
    let t = model("mssql", "dbo")?;
    for key in ["1", "$amount", "cost"] {
        let sales = table("mssql", "dbo", "app.sale")?;
        let q = sales.query(kw!{columns:"$amount AS cost",order_by:format!("{key} ASC NULLS LAST"),distinct:true,limit:2})?;
        assert!(
            q.sql.starts_with("SELECT TOP (2) * FROM (SELECT DISTINCT "),
            "{}",
            q.sql
        );
        assert!(
            q.sql.contains("ORDER BY CASE WHEN \"cost\" IS NULL"),
            "{}",
            q.sql
        );
    }
    let q = t.query(kw! {columns:"$id AS client",order_by:"client DESC NULLS FIRST"})?;
    assert!(
        q.sql.contains("CASE WHEN \"t0\".\"id\" IS NULL"),
        "{}",
        q.sql
    );
    for dialect in ["mssql", "postgres"] {
        let sales = table(dialect, "dbo", "app.sale")?;
        let err = sales
            .query(kw! {columns:"$amount",order_by:"$id DESC",distinct:true})
            .err()
            .unwrap();
        assert!(
            matches!(err, asqueel::Error::UnsupportedFeature(_)),
            "{err}"
        );
    }
    Ok(())
}

#[test]
fn distinct_collection_excludes_the_ordering_rank() -> Test {
    let t = model("duckdb", "main")?;
    let q = t.query(kw! {columns:"$id,$distinct_entries"})?;
    assert!(q.sql.contains("SELECT DISTINCT ON (1, 2) "), "{}", q.sql);
    assert!(q.sql.contains("dense_rank() OVER"), "{}", q.sql);
    assert!(q.sql.contains("EXCLUDE (__asqueel_order)"), "{}", q.sql);
    for dialect in ["mysql", "mssql"] {
        let t = model(dialect, "main")?;
        let err = t
            .query(kw! {columns:"$id,$distinct_entries"})
            .err()
            .unwrap();
        assert!(
            matches!(err, asqueel::Error::UnsupportedFeature(_)),
            "{err}"
        );
    }
    Ok(())
}

#[test]
fn projected_collection_keeps_declared_order() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = model("sqlite", "main")?;
    let q = t.query(kw! {columns:"@sorted_sales.aggregate(sum($id,',') AS ids)",order_by:"$id"})?;
    let rows = q.query_sqlite(&db, |r| r.get::<_, String>(0))?;
    assert_eq!(rows, ["12,11,10,13", "14", ""]);
    Ok(())
}

#[test]
fn projected_member_inherits_complete_slice_order() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = model("sqlite", "main")?;
    let q=t.query(kw!{columns:"@top_scores.@().id AS inherited,@top_scores.@(order_by=$score DESC).id AS explicit_order,@top_scores.@($id<12).id AS filtered",order_by:"$id"})?;
    let rows = q.query_sqlite(&db, |r| {
        Ok([r.get::<_, Option<i32>>(0)?, r.get(1)?, r.get(2)?])
    })?;
    assert_eq!(
        rows,
        [
            [Some(12), Some(11), Some(11)],
            [Some(14), Some(14), None],
            [None; 3]
        ]
    );
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN and temporary tables"]
fn postgres_operator_literals() -> Test {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    db.batch_execute(&DATA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
    let t = model("postgres", "pg_temp")?;
    let q = t.query(kw!{
        columns:r#"$id,'REGEXP' AS "REGEXP",REGEXP_REPLACE('REGEXP','EXP','EX') AS txt,$tag$REGEXP$tag$ AS dollar,E'it\'s REGEXP' AS escaped"#,
        where:"CAST($id AS text) REGEXP :REGEXP", sqlparams:json!({"REGEXP":"1"})
    })?;
    for id in [1, 2, 3] {
        let rows = q
            .rebind(&[("REGEXP".into(), json!(id.to_string()))].into())?
            .fetch(&mut db)?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, i32>("id"), id);
        for (alias, value) in [
            ("REGEXP", "REGEXP"),
            ("txt", "REGEX"),
            ("dollar", "REGEXP"),
            ("escaped", "it's REGEXP"),
        ] {
            assert_eq!(rows[0].get::<_, String>(alias), value);
        }
    }
    Ok(())
}

#[test]
fn sqlite_operator_literals() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = model("sqlite", "main")?;
    let q = t.query(kw!{
        columns:r#"$id,'flag IS TRUE ~* ILIKE' AS "flag IS TRUE",:flag IS TRUE AS enabled, $id IS NOT TRUE AS other, 1 - $id IS TRUE AS difference"#,
        where:"CAST($id AS text) ILIKE :needle",needle:"1",flag:1
    })?;
    for id in [1, 2, 3] {
        let rows = q
            .rebind(
                &[
                    ("needle".into(), json!(id.to_string())),
                    ("flag".into(), if id == 1 { json!(1) } else { json!(null) }),
                ]
                .into(),
            )?
            .query_sqlite(&db, |r| {
                Ok((
                    r.get::<_, i32>("id")?,
                    r.get::<_, String>("flag IS TRUE")?,
                    r.get::<_, bool>("enabled")?,
                    r.get::<_, bool>("other")?,
                    r.get::<_, bool>("difference")?,
                ))
            })?;
        assert_eq!(
            rows,
            [(
                id,
                "flag IS TRUE ~* ILIKE".into(),
                id == 1,
                id != 1,
                id != 1
            )]
        );
    }
    Ok(())
}

#[test]
fn sqlite_session_pattern_bindings() -> Test {
    let path = "file:asqueel_operator_test?mode=memory&cache=shared";
    let db = rusqlite::Connection::open(path)?;
    db.execute_batch(DATA)?;
    let mut session = asqueel::SqliteSession::open(path);
    let t = model("sqlite", "main")?;
    let q = t.query(
        kw! {columns:"$id",where:"('Alice' || $id) ~* :pattern",pattern:"A",order_by:"$id"},
    )?;
    for (pattern, expected) in [
        ("A", vec![1, 2, 3]),
        ("alice", vec![]),
        ("lice", vec![]),
        ("(?i)alice2", vec![2]),
    ] {
        let bound = q.rebind(&[("pattern".into(), json!(pattern))].into())?;
        assert_eq!(session.query_map(&bound, |r| r.get::<_, i32>(0))?, expected);
    }
    let bad = q.rebind(&[("pattern".into(), json!("["))].into())?;
    assert!(session.query_map(&bad, |r| r.get::<_, i32>(0)).is_err());
    Ok(())
}

fn live_and_explicit(t: &Table) -> Test<(asqueel::CompiledQuery, asqueel::CompiledQuery)> {
    t.update_env(kw! {bound:1});
    let live = t.sql_query(kw! {columns:"$id",where:"$id=:env_bound"});
    let fixed = t.sql_query(kw! {columns:"$id",where:"$id=:env_bound",env_bound:2});
    let q = live
        .union_all(fixed)?
        .query(kw! {columns:"$id",order_by:"$id"});
    Ok((q.compiled()?, q.count()?))
}

#[test]
fn sqlite_composed_environment() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(DATA)?;
    let t = model("sqlite", "main")?;
    let (q, count) = live_and_explicit(&t)?;
    for (bound, expected) in [(1, [1, 2]), (3, [2, 3]), (2, [2, 2])] {
        t.update_env(kw! {bound:bound});
        assert_eq!(q.query_sqlite(&db, |r| r.get::<_, i32>(0))?, expected);
        assert_eq!(count.query_sqlite(&db, |r| r.get::<_, i64>(0))?, [2]);
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN and temporary tables"]
fn postgres_composed_environment() -> Test {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    db.batch_execute(&DATA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
    let t = model("postgres", "pg_temp")?;
    let (q, count) = live_and_explicit(&t)?;
    for (bound, expected) in [(1, [1, 2]), (3, [2, 3]), (2, [2, 2])] {
        t.update_env(kw! {bound:bound});
        assert_eq!(
            q.fetch(&mut db)?
                .iter()
                .map(|r| r.get::<_, i32>(0))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(count.fetch(&mut db)?[0].get::<_, i64>(0), 2);
    }
    Ok(())
}
