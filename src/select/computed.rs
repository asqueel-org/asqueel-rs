//! Plan application projections from Parol nodes. Only SQL dependencies reach the database.
use super::{Error, ResultColumn, TableModel};
use crate::asql_grammar::{self, Kind};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Step {
    pub field: String,
    pub method: String,
    pub outputs: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub hidden: Vec<String>,
}
#[derive(Clone)]
pub(crate) struct Definition {
    pub method: String,
    pub inputs: Vec<String>,
}

fn reject_expression(text: &str, aliases: &BTreeMap<&str, &str>) -> Result<(), Error> {
    for range in asql_grammar::code_ranges(text, false) {
        for word in text[range].split(|c: char| !c.is_alphanumeric() && c != '_') {
            if aliases.contains_key(word) {
                return Err(Error::UnsupportedFeature(format!(
                    "computedColumn {word} cannot be used in a cached SQL expression"
                )));
            }
        }
    }
    Ok(())
}

impl Plan {
    fn visit(
        &mut self,
        model: &TableModel,
        name: &str,
        public: &BTreeMap<String, String>,
        stack: &mut BTreeSet<String>,
        grouped: bool,
    ) -> Result<(), Error> {
        if self.steps.iter().any(|s| s.field == name) {
            return Ok(());
        }
        if !stack.insert(name.to_owned()) {
            return Err(Error::Query(format!(
                "Circular computedColumn dependency: {name}"
            )));
        }
        let def = &model.computed[name];
        for input in &def.inputs {
            if public.get(input).is_some_and(|source| source != input) {
                return Err(Error::Query(format!(
                    "Alias hides computedColumn dependency {input} of {name}"
                )));
            }
            if model.computed.contains_key(input) {
                self.visit(model, input, public, stack, grouped)?;
            } else if !public.contains_key(input) && !self.hidden.contains(input) {
                if grouped {
                    return Err(Error::Query(format!("Missing dependency {input} of computedColumn {name} in DISTINCT or GROUP BY")));
                }
                self.hidden.push(input.clone());
            }
        }
        stack.remove(name);
        self.steps.push(Step {
            field: name.to_owned(),
            method: def.method.clone(),
            outputs: Vec::new(),
        });
        Ok(())
    }

    pub(super) fn project(
        model: &TableModel,
        text: &str,
        grouped: bool,
        star: &[String],
        cached: Option<&Self>,
        clauses: [(&str, Option<&str>); 4],
    ) -> Result<Option<(String, Self)>, Error> {
        let mut aliases = BTreeMap::new();
        if let Some(plan) = cached {
            for step in &plan.steps {
                if !model.computed.contains_key(&step.field) {
                    return Err(Error::Query(format!(
                        "Recreate cache for computedColumn {}",
                        step.field
                    )));
                }
                for name in &step.outputs {
                    aliases.insert(name.as_str(), step.field.as_str());
                }
            }
        }
        let resolves = |key: &str| {
            if cached.is_some() {
                aliases.contains_key(key)
            } else {
                model.computed.contains_key(key)
            }
        };
        if model.computed.is_empty() {
            return Ok(None);
        }
        let expanded;
        let text = if cached.is_some() && text.trim() == "*" {
            expanded = star
                .iter()
                .map(|n| format!("${n}"))
                .collect::<Vec<_>>()
                .join(",");
            expanded.as_str()
        } else {
            text
        };
        let tree = asql_grammar::parse(text, "columns")?;
        let mut public = BTreeMap::new();
        let mut requests: Vec<(&str, &str)> = Vec::new();
        let mut rewritten = Vec::new();
        for p in tree.children.iter().filter(|n| n.kind == Kind::Projection) {
            let (expr, label) = match p.children.as_slice() {
                [expr @ .., kw, label] if kw.kind == Kind::Alias => {
                    (expr, Some(label.text(text).trim_matches('"')))
                }
                nodes => (nodes, None),
            };
            let field = match expr {
                [n] => n.text(text).strip_prefix('$'),
                _ => None,
            };
            if p.text(text).trim() == "*" {
                for name in star {
                    public.insert(name.clone(), name.clone());
                }
            }
            if cached.is_some() && field.is_none() && label.is_none() {
                reject_expression(p.text(text), &aliases)?;
            }
            if let Some(output) = label.or(field) {
                let key = field.unwrap_or("");
                let source = aliases.get(key).copied().unwrap_or(key);
                if cached.is_some() && field.is_none() {
                    reject_expression(p.text(text), &aliases)?;
                }
                if public.insert(output.into(), source.into()).is_some()
                    && (model.computed.contains_key(source)
                        || requests.iter().any(|(_, o)| *o == output))
                {
                    return Err(Error::Query(format!(
                        "Duplicate computedColumn output {output}"
                    )));
                }
                if resolves(key) {
                    // Preserve the projection position without evaluating application code in SQL.
                    if !crate::symbol(output) {
                        return Err(Error::Identifier);
                    }
                    requests.push((source, output));
                    rewritten.push(format!("0 AS {output}"));
                    continue;
                }
            }
            rewritten.push(p.text(text).to_owned());
        }
        for (role, clause) in clauses {
            if let Some(sql) = clause {
                for range in asql_grammar::code_ranges(sql, false) {
                    let tokens = sql[range].split(|c: char| {
                        !c.is_alphanumeric() && c != '_' && c != '$' && c != ':' && c != '.'
                    });
                    for t in tokens {
                        let key = t.trim_start_matches('$');
                        if ((t.starts_with('$') || cached.is_some()) && resolves(key))
                            || requests.iter().any(|(_, alias)| *alias == key)
                        {
                            return Err(Error::UnsupportedFeature(format!(
                                "computedColumn {key} cannot be used in {role}"
                            )));
                        }
                    }
                }
            }
        }
        if requests.is_empty() {
            return Ok(None);
        }
        let mut plan = Plan::default();
        for (name, output) in requests {
            if public.get(name).is_some_and(|source| source != name) {
                return Err(Error::Query(format!("Alias hides computedColumn {name}")));
            }
            plan.visit(model, name, &public, &mut BTreeSet::new(), grouped)?;
            plan.steps
                .iter_mut()
                .find(|step| step.field == name)
                .unwrap()
                .outputs
                .push(output.into());
        }
        rewritten.extend(plan.hidden.iter().map(|name| format!("${name}")));
        Ok(Some((rewritten.join(","), plan)))
    }

    pub(super) fn attach(self, model: &TableModel, cols: &mut [ResultColumn]) -> Result<(), Error> {
        for step in &self.steps {
            for alias in &step.outputs {
                let col = cols.iter_mut().find(|c| &c.name == alias).ok_or_else(|| {
                    Error::Query(format!(
                        "Name every projection when selecting computedColumn {alias}"
                    ))
                })?;
                col.source = Some(format!("{}.{}", model.fullname, step.field));
                col.dtype = model.virtual_dtypes.get(&step.field).cloned();
                col.ui = model.labels.get(&step.field).cloned().unwrap_or_default();
            }
        }
        cols[0].computed = Some(self);
        Ok(())
    }
}
