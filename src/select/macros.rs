//! Expansion shared by SELECT clauses and formula columns.
use super::{SelectContext, TableModel};
use crate::Error;
use regex::Regex;
use std::sync::LazyLock;

impl<'a> SelectContext<'a> {
    /// Bind this scope's owners before compiling the child. Keep the AST
    /// and its original offsets. Rendered parent SQL is never parser input.
    pub(super) fn correlate(
        &mut self,
        child: &mut SelectContext<'_>,
        text: &str,
        default_owner: (&'a TableModel, usize),
        scopes: &[super::subqueries::OwnerScope],
        active: &super::Active<'a>,
    ) -> Result<(), Error> {
        use crate::asql_grammar::{self, Kind, Node};
        if !text.contains("#THIS.") {
            return Ok(());
        }
        fn collect<'n>(nodes: &'n mut [Node], refs: &mut Vec<&'n mut Node>) {
            for n in nodes {
                match n.kind {
                    Kind::Owner => refs.push(n),
                    Kind::Group | Kind::Template | Kind::Macro | Kind::List => {
                        collect(&mut n.children, refs)
                    }
                    _ => (),
                }
            }
        }
        let mut nodes = match child.bound_predicate.take() {
            Some(bound) => bound,
            None => asql_grammar::parse(text, "where")?,
        };
        let mut refs = vec![];
        collect(&mut nodes.children, &mut refs);
        collect(&mut child.bound_condition, &mut refs);
        for n in refs {
            let path = n.text(text)["#THIS.".len()..].trim();
            let (owner, alias) = match scopes.iter().find(|s| s.span.contains(&n.span.start)) {
                Some(scope) => (self.table.relation_target(&scope.table)?, scope.alias),
                None => default_owner,
            };
            n.owner_sql = Some(self.resolve_from(path, owner, alias, active.clone())?);
            child.outer_paths.insert(path.to_owned());
        }
        child.bound_predicate = Some(nodes);
        Ok(())
    }
}

fn env_text(value: &serde_json::Value) -> String {
    use serde_json::Value::*;
    match value {
        Null => std::string::String::new(),
        Bool(true) => "True".into(),
        Bool(false) => "False".into(),
        String(s) => s.clone(),
        Array(items) => items.iter().map(env_text).collect::<Vec<_>>().join(","),
        _ => value.to_string(),
    }
}

pub(super) fn environment_value(
    name: &str,
    fallback: Option<&str>,
    table: &crate::Table,
    snapshot: &crate::policies::Env,
    owner: &TableModel,
    column: &str,
    bindings: &super::SqlBindings,
) -> Result<String, Error> {
    let snapshot = table.environment.literals(snapshot);
    bindings.track_literals(std::iter::once(name.to_owned()).chain(fallback.map(str::to_owned)));
    if let Some(value) = snapshot
        .get(name)
        .or_else(|| fallback.and_then(|k| snapshot.get(k)))
    {
        if value.is_object() {
            return Err(Error::Query("#ENV value is not portable".into()));
        }
        return Ok(format!("'{}'", env_text(value).replace('\'', "''")));
    }
    let target = match fallback {
        Some(t) => table
            .relation_target(t)
            .map_err(|e| Error::Query(format!("#ENV({name},{t}): {e}")))?,
        None => owner,
    };
    let method = format!("env_{name}");
    let value = table.application_value(
        &target.fullname,
        &method,
        Error::Query(format!(
            "{}.{column}: #ENV({name}) finds no environment key '{name}' and no method env_{name}",
            owner.fullname
        )),
    )?;
    value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Query(format!("{method} must return a model expression")))
}

pub(super) fn check(text: &str) -> Result<(), Error> {
    static MACRO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"#[A-Za-z_]\w*").unwrap());
    if !text.contains('#') {
        return Ok(());
    }
    if let Some(m) =
        crate::asql_grammar::code_ranges(text, false).find_map(|r| MACRO.find(&text[r]))
    {
        return Err(match m.as_str() {
            "#ENV" => Error::Query("#ENV is expanded only in a formulaColumn sql_formula".into()),
            name @ ("#BAG" | "#BAGCOLS") => {
                Error::Query(format!("{name} is expanded only in the query columns"))
            }
            name => {
                Error::UnsupportedFeature(format!("macro {name} is not available in this release"))
            }
        });
    }
    Ok(())
}

pub(super) fn concat(
    literal: &str,
    args: Vec<(&str, String)>,
    dialect: crate::Dialect,
) -> Result<String, Error> {
    use std::collections::{BTreeMap, BTreeSet};
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$(?:\{(\w+)\}|(\$))?").unwrap());
    let literal = literal[1..literal.len() - 1].replace("''", "'");
    let mut expressions = BTreeMap::new();
    for (name, value) in args {
        if expressions.insert(name.to_owned(), value).is_some() {
            return Err(Error::Query(format!("#TEMPLATE: duplicate name '{name}'")));
        }
    }
    let mut used = BTreeSet::new();
    let mut parts = Vec::new();
    let mut pos = 0;
    for m in MARK.captures_iter(&literal) {
        let span = m.get(0).unwrap();
        if span.start() > pos {
            parts.push(format!(
                "'{}'",
                literal[pos..span.start()].replace('\'', "''")
            ));
        }
        pos = span.end();
        if let Some(name) = m.get(1) {
            let name = name.as_str();
            let expr = expressions
                .get(name)
                .ok_or_else(|| Error::Query(format!("#TEMPLATE: ${{{name}}} has no argument")))?;
            used.insert(name);
            parts.push(match dialect {
                crate::Dialect::Mysql => format!("COALESCE(CAST(({expr}) AS CHAR), '')"),
                crate::Dialect::Postgres | crate::Dialect::Mssql | crate::Dialect::DuckDb => {
                    expr.clone()
                }
                crate::Dialect::Sqlite => format!("COALESCE(CAST(({expr}) AS TEXT), '')"),
            });
        } else if m.get(2).is_some() {
            parts.push("'$'".to_owned());
        } else {
            return Err(Error::Query("#TEMPLATE: write a literal $ as $$".into()));
        }
    }
    if pos < literal.len() {
        parts.push(format!("'{}'", literal[pos..].replace('\'', "''")));
    }
    let unused = expressions
        .keys()
        .filter(|k| !used.contains(k.as_str()))
        .map(|s| format!("'{s}'"))
        .collect::<Vec<_>>();
    if !unused.is_empty() {
        return Err(Error::Query(format!(
            "#TEMPLATE: unused arguments [{}]",
            unused.join(", ")
        )));
    }
    Ok(match dialect {
        d if d != crate::Dialect::Sqlite && parts.is_empty() => "''".into(),
        crate::Dialect::Mssql if parts.len() == 1 => format!("concat({}, '')", parts[0]),
        crate::Dialect::Postgres
        | crate::Dialect::Mysql
        | crate::Dialect::DuckDb
        | crate::Dialect::Mssql => format!("concat({})", parts.join(", ")),
        crate::Dialect::Sqlite if parts.is_empty() => "('')".into(),
        crate::Dialect::Sqlite => format!("({})", parts.join(" || ")),
    })
}
