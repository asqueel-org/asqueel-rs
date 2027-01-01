//! Positive observations made while resolving each reference. Unknown SQL
//! remains opaque. These descriptors never rewrite the statement.
use super::{
    legacy::{FieldReferences, COLFINDER, RELFINDER},
    TableModel,
};
use crate::{sql_parameters::parameter_matches, Dialect};
use indexmap::IndexSet;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SelectDependencies {
    pub source: String,
    pub clauses: Vec<Clause>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub distinct: bool,
    pub locked: bool,
    pub inputs: Vec<Self>,
    pub outer_paths: Vec<String>,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Clause {
    pub name: String,
    pub references: Vec<Reference>,
    pub parameters: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Reference {
    pub path: String,
    pub fields: Vec<FieldUse>,
    pub many: Vec<ManyUse>,
    pub children: Vec<SelectDependencies>,
    pub parameters: Vec<String>,
    pub opaque: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct FieldUse {
    pub table: String,
    pub alias: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ManyUse {
    pub path: String,
    pub operation: String,
    pub inputs: Vec<String>,
    pub limit_per_owner: Option<u64>,
    pub dimension: Option<String>,
}

fn parameters(text: &str, dialect: Dialect) -> Vec<String> {
    parameter_matches(text, dialect, None)
        .map(|m| text[m.start + 1..m.end].to_owned())
        // The stop of a slice such as `$code[0:3]` is not a parameter.
        .filter(|name| !name.starts_with(|c: char| c.is_ascii_digit()))
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect()
}

impl Reference {
    pub(super) fn field(&mut self, model: &TableModel, alias: String, name: &str) {
        let field = FieldUse {
            table: model.fullname.clone(),
            alias,
            name: name.into(),
        };
        if !self.fields.contains(&field) {
            self.fields.push(field);
        }
    }
    pub(super) fn record_parameters(&mut self, text: &str, dialect: Dialect) {
        for name in parameters(text, dialect) {
            if !self.parameters.contains(&name) {
                self.parameters.push(name);
            }
        }
    }
    pub(super) fn collection<'a>(
        &mut self,
        path: &str,
        operation: &str,
        inputs: impl IntoIterator<Item = &'a str>,
        limit: Option<u64>,
        dimension: Option<&str>,
        dialect: Dialect,
    ) -> usize {
        // Resolving a virtual condition can append more uses before this
        // collection's limit is known. Keep its original slot.
        let index = self.many.len();
        let mut fields = IndexSet::new();
        for input in inputs {
            self.record_parameters(input, dialect);
            for pattern in [&COLFINDER, &RELFINDER] {
                for code in crate::asql_grammar::code_ranges(input, true) {
                    fields.extend(pattern.captures_iter(&input[code]).map(|m| m[2].to_owned()));
                }
            }
        }
        self.many.push(ManyUse {
            path: path.into(),
            operation: operation.into(),
            inputs: fields.into_iter().collect(),
            limit_per_owner: limit,
            dimension: dimension.map(str::to_owned),
        });
        index
    }
}
impl SelectDependencies {
    pub(crate) fn composed(source: &str, inputs: Vec<Self>) -> Self {
        Self {
            source: source.into(),
            inputs,
            kind: "select".into(),
            ..Default::default()
        }
    }
    pub(super) fn clause(
        &mut self,
        name: &str,
        sql: &str,
        refs: &FieldReferences,
        resolved: &BTreeMap<String, Reference>,
        dialect: Dialect,
    ) {
        let paths = crate::asql_grammar::code_ranges(sql, true)
            .flat_map(|code| COLFINDER.captures_iter(&sql[code]))
            .filter_map(|m| refs.paths.get(&m[2]))
            .collect::<IndexSet<_>>();
        let references = paths
            .into_iter()
            .filter_map(|p| resolved.get(p).cloned())
            .collect();
        self.clauses.push(Clause {
            name: name.into(),
            references,
            parameters: parameters(sql, dialect),
        });
    }
}
