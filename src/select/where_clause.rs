//! Port of _legacy_sql.embed_field_parameters.
use super::{Kind, SelectContext};
use crate::{Error, Table};
use indexmap::{IndexMap, IndexSet};
use regex::{Captures, Regex};
use serde_json::Value;

fn embed_field_parameters(
    sql: &str,
    params: &IndexMap<String, Value>,
    table: &Table,
    model: &crate::TableModel,
    lower: impl FnMut(&str) -> Result<String, Error>,
) -> Result<(String, IndexSet<String>), Error> {
    embed_recognized(sql, params, table, lower, |value| {
        if let Some(path) = value.strip_prefix('@') {
            let first = path.split('.').next().unwrap_or("");
            table.relations.contains(&model.fullname, first)
        } else if let Some(field) = value.strip_prefix('$') {
            model.columns.contains_key(field)
                || model
                    .formulas
                    .get(field)
                    .is_some_and(|f| !matches!(f, crate::Formula::Composite(_)))
        } else {
            false
        }
    })
}

fn embed_recognized(
    sql: &str,
    params: &IndexMap<String, Value>,
    table: &Table,
    mut lower: impl FnMut(&str) -> Result<String, Error>,
    recognize: impl Fn(&str) -> bool,
) -> Result<(String, IndexSet<String>), Error> {
    let mut sql = sql.to_owned();
    let mut consumed = IndexSet::new();
    for (name, value) in params {
        let Some(value) = value.as_str() else {
            continue;
        };
        let recognized = recognize(value);
        if recognized {
            let pat =
                Regex::new(&format!(r":{}([^\p{{L}}\p{{N}}_]|$)", regex::escape(name))).unwrap();
            if table.raw_sql {
                // Process one input at a time: an embedded relation expression
                // may itself introduce a placeholder for a later input.
                let mut regions =
                    crate::sql_parameters::field_parameter_regions(&sql, table.dialect)
                        .filter(|region| {
                            let token = &sql[region.clone()];
                            match token.strip_prefix(':') {
                                Some(key) => key == name,
                                None => pat.is_match(token),
                            }
                        })
                        .peekable();
                if regions.peek().is_none() {
                    continue;
                }
                let field = lower(value)?;
                let mut output = String::with_capacity(sql.len());
                let mut end = 0;
                for region in regions {
                    let token = &sql[region.clone()];
                    output.push_str(&sql[end..region.start]);
                    if token.starts_with(':') {
                        output.push_str(&field);
                    } else {
                        output.push_str(
                            &pat.replace_all(token, |m: &Captures<'_>| format!("{field}{}", &m[1])),
                        );
                    }
                    end = region.end;
                }
                output.push_str(&sql[end..]);
                sql = output;
                consumed.insert(name.clone());
            } else if pat.is_match(&sql) {
                let value = lower(value)?;
                sql = pat
                    .replace_all(&sql, |m: &Captures<'_>| format!("{value}{}", &m[1]))
                    .into_owned();
                consumed.insert(name.clone());
            }
        }
    }
    Ok((sql, consumed))
}

impl SelectContext<'_> {
    /// Python _TreeContext.embed_where_parameters and
    /// _DerivedContext.embed_where_parameters.
    pub(super) fn embed_where_parameters(
        &self,
        sql: &str,
        lower: impl FnMut(&str) -> Result<String, Error>,
    ) -> Result<(String, IndexSet<String>), Error> {
        let table = self.table;
        let embed_values = self.bindings.scope().embed_values.clone();
        if let Kind::Derived(derived) = self.kind {
            // The exposed columns and the heads that have a projected relation.
            return embed_recognized(sql, &embed_values, table, lower, |value| {
                if let Some(path) = value.strip_prefix('@') {
                    let head = path.split('.').next().unwrap_or("");
                    derived.relation(table, head).is_ok()
                } else {
                    value.strip_prefix('$').is_some_and(|f| derived.exposes(f))
                }
            });
        }
        embed_field_parameters(sql, &embed_values, table, self.root, lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_embedding_tracks_only_visible_parameters() {
        use crate::Dialect::*;
        let mut table = Table::from_source(
            &crate::asqueel!(
                db {
                    implementation: "sqlite"
                }[packages[package { name: "app" }[table {
                    name: "t",
                    pkey: "id"
                }[column { name: "id" }]]]]
            )
            .unwrap(),
            "app.t",
        )
        .unwrap()
        .into_raw_sql();
        let params = IndexMap::from([("p".to_owned(), Value::String("$id".into()))]);
        for (dialect, protected) in [
            (Postgres, r#""a"" :p" /* :p /* :p */ :p */ 1::p -- :p"#),
            (Postgres, "$tag$:p$tag$ $$:p$$"),
            (DuckDb, r#""x:p" 2::p"#),
            (Sqlite, "[x:p] `:p` /* :p */"),
            (Mysql, "`:p` # :p"),
            (Mssql, "[x]]:p] /* :p */"),
        ] {
            table.dialect = dialect;
            let mut calls = 0;
            let mut lower = |value: &str| {
                calls += 1;
                Ok(value.to_owned())
            };
            let (out, used) =
                embed_recognized(protected, &params, &table, &mut lower, |_| true).unwrap();
            assert_eq!(out, protected);
            assert!(used.is_empty());
            let text = format!(":p = :p AND ':p' <> :p2 AND {protected}");
            let (out, used) =
                embed_recognized(&text, &params, &table, &mut lower, |_| true).unwrap();
            assert_eq!(out, format!("$id = $id AND '$id' <> :p2 AND {protected}"));
            assert_eq!(used.into_iter().collect::<Vec<_>>(), ["p"]);
            assert_eq!(calls, 1);
        }
    }

    // The cross-language runner supplies the canonical vectors from the Python checkout.
    #[test]
    #[ignore = "run with tests/where_parity.py"]
    fn python_embed_oracle() -> Result<(), Box<dyn std::error::Error>> {
        let source = crate::asqueel!(db { implementation: "sqlite" } [packages [
            package { name: "app" } [table { name: "sample", pkey: "id" } [
                column { name: "id" }, column { name: "total" },
                formulaColumn { name: "double_total", sql_formula: "$total * 2" },
                column { name: "customer_id" } [relation { related_column: "app.sample.id" }]
            ]]
        ]])?;
        let table = Table::from_source(&source, "app.sample")?;
        let oracle: Value =
            serde_json::from_reader(std::fs::File::open(std::env::var("ASQUEEL_EMBED_ORACLE")?)?)?;
        for case in oracle.as_array().unwrap() {
            let params = case["params"]
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .collect();
            let (text, used) = embed_field_parameters(
                case["where"].as_str().unwrap(),
                &params,
                &table,
                &table.model,
                |v| Ok(v.to_owned()),
            )?;
            assert_eq!(text, case["text"], "{}", case["name"]);
            let mut used = used.into_iter().collect::<Vec<_>>();
            used.sort();
            assert_eq!(serde_json::json!(used), case["used"], "{}", case["name"]);
        }
        Ok(())
    }
}
