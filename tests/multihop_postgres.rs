//! tests/multihop_parity.py supplies the Python plan and the live PostgreSQL fixture.
use asqueel::{kw, Error, Table};
use genro_bag::genro_tytx::{Encoded, Transport};
use genro_bag::Bag;
use postgres::{types::Type, Client, NoTls};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Fixture {
    sqlite: Option<std::path::PathBuf>,
    source: String,
    cases: Vec<Case>,
    invalid: Vec<ModelError>,
}

#[derive(Deserialize)]
struct ModelError {
    name: String,
    source: String,
    kind: String,
    error: String,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    table: String,
    columns: String,
    predicate: Option<String>,
    order_by: String,
    params: Map<String, Value>,
    input_parameters: Option<Vec<String>>,
    prepared_params: Option<BTreeMap<String, Value>>,
    #[serde(flatten)]
    expected: Expected,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Expected {
    Plan { sql: String, rows: Vec<Value> },
    Ordered { joins: usize, rows: Vec<Value> },
    InvalidAggregate { invalid_aggregate: bool },
    Rejected { kind: String, error: String },
}

#[test]
#[ignore = "run tests/multihop_parity.py against a disposable PostgreSQL database"]
fn compare_python_plans_and_native_rows() -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Fixture = serde_json::from_reader(std::fs::File::open(std::env::var(
        "ASQUEEL_RELATION_CASES",
    )?)?)?;
    let registry = asqueel::declaration::registry();
    for invalid in fixture.invalid {
        let model = Bag::from_tytx(
            &registry,
            &Encoded::from(invalid.source.as_str()),
            Transport::Json,
            true,
        )?;
        let Err(err) = Table::from_source(&model, "app.customer") else {
            panic!("accepted invalid model: {}", invalid.name);
        };
        let kind = match err {
            Error::InvalidModel(_) => "SqlModelValidationError",
            Error::Relation(_) => "ValueError",
            _ => panic!("unexpected model error: {err:?}"),
        };
        assert_eq!(kind, invalid.kind, "model error kind for {}", invalid.name);
        assert_eq!(
            err.to_string(),
            invalid.error,
            "model error for {}",
            invalid.name
        );
    }
    let source = Bag::from_tytx(
        &registry,
        &Encoded::from(fixture.source.as_str()),
        Transport::Json,
        true,
    )?;
    let sqlite = fixture.sqlite.map(rusqlite::Connection::open).transpose()?;
    let mut pg = if sqlite.is_none() {
        Some(Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, NoTls)?)
    } else {
        None
    };
    let trace = std::env::var_os("ASQUEEL_PAROL_TRACE").is_some();
    for (index, case) in fixture.cases.into_iter().enumerate() {
        if trace {
            eprintln!("relation-plan {index}");
        }
        let options = || {
            let mut options =
                kw! { columns: case.columns.clone(), order_by: case.order_by.clone() };
            if let Some(predicate) = &case.predicate {
                options.push(("where", predicate.clone().into()));
            }
            if !case.params.is_empty() {
                options.push(("sqlparams", json!(case.params).into()));
            }
            options
        };
        let table = Table::from_source(&source, &case.table)?;
        let table = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
            table.into_raw_sql()
        } else {
            table
        };
        let result = table.plan_query(options());
        let (sql, expected_rows) = match case.expected {
            Expected::Plan { sql, rows } => {
                assert_eq!(
                    result.as_ref().expect(&case.name).sql,
                    sql,
                    "SQL for {}",
                    case.name
                );
                (sql, rows)
            }
            Expected::Ordered { joins, rows } => {
                let plan = result.as_ref().expect(&case.name);
                assert_eq!(
                    plan.sql.matches("LEFT JOIN").count(),
                    joins,
                    "joins for {}",
                    case.name
                );
                (plan.sql.clone(), rows)
            }
            Expected::InvalidAggregate { invalid_aggregate } => {
                assert!(invalid_aggregate);
                let error = result.expect_err(&case.name);
                assert!(
                    matches!(
                        error,
                        Error::Relation(_)
                            | Error::Expression(_)
                            | Error::UnsupportedFeature(_)
                            | Error::Query(_)
                    ),
                    "{}: {error:?}",
                    case.name
                );
                continue;
            }
            Expected::Rejected { kind, error } => {
                let actual = result.expect_err(&case.name);
                let actual_kind = match actual {
                    Error::ManyRelation(_) | Error::UnsupportedFeature(_) => {
                        "UnsupportedFeatureError"
                    }
                    Error::Relation(_) | Error::UnknownColumn(_) => "ValueError",
                    _ => panic!("unexpected error for {}: {actual:?}", case.name),
                };
                assert_eq!(actual_kind, kind, "error kind for {}", case.name);
                assert_eq!(actual.to_string(), error, "error message for {}", case.name);
                continue;
            }
        };
        let plan = result.map_err(|err| format!("plan for {}: {err}", case.name))?;
        if let Some(ref inputs) = case.input_parameters {
            assert_eq!(
                &plan.input_parameters, inputs,
                "consumed inputs for {}",
                case.name
            );
        }
        let params: BTreeMap<_, _> = case.params.clone().into_iter().collect();
        assert_eq!(
            plan.params.into_iter().collect::<BTreeMap<_, _>>(),
            params,
            "plan bindings for {}",
            case.name
        );
        if trace {
            eprintln!("relation-bind {index}");
        }
        let plan = table.query(options())?;
        assert_eq!(plan.sql, sql, "named SQL for {}", case.name);
        assert_eq!(
            plan.params,
            case.prepared_params.unwrap_or(params),
            "prepared bindings for {}",
            case.name
        );
        let mut rows = Vec::new();
        if let Some(connection) = &sqlite {
            use rusqlite::types::Value as SqlValue;
            for row in plan.fetch(connection)? {
                let mut fields = Map::new();
                for (name, v) in row {
                    fields.insert(
                        name,
                        match v {
                            SqlValue::Null => Value::Null,
                            SqlValue::Integer(n) => json!(n),
                            SqlValue::Real(n) => json!(n),
                            SqlValue::Text(s) => json!(s),
                            SqlValue::Blob(_) => return Err("unexpected blob".into()),
                        },
                    );
                }
                rows.push(Value::Object(fields));
            }
        }
        if let Some(client) = pg.as_mut() {
            for row in plan.fetch(client)? {
                let mut fields = Map::new();
                for (i, column) in row.columns().iter().enumerate() {
                    let value = match *column.type_() {
                        Type::JSONB => row.try_get::<_, Value>(i)?,
                        Type::NUMERIC => json!(row
                            .try_get::<_, Option<rust_decimal::Decimal>>(i)?
                            .map(|n| n.to_string())),
                        Type::INT8 => json!(row.try_get::<_, Option<i64>>(i)?),
                        Type::INT4 => json!(row.try_get::<_, Option<i32>>(i)?),
                        Type::TEXT | Type::VARCHAR => json!(row.try_get::<_, Option<String>>(i)?),
                        ref ty => return Err(format!("unexpected fixture type {ty}").into()),
                    };
                    fields.insert(column.name().to_string(), value);
                }
                rows.push(Value::Object(fields));
            }
        }
        assert_eq!(rows, expected_rows, "ordered rows for {}", case.name);
        if trace {
            eprintln!("relation-executed {index}");
        }
    }
    Ok(())
}
