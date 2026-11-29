//! Expand a many projection before field discovery; resolve its placeholder in a child SELECT.
use super::{field_reference, SelectContext};
use crate::{ident, symbol, Error};
use std::{borrow::Cow, collections::BTreeMap};

mod join;
mod json;
mod row_source;
use join::Join;

struct ManyCall<'a> {
    path: &'a str,
    args: &'a str,
    order_by: Option<String>,
}

enum AggregateExpr<'a> {
    Join(Join<'a>),
    Json(json::JsonRows<'a>),
    CountRows,
    Field {
        function: &'static str,
        field: String,
    },
}

pub(super) struct AggregateColumn<'a> {
    path: &'a str,
    expression: AggregateExpr<'a>,
    label: String,
}

type Projections<'a> = (Cow<'a, str>, BTreeMap<String, AggregateColumn<'a>>);

// Asqueel call boundaries ignore quoted text and balance nested parentheses.
fn top_level(text: &str, mut depth: i32) -> impl Iterator<Item = (usize, char)> + '_ {
    let mut quote = None;
    text.char_indices().filter(move |&(_, c)| {
        if let Some(delimiter) = quote {
            if c == delimiter {
                quote = None;
            }
            return false;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth == 0
    })
}

pub(super) fn terms(text: &str) -> Vec<&str> {
    let mut terms = Vec::new();
    let mut start = 0;
    for (i, _) in top_level(text, 0).filter(|&(_, c)| c == ',') {
        terms.push(text[start..i].trim());
        start = i + 1;
    }
    terms.push(text[start..].trim());
    terms
}

fn arguments<'a>(text: &'a str, path: &str) -> Result<(&'a str, &'a str), Error> {
    if let Some((i, _)) = top_level(text, 1).find(|&(_, c)| c == ')') {
        return Ok((&text[..i], text[i + 1..].trim()));
    }
    Err(Error::Relation(format!(
        "{path}: missing closing parenthesis"
    )))
}

fn label(text: &str) -> String {
    text.replace(|c: char| !c.is_alphanumeric() && c != '_', "_")
}

fn alias(suffix: &str) -> Result<Option<&str>, Error> {
    if suffix.is_empty() {
        return Ok(None);
    }
    let mut parts = suffix.split_whitespace();
    match (parts.next(), parts.next(), parts.next()) {
        (Some(kw), Some(name), None) if kw.eq_ignore_ascii_case("AS") && symbol(name) => {
            Ok(Some(name))
        }
        _ => Err(Error::Expression(suffix.into())),
    }
}

impl SelectContext<'_> {
    /// Follow model edges without allocating join aliases, like expand_many_operations.
    fn many_call<'s>(
        &self,
        term: &'s str,
        projection: bool,
    ) -> Result<Option<ManyCall<'s>>, Error> {
        let Some((head, text)) = term.split_once('(') else {
            return Ok(None);
        };
        let Some((path, op)) = head.trim_end().rsplit_once('.') else {
            return Ok(None);
        };
        if !path.starts_with('@') || !symbol(op) {
            return Ok(None);
        }
        let mut model = self.root;
        let mut steps = path.split('.').peekable();
        while let Some(segment) = steps.next() {
            let name = segment
                .strip_prefix('@')
                .filter(|s| symbol(s))
                .ok_or_else(|| Error::Expression(path.into()))?;
            let edge = self.table.relations.lookup(&model.fullname, name)?;
            if edge.many {
                if steps.peek().is_some() {
                    return Err(Error::UnsupportedFeature(format!("{path}: a path through the many relation {segment} is not available in this release")));
                }
                let (mut args, mut tail) = arguments(text, path)?;
                let mut order_by = None;
                if op == "order_by" {
                    let invalid =
                        || Error::Relation("order_by requires one quoted query ordering".into());
                    let quoted = args.trim();
                    let quote = quoted
                        .chars()
                        .next()
                        .filter(|q| matches!(q, '\'' | '"'))
                        .ok_or_else(invalid)?;
                    let order = quoted[1..].strip_suffix(quote).ok_or_else(invalid)?;
                    let doubled = format!("{quote}{quote}");
                    if order.replace(&doubled, "").contains(quote) {
                        return Err(invalid());
                    }
                    order_by = Some(order.replace(&doubled, &quote.to_string()));
                    let next = tail
                        .strip_prefix(".aggr")
                        .and_then(|s| s.trim_start().strip_prefix('('))
                        .ok_or_else(|| {
                            Error::UnsupportedFeature("order_by must be followed by aggr".into())
                        })?;
                    (args, tail) = arguments(next, path)?;
                } else if op != "aggr" {
                    return Err(Error::UnsupportedFeature(format!(
                        "{segment}.{op}(...): many_{op} is not available in this release"
                    )));
                }
                if !projection {
                    return Err(Error::UnsupportedFeature(
                        "aggr is currently supported only in projections".into(),
                    ));
                }
                if !tail.is_empty() {
                    return Err(Error::UnsupportedFeature(
                        "aggr must be a standalone projection".into(),
                    ));
                }
                return Ok(Some(ManyCall {
                    path,
                    args,
                    order_by,
                }));
            }
            model = self.table.relation_target(&edge.target.table)?;
        }
        Err(Error::Relation(format!(
            "Unknown column {}.{op}",
            model.fullname
        )))
    }

    pub(super) fn check_many_clause(&self, clause: &str) -> Result<(), Error> {
        // _TreeContext.expand_many_operations scans the full clause before field discovery.
        static CALL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"@[\p{L}\p{N}_]+(?:\.@?[\p{L}\p{N}_]+)*\.[\p{L}\p{N}_]+\s*\(")
                .unwrap()
        });
        for call in CALL.find_iter(clause) {
            self.many_call(&clause[call.start()..], false)?;
        }
        Ok(())
    }

    pub(super) fn expand_many_projections<'s>(
        &self,
        columns: &'s str,
    ) -> Result<Projections<'s>, Error> {
        let mut aggregates = BTreeMap::new();
        if !columns.contains('(') {
            return Ok((Cow::Borrowed(columns), aggregates));
        }
        let mut fields = Vec::new();
        for term in terms(columns) {
            let Some(call) = self.many_call(term, true)? else {
                fields.push(term.to_owned());
                continue;
            };
            for aggregate in aggregate_columns(call)? {
                let mut token = format!("_many_{}", aggregates.len());
                while self.root.columns.contains_key(&token)
                    || self.root.formulas.contains_key(&token)
                {
                    token.insert(0, '_');
                }
                let reference = format!("${token}");
                fields.push(reference.clone());
                aggregates.insert(reference, aggregate);
            }
        }
        Ok((Cow::Owned(fields.join(",")), aggregates))
    }

    fn scalar_subquery(&self, projection: &str, correlation: &str) -> Result<String, Error> {
        Ok(format!(" ( {} ) ", self.render(projection, correlation)?))
    }

    pub(super) fn compile_aggregate(
        &mut self,
        aggregate: &AggregateColumn<'_>,
    ) -> Result<(String, String), Error> {
        let mut owner = self.root;
        let mut base = 0;
        let mut path = Vec::new();
        let mut segments = aggregate.path.split('.').map(|s| &s[1..]);
        let inverse = segments.next_back().expect("validated relation path");
        for segment in segments {
            (owner, base) = self.join(owner, base, segment, &mut path)?;
        }
        let edge = self.table.relations.lookup(&owner.fullname, inverse)?;
        if let Some(key) = edge.custom_condition {
            return Err(Error::UnsupportedFeature(format!(
                "@{inverse}: aggr on a relation with {key}= is not available in this release"
            )));
        }
        let target = self.table.relation_target(&edge.target.table)?;
        let owner_alias = format!("{}{base}", self.alias_prefix);
        let mut child = SelectContext::new(self.table, target, format!("{owner_alias}_t"));
        // SqlBindings.child('s') shares the parent's reserved names and scope counter.
        child.params = std::mem::take(&mut self.params);
        child.formula_scope = self.formula_scope + 1;
        let correlation = format!(
            "\nWHERE (\"{}0\".{}=\"{owner_alias}\".{})",
            child.alias_prefix,
            target.column(&edge.target.column)?,
            owner.column(&edge.origin.column)?
        );
        child.unused_inputs = std::mem::take(&mut self.unused_inputs);
        let sql = match &aggregate.expression {
            AggregateExpr::Join(join) => join.compile(&mut child, correlation)?,
            AggregateExpr::Json(rows) => rows.compile(&mut child, correlation)?,
            AggregateExpr::CountRows => {
                child.scalar_subquery(r#"COUNT(*) AS "COUNT___""#, &correlation)?
            }
            AggregateExpr::Field { function, field } => {
                let (value, name) = child.resolve_field(field)?;
                let alias = ident(&format!("{function}__{name}_"))?;
                child.scalar_subquery(&format!("{function}({value}) AS {alias}"), &correlation)?
            }
        };
        self.params = child.params;
        self.unused_inputs = child.unused_inputs;
        self.formula_scope = child.formula_scope;
        Ok((sql, aggregate.label.clone()))
    }
}

fn aggregate_columns(call: ManyCall<'_>) -> Result<Vec<AggregateColumn<'_>>, Error> {
    let ManyCall {
        path,
        args,
        order_by,
    } = call;
    if args.trim().is_empty() {
        return Err(Error::Relation(
            "aggr requires at least one aggregate".into(),
        ));
    }
    let mut result = Vec::new();
    for call in terms(args) {
        let (function, text) = call
            .split_once('(')
            .ok_or_else(|| Error::Relation("aggr requires aggregate function calls".into()))?;
        let (operands, suffix) = arguments(text, path)?;
        let outer = alias(suffix)?;
        let function_name = function.trim().to_ascii_lowercase();
        let function = match function_name.as_str() {
            "count" => {
                if !operands.trim().is_empty() {
                    return Err(Error::UnsupportedFeature(
                        "aggr: only count() without arguments is supported".into(),
                    ));
                }
                result.push(AggregateColumn {
                    path,
                    expression: AggregateExpr::CountRows,
                    label: outer
                        .map(str::to_owned)
                        .unwrap_or_else(|| label(&format!("{path}_count"))),
                });
                continue;
            }
            "to_json" => {
                let selection = operands.trim();
                let name = outer.map(str::to_owned).unwrap_or_else(|| {
                    if selection.is_empty() {
                        label(&format!("{path}_json"))
                    } else {
                        label(&format!(
                            "{path}_{}_json",
                            selection.strip_prefix('$').unwrap_or(selection)
                        ))
                    }
                });
                result.push(AggregateColumn {
                    path,
                    label: name,
                    expression: AggregateExpr::Json(json::JsonRows {
                        selection,
                        order_by: order_by.clone(),
                    }),
                });
                continue;
            }
            "join" => {
                let join = Join::parse(operands, order_by.as_deref())?;
                let name = outer.map(str::to_owned).unwrap_or_else(|| {
                    label(&format!(
                        "{path}_{}_join",
                        join.source.trim_start_matches('$')
                    ))
                });
                result.push(AggregateColumn {
                    path,
                    expression: AggregateExpr::Join(join),
                    label: name,
                });
                continue;
            }
            "sum" => "SUM",
            "avg" => "AVG",
            "min" => "MIN",
            "max" => "MAX",
            _ => return Err(Error::Expression(call.into())),
        };
        if operands.trim().is_empty() {
            return Err(Error::Relation(format!(
                "{function_name} requires an expression"
            )));
        }
        let operands = terms(operands);
        if outer.is_some() && operands.len() > 1 {
            return Err(Error::Relation(
                "Use AS on each argument of a multiple-column aggregate".into(),
            ));
        }
        for operand in operands {
            let (field, suffix) = operand
                .split_once(char::is_whitespace)
                .unwrap_or((operand, ""));
            let inner = alias(suffix.trim())?;
            if inner.is_some() && outer.is_some() {
                return Err(Error::Relation(
                    "An aggregate argument requires an expression and at most one AS".into(),
                ));
            }
            let output = inner.or(outer).map(str::to_owned).unwrap_or_else(|| {
                label(&format!(
                    "{path}_{}_{function_name}",
                    field.trim_start_matches('$')
                ))
            });
            let field = if symbol(field) && !field.eq_ignore_ascii_case("NULL") {
                format!("${field}")
            } else {
                field.to_owned()
            };
            field_reference(&field)?;
            result.push(AggregateColumn {
                path,
                expression: AggregateExpr::Field { function, field },
                label: output,
            });
        }
    }
    Ok(result)
}
