use asqueel::prelude::*;
use serde_json::{json, Value};
fn fixture(role: &str, text: &str) -> Result<(Table, String), Box<dyn std::error::Error>> {
    let mut m = ModelBuilder::new();
    let backend = std::env::var("ASQUEEL_PAROL_BACKEND").unwrap_or_else(|_| "postgres".into());
    let schema = match backend.as_str() {
        "postgres" => "pg_temp".to_owned(),
        "sqlite" | "duckdb" => "main".to_owned(),
        "mysql" => std::env::var("ASQUEEL_PAROL_SCHEMA")?,
        "mssql" => "dbo".to_owned(),
        _ => return Err("unknown backend".into()),
    };
    let mut db = m.db("lab", kw! {implementation:backend.as_str()})?;
    let mut p = db.package("app", kw! {sqlschema:schema})?;
    for (name, parent, fk, rel) in [
        ("customer", "", "", ""),
        ("invoice", "customer", "customer_id", "invoices"),
        ("line", "invoice", "invoice_id", "lines"),
    ] {
        let mut t = p.table(name, kw! {pkey:"id"})?;
        for (field, typ) in [
            ("id", "I"),
            ("name", "T"),
            ("category", "T"),
            ("date", "D"),
            ("stamp", "DH"),
            ("amount", "N"),
            ("qty", "I"),
            ("total", "N"),
            ("code", "T"),
            ("details", "X"),
            ("title_tsv", "TSV"),
            ("embedding", "VEC"),
            ("text", "T"),
            ("sum", "N"),
            ("region", "T"),
        ] {
            if backend != "postgres" && matches!(typ, "VEC" | "TSV") {
                continue;
            }
            t.column(field, kw! {dtype:typ})?;
        }
        if !parent.is_empty() {
            t.column(fk, kw! {dtype:"I"})?
                .relation(&format!("app.{parent}.id"), kw! {relation_name:rel})?;
        } else {
            t.column("_id", kw! {dtype:"I"})?;

            if role == "formula" {
                let attrs = if text.contains("#amount") {
                    kw! {select_amount:json!({"table":"app.invoice","columns":"SUM($amount)","where":"$customer_id=#THIS.id"})}
                } else {
                    kw! {}
                };
                t.formula_column("computed", text, attrs)?;
            }
            if role == "where" && text.contains("#THIS.") {
                t.formula_column(
                    "correlated",
                    Value::Null,
                    kw! {select:json!({"table":"app.invoice","columns":"COUNT(*)","where":text})},
                )?;
            }
            for col in ["customer_id", "owner"] {
                t.column(col, kw! {dtype:"I"})?
                    .relation("app.customer.id", kw! {})?;
            }
        }
    }
    let env = QueryEnvironment::application();
    env.update(
        serde_json::json!({"region":"IT","fallback":"FR"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let source = m.finish()?;
    let wire = source
        .to_tytx(
            &asqueel::declaration::registry(),
            genro_bag::genro_tytx::Transport::Json,
        )?
        .cast_str();
    Ok((env.table(&source, "app.customer")?.into_raw_sql(), wire))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let placeholder = regex::Regex::new(r"(?:^|[^:]):([A-Za-z_]\w*)")?;
    let inputs = json!({"minimum":100,"min":0,"q":"test","lang":"simple","target":"[1,2,3]","low":1,"high":200,"prefix":"C%","id":1});
    let data = match std::env::args().nth(1).as_deref() {
        None => include_str!("../tests/parol_cases.tsv").to_owned(),
        Some("--stdin") => std::io::read_to_string(std::io::stdin().lock())?,
        Some(_) => return Err("expected --stdin or no arguments".into()),
    };
    for (i, line) in data.lines().enumerate() {
        let mut cols = line.splitn(3, '\t');
        let role = cols.next().unwrap();
        let kind = cols.next().unwrap();
        let text = cols.next().unwrap();
        eprintln!("probe {} {role} {kind}", i + 1);
        let (table, wire) = fixture(role, text)?;
        let channel = if text.contains("_a") { "_a" } else { "" };
        let mut opts = match role {
            "formula" => kw! {columns:"$computed"},
            "where" if text.contains("#THIS.") => kw! {columns:"$correlated"},
            "where" if text.contains("#PERIOD") => {
                kw! {columns:"$id",where:text,sqlparams:kw!{period:"2026"}}
            }
            "where" => kw! {columns:"$id",where:text},
            "order_by" => kw! {columns:"$id",order_by:text},
            "group_by" => kw! {columns:"count(*) AS n",group_by:text},
            "having" => kw! {columns:"count(*) AS n",having:text},
            "columns" if text.starts_with("#TS") => {
                kw! {columns:text,where:format!("#TSQUERY{channel}($title_tsv,:q)")}
            }
            "columns" if text.starts_with("#VEC") => {
                kw! {columns:text,where:format!("#VECQUERY{channel}($embedding,:target)")}
            }
            "columns" => kw! {columns:text},
            _ => panic!("Unknown clause {role}"),
        };
        if !opts.iter().any(|(key, _)| *key == "sqlparams") {
            let mut params = json!({});
            for (_, arg) in &opts {
                if let asqueel::QueryArg::Json(Value::String(value)) = arg {
                    for cap in placeholder.captures_iter(value) {
                        params[&cap[1]] = inputs
                            .get(&cap[1])
                            .ok_or("missing fixture binding")?
                            .clone();
                    }
                }
            }
            opts.push(("sqlparams", asqueel::QueryArg::Json(params)));
        }
        let mut result = match table.plan_query(opts.clone()) {
            Ok(plan) => {
                let mut params = json!(plan.params);
                for name in &plan.input_parameters {
                    if params.get(name).is_none() {
                        params[name] = Value::Null;
                    }
                }
                json!({"sql":plan.sql,"params":params,"inputs":plan.input_parameters,"metadata":plan.columns})
            }
            Err(err) => json!({"error":err.to_string()}),
        };
        result["source"] = json!(wire);
        result["options"] = json!({});
        for (k, v) in opts {
            result["options"][k] = match v {
                asqueel::QueryArg::Json(value) => value,
                asqueel::QueryArg::Bindings(values) => json!(values),
            };
        }
        println!("{}", result);
    }
    Ok(())
}
