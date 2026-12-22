//! Test bridge for the sibling Python fixtures. One JSON request per line.
//! Only Rust constructs SQL. The caller supplies the model and DB-API driver.
use asqueel::Error;
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag,
};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

fn compile(request: Value, cache: &mut Vec<asqueel::CompiledQuery>) -> Result<Value, Error> {
    if let Some(id) = request["rebind"].as_u64() {
        let values = serde_json::from_value(request["values"].clone())
            .map_err(|e| Error::Query(e.to_string()))?;
        let statement = cache[id as usize].rebind(&values)?;
        return Ok(json!({"sql":statement.sql,"params":statement.params}));
    }
    let source = Bag::from_tytx(
        &asqueel::declaration::registry(),
        &Encoded::from(request["source"].as_str().unwrap()),
        Transport::Json,
        true,
    )
    .map_err(|e| Error::InvalidModel(e.to_string()))?;
    let application: asqueel::ApplicationInputs =
        serde_json::from_value(request["application"].clone())
            .map_err(|e| Error::InvalidModel(e.to_string()))?;
    let mut tables = std::collections::BTreeMap::new();
    let env = asqueel::QueryEnvironment::application();
    env.update(request["environment"].as_object().unwrap().clone());
    let nodes = request["nodes"].as_array().unwrap();
    for node in nodes {
        let name = node["table"].as_str().unwrap();
        if !tables.contains_key(name) {
            tables.insert(
                name,
                env.table(&source, name)?
                    .with_application_inputs(application.clone())?
                    .into_raw_sql(),
            );
        }
    }
    let mut queries: Vec<asqueel::SqlQuery> = vec![];
    for node in nodes {
        let table = &tables[node["table"].as_str().unwrap()];
        let mut opts = Vec::new();
        const NAMES: &[&str] = &[
            "mode",
            "candidates",
            "field",
            "snippet",
            "rank",
            "condition",
            "language",
            "columns",
            "where",
            "sqlparams",
            "order_by",
            "group_by",
            "having",
            "limit",
            "offset",
            "distinct",
            "for_update",
            "ignore_partition",
            "exclude_logical_deleted",
            "exclude_draft",
            "bagFields",
            "addPkeyColumn",
        ];
        for (name, value) in node["options"].as_object().unwrap() {
            let key = NAMES
                .iter()
                .copied()
                .find(|k| *k == name)
                .ok_or_else(|| Error::Query(format!("Unsupported fixture option {name}")))?;
            opts.push((key, value.clone().into()));
        }
        let query = if let Some(action) = node["search"].as_str() {
            let field = || {
                node["field"]
                    .as_str()
                    .ok_or_else(|| Error::Query("Expected search field".into()))
            };
            let vector = node["vector"].clone();
            let text = node["text"].clone();
            match action {
                "text" => table.ts_query(text, opts)?,
                "vector" => table.vector_query(field()?, vector, opts)?,
                "hybrid" => table.hybrid_query(
                    text,
                    field()?,
                    (!vector.is_null()).then_some(vector),
                    opts,
                )?,
                _ => return Err(Error::Query(format!("Unsupported search {action}"))),
            }
        } else if let Some(op) = node["op"].as_str() {
            let left = queries[node["left"].as_u64().unwrap() as usize].clone();
            let right = queries[node["right"].as_u64().unwrap() as usize].clone();
            match op {
                "UNION" => left.union(right)?,
                "UNION ALL" => left.union_all(right)?,
                "EXCEPT" => left.except(right)?,
                "INTERSECT" => left.intersect(right)?,
                _ => return Err(Error::Composition(op.into())),
            }
        } else if let Some(i) = node["source"].as_u64() {
            let base = &queries[i as usize];
            if let Some(cte) = node["cte"].as_array() {
                base.cte(cte[0].as_str().unwrap(), cte[1].as_bool())?
            } else {
                base.query(opts)
            }
        } else {
            table.sql_query(opts)
        };
        queries.push(query);
    }
    let query = queries.last().unwrap();
    if request["validate"] == true {
        return Ok(json!({"valid":true}));
    }
    if request["key_plan"] == true {
        let plan = query.plan()?;
        return Ok(
            json!({"sql":plan.sql,"params":plan.params,"environment_keys":plan.environment_keys,"local_parameters":plan.local_parameters()}),
        );
    }
    let count = request["count"] == true;
    let (columns, environment, statement) = if count {
        (json!([]), json!([]), query.count()?)
    } else {
        let plan = query.plan()?;
        (
            json!(plan.columns),
            json!(plan.environment_keys),
            query.compiled()?,
        )
    };
    let id = cache.len();
    cache.push(statement);
    let statement = &cache[id];
    Ok(
        json!({"for_update":statement.for_update(),"lock_target":statement.lock_target(),"dependencies":statement.dependencies,"id":id,"targets":statement.parameter_targets,"bags":statement.evaluate_bag_columns,"sql":statement.sql,"params":statement.params,"columns":columns,
        "input_parameters":statement.input_parameters,"environment_keys":environment,"value_parameters":statement.value_parameters,
        "collection_parameters":statement.collection_parameters,"missing_parameters":statement.missing_parameters}),
    )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cache = Vec::new();
    for line in io::stdin().lock().lines() {
        let request = serde_json::from_str(&line?)?;
        let response = match compile(request, &mut cache) {
            Ok(v) => v,
            Err(Error::MissingModelInput {
                table,
                method,
                reason,
            }) => {
                let message = match reason.as_ref() {
                    Error::Query(s) => s.clone(),
                    other => other.to_string(),
                };
                json!({"required":[table,method],"message":message,"unsupported":matches!(*reason,Error::UnsupportedFeature(_))})
            }
            Err(Error::Query(msg)) => json!({"error":msg}),
            Err(err) => {
                json!({"error":err.to_string(),"unsupported":matches!(err,Error::UnsupportedFeature(_)|Error::ManyRelation(_))})
            }
        };
        println!("{response}");
        io::stdout().flush()?;
    }
    Ok(())
}
