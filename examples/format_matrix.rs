//! Execute these generated expressions with tests/seven_native.py.
use asqueel::prelude::*;
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut out = json!({});
    for d in ["postgres", "mysql", "duckdb", "sqlite", "mssql"] {
        let schema = match d {
            "postgres" => "public",
            "mysql" => "win",
            "mssql" => "dbo",
            _ => "main",
        };
        let mut m = ModelBuilder::new();
        let mut db = m.db("demo", kw! {implementation:d})?;
        let mut p = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
        let mut item = p.table("fmt_sample", kw! {pkey:"id"})?;
        for (name, t) in [
            ("id", "I"),
            ("stamp", "DH"),
            ("day_a", "D"),
            ("day_b", "D"),
            ("num", "I"),
            ("price", "N"),
        ] {
            item.column(name, kw! {dtype:t})?;
        }
        item.formula_column("month_key", "#FORMAT($stamp, 'YYYY-MM')", kw! {})?;
        let t = Table::from_source(&m.finish()?, "app.fmt_sample")?.into_raw_sql();
        let ts = match d {
            "sqlite" => "TEXT",
            "mssql" => "DATETIME2",
            "mysql" => "DATETIME",
            _ => "TIMESTAMP",
        };
        let setup=vec![format!("CREATE TABLE fmt_sample(id INT PRIMARY KEY,stamp {ts}, day_a DATE,day_b DATE,num INT,price DECIMAL(10,2))"),
        "INSERT INTO fmt_sample VALUES (1,'2024-02-29 13:15:16','2024-03-01','2024-02-28',-42,12.25),(2,'2025-01-01 01:02:03','2024-12-31','2025-01-01',0,2.50),(3,NULL,NULL,NULL,NULL,NULL)".into()];
        let mut cases = Vec::new();
        let mut add = |name: &str,
                       expr: &str,
                       expected: serde_json::Value|
         -> Result<(), Box<dyn std::error::Error>> {
            let plan =
                t.plan_query(kw! {columns:format!("$id,{expr} AS val").as_str(),order_by:"$id"})?;
            cases.push(json!({"name":name,"sql":plan.sql,"expected":expected,"dtype":plan.columns[1].dtype}));
            Ok(())
        };
        add(
            "timestamp",
            "#FORMAT($stamp,'YYYY-MM-DD HH24:MI:SS')",
            json!([
                [1, "2024-02-29 13:15:16"],
                [2, "2025-01-01 01:02:03"],
                [3, null]
            ]),
        )?;
        add(
            "formula",
            "$month_key",
            json!([[1, "2024-02"], [2, "2025-01"], [3, null]]),
        )?;
        add(
            "integer",
            "#FORMAT($num,'00000')",
            json!([[1, "-00042"], [2, "00000"], [3, null]]),
        )?;
        add(
            "explicit_fm",
            "#FORMAT($num,'FM00000')",
            json!([[1, "-00042"], [2, "00000"], [3, null]]),
        )?;
        add(
            "optional_digits",
            "#FORMAT($num,'99999')",
            json!([[1, "-42"], [2, "0"], [3, null]]),
        )?;
        if matches!(d, "postgres" | "duckdb") {
            add(
                "elapsed_days",
                "$day_a - $day_b",
                json!([[1, 2], [2, -1], [3, null]]),
            )?;
            add(
                "formatted_days",
                "#FORMAT($day_a - $day_b,'9990')",
                json!([[1, "2"], [2, "-1"], [3, null]]),
            )?;
        }
        if d == "postgres" {
            add(
                "decimal",
                "#FORMAT($price,'9990.00')",
                json!([[1, "12.25"], [2, "2.50"], [3, null]]),
            )?;
            add(
                "duration",
                "EXTRACT(EPOCH FROM ($stamp - CAST($day_b AS TIMESTAMP)))",
                json!([[1, 134116], [2, 3723], [3, null]]),
            )?;
            add("dst","EXTRACT(EPOCH FROM (TIMESTAMPTZ '2024-03-31 12:00:00+02' - TIMESTAMPTZ '2024-03-30 12:00:00+01'))",json!([[1,82800],[2,82800],[3,82800]]))?;
            for nested in [false, true] {
                let columns="#FORMAT(CAST(:stamp AS TIMESTAMP) + CAST(:duration AS INTERVAL),'YYYY-MM-DD HH24:MI:SS') AS shifted";
                let opts = kw! {columns:columns, stamp:"2024-02-29 23:59:30",duration:"90 seconds",limit:1};
                let q = if nested {
                    t.sql_query(kw! {columns:"$id"}).query(opts).plan()?
                } else {
                    t.plan_query(opts)?
                };
                cases.push(json!({"name":if nested {"derived_bindings"} else {"base_bindings"},"sql":q.sql,"params":q.params,"expected":[["2024-03-01 00:01:00"]]}));
            }
            let q=t.query(kw!{columns:"#FORMAT(SUM($price),'9999990.00') AS total,#FORMAT(SUM($price),'FM9999990.00') AS explicit_total"})?;
            cases.push(json!({"name":"aggregate","sql":q.sql,"expected":[["14.75","14.75"]]}));
        }
        out[d] = json!({"setup":setup,"cases":cases});
    }
    println!("{}", out);
    Ok(())
}
