//! Port of _legacy_sql.embed_field_parameters and the WHERE part of FieldReferences.
use super::{Kind, SelectContext};
use crate::{Error, Table};
use indexmap::{IndexMap, IndexSet};
use regex::{Captures, Regex};
use serde_json::Value;
use std::sync::LazyLock;

// Python regex \w means Unicode alphanumerics and underscore.
static COLUMN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([^\p{L}\p{N}_]|^)\$([\p{L}\p{N}_]+)").unwrap());
static RELATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([^A-Za-z0-9_]|^)(@[\p{L}\p{N}_][\p{L}\p{N}_.@:]+)").unwrap());
static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$(?:\$|([A-Za-z_][A-Za-z_0-9]*)|\{([A-Za-z_][A-Za-z_0-9]*)\})").unwrap()
});

fn embed_field_parameters(
    sql: &str,
    params: &IndexMap<String, Value>,
    table: &Table,
) -> (String, IndexSet<String>) {
    embed_recognized(sql, params, |value| {
        if let Some(path) = value.strip_prefix('@') {
            let first = path.split('.').next().unwrap_or("");
            table.relations.contains(&table.model.fullname, first)
        } else if let Some(field) = value.strip_prefix('$') {
            table.model.columns.contains_key(field) || table.model.formulas.contains_key(field)
        } else {
            false
        }
    })
}

fn embed_recognized(
    sql: &str,
    params: &IndexMap<String, Value>,
    recognize: impl Fn(&str) -> bool,
) -> (String, IndexSet<String>) {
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
            if pat.is_match(&sql) {
                sql = pat
                    .replace_all(&sql, |m: &Captures<'_>| format!("{value}{}", &m[1]))
                    .into_owned();
                consumed.insert(name.clone());
            }
        }
    }
    (sql, consumed)
}

pub(super) struct WhereClause {
    text: String,
    paths: IndexMap<String, String>,
}

impl WhereClause {
    pub fn discover(
        sql: &str,
        params: &IndexMap<String, Value>,
        context: &mut SelectContext<'_>,
    ) -> Result<Self, Error> {
        let table = context.table;
        let (text, consumed) = if let Kind::Derived(derived) = context.kind {
            // Python _DerivedContext.embed_where_parameters: exposed columns and
            // the heads that have a projected relation.
            embed_recognized(sql, params, |value| {
                if let Some(path) = value.strip_prefix('@') {
                    let head = path.split('.').next().unwrap_or("");
                    derived.relation(table, head).is_ok()
                } else {
                    value.strip_prefix('$').is_some_and(|f| derived.exposes(f))
                }
            })
        } else {
            context.check_many_clause(sql)?;
            embed_field_parameters(sql, params, table)
        };
        for name in consumed {
            context.unused_inputs.remove(&name);
        }
        if !matches!(context.kind, Kind::Derived(_)) {
            context.check_many_clause(&text)?;
        }
        Ok(Self::field_references(&text))
    }

    pub(super) fn field_references(text: &str) -> Self {
        let mut paths = IndexMap::new();
        for m in COLUMN.captures_iter(text) {
            paths
                .entry(m[2].to_owned())
                .or_insert_with(|| format!("${}", &m[2]));
        }
        let mut normalized = text.to_owned();
        for m in RELATION.captures_iter(text) {
            let path = &m[2];
            let alias = path.replace(|ch: char| !ch.is_alphanumeric() && ch != '_', "_");
            paths.insert(alias.clone(), path.into());
            normalized = normalized.replacen(path, &format!("${alias}"), 1);
        }
        Self {
            text: normalized,
            paths,
        }
    }

    pub fn fields(&self) -> impl Iterator<Item = &str> {
        self.paths.values().map(String::as_str)
    }

    pub fn bind(&self, context: &mut SelectContext<'_>) -> Result<(), Error> {
        // SqlBindings.substitute consumes value bindings on the discovered text;
        // embedded names were consumed independently before field discovery.
        for m in crate::sql_parameters::parameter_matches(&self.text, context.table.dialect) {
            context.use_input(&self.text[m.start + 1..m.end])?;
        }
        Ok(())
    }

    pub fn render(&self, context: &SelectContext<'_>) -> Result<String, Error> {
        if !self.text.contains('$') || context.resolved.is_empty() {
            return Ok(self.text.clone());
        }
        // _legacy_sql.template_replace applies conditional blocks before string.Template.
        static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{([^}]*)\}").unwrap());
        static FIELD: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\$([_a-zA-Z@][_a-zA-Z0-9.@]*)").unwrap());
        let text = BLOCK.replace_all(&self.text, |m: &Captures<'_>| {
            let content = &m[1];
            match FIELD.captures(content) {
                Some(field) if self.paths.contains_key(&field[1]) => content.to_owned(),
                _ => String::new(),
            }
        });
        let mut output = String::new();
        let mut pos = 0;
        for m in TEMPLATE.captures_iter(&text) {
            let whole = m.get(0).unwrap();
            output.push_str(&text[pos..whole.start()]);
            if let Some(name) = m.get(1).or_else(|| m.get(2)) {
                let reference = self
                    .paths
                    .get(name.as_str())
                    .ok_or_else(|| Error::Expression(whole.as_str().into()))?;
                output.push_str(&context.field(reference)?.0);
            } else {
                output.push('$');
            }
            pos = whole.end();
        }
        output.push_str(&text[pos..]);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let (text, used) =
                embed_field_parameters(case["where"].as_str().unwrap(), &params, &table);
            assert_eq!(text, case["text"], "{}", case["name"]);
            let mut used = used.into_iter().collect::<Vec<_>>();
            used.sort();
            assert_eq!(serde_json::json!(used), case["used"], "{}", case["name"]);
        }
        Ok(())
    }
}
