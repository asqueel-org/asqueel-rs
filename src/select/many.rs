//! Expand a many projection before field discovery; resolve its placeholder in a child SELECT.
use super::projection_names::{measure_name, MeasureName};
use super::{SelectContext, SubqueryDefinition};
use crate::{symbol, Error};
use std::{borrow::Cow, collections::BTreeMap};

mod choice;
pub(super) use choice::SelectedOrder;
pub(super) mod pivot;
mod projected;
pub(super) use projected::ProjectedGroup;
mod row_source;
mod scalar;
pub(super) use scalar::{ChildProjection, Scalar};
mod syntax;
use crate::asql_grammar::{self, fragment, parts, Kind, Node};
mod virtual_relation;
pub(super) use row_source::{legacy_rows, CollectionOrder, RowMode};

/// Retain the authored part of a generated projection. SQL wrappers, empty
/// COUNT operands and implicit wildcards have no authored tokens to parse.
#[derive(Clone)]
pub(super) enum RetainedProjection {
    Scalar(ChildProjection),
    Implicit(ChildProjection),
    Measure(ChildProjection),
    Rows(Node),
    Wildcard,
}

/// MySQL promotes an integer picked from a ranked collection to BIGINT.
/// A plain scalar SELECT would otherwise expose the physical INT width.
pub(super) fn member_sql(
    dialect: crate::Dialect,
    columns: &[super::ResultColumn],
    sql: &str,
) -> String {
    if dialect == crate::Dialect::Mysql
        && matches!(columns, [column] if matches!(column.dtype.as_deref(),Some("I" | "L")))
    {
        format!("CAST(( {sql} ) AS SIGNED)")
    } else {
        format!("( {sql} )")
    }
}

impl ChildProjection {
    fn append(&mut self, expr: &[Node], start: usize) {
        let from = expr[0].span.start;
        self.nodes.extend(expr.iter().cloned().map(|mut node| {
            node.relocate(from, start);
            node
        }));
    }
}

#[derive(Clone)]
pub(super) struct AggregateColumn<'a> {
    path: &'a str,
    columns: String,
    mode: Option<RowMode>,
    order: Option<String>,
    retained_order: Option<SelectedOrder>,
    label: String,
    generated: bool,
    bucket: Option<pivot::Bucket>,
    operation: String,
    projection: RetainedProjection,
}

type Projections<'a> = (Cow<'a, str>, BTreeMap<String, AggregateColumn<'a>>);

fn label(name: &str) -> Result<String, Error> {
    if crate::word(name) {
        return Ok(name.to_owned());
    }
    if name.len() > 2 && super::QUOTED_NAME.is_match(name) {
        return Ok(name[1..name.len() - 1].replace("\"\"", "\""));
    }
    Err(Error::Expression(name.into()))
}

impl SelectContext<'_> {
    fn token_reserved(&self, token: &str) -> bool {
        matches!(self.kind,super::Kind::Derived(d) if d.exposes(token))
    }

    pub(super) fn compile_aggregate(
        &mut self,
        aggregate: &AggregateColumn<'_>,
    ) -> Result<(String, String), Error> {
        let bucket = aggregate
            .bucket
            .as_ref()
            .map(|b| b.condition(self.table.dialect));
        let dim = aggregate.bucket.as_ref().map(|b| b.dimension.as_str());
        let usage = self.current.collection(
            aggregate.path,
            &aggregate.operation,
            std::iter::once(aggregate.columns.as_str())
                .chain(aggregate.order.as_deref())
                .chain(dim),
            None,
            dim,
            self.table.dialect,
        );
        let (root, alias, path) = self.many_owner(self.root, 0, aggregate.path)?;
        if let Some((owner, base, rel)) = self.query_relation(root, alias, path)? {
            let read = projected::Consumer {
                columns: &aggregate.columns,
                scalar: None,
                projection: Some(&aggregate.projection),
                spec: None,
                predicate: bucket.as_deref(),
                exists: false,
                mode: aggregate.mode,
                order: aggregate.order.as_deref(),
                retained_order: aggregate.retained_order.as_ref(),
            };
            return Ok((
                self.projected_read(owner, base, rel, read, &self.inherited.clone(), usage)?,
                aggregate.label.clone(),
            ));
        }
        let (owner, base, mut source) =
            self.many_source(path, root, alias, &self.inherited.clone())?;
        self.slice(owner, base, &mut source, &self.inherited.clone(), usage)?;
        if let Some(bucket) = &bucket {
            source.and_condition(bucket);
        }
        let target = self.table.relation_target(&source.table)?;
        let definition = SubqueryDefinition {
            pivot: bucket.is_some(),
            columns: aggregate.columns.clone(),
            projection: Some(aggregate.projection.clone()),
            mode: aggregate.mode,
            selected_order: if aggregate.mode.is_some() && aggregate.order.is_none() {
                source.selected_order
            } else {
                aggregate.retained_order.clone()
            },
            order: aggregate.mode.and_then(|_| {
                aggregate
                    .order
                    .clone()
                    .or(source.order)
                    .or_else(|| target.order_by.clone())
            }),
            ..source
        };
        let sql = self.subquery(
            owner,
            base,
            &definition,
            &self.bindings.clone(),
            &self.inherited.clone(),
            None,
        )?;
        Ok((sql, aggregate.label.clone()))
    }
}

fn column_expression(text: &str) -> String {
    if symbol(text) && !text.eq_ignore_ascii_case("NULL") {
        format!("${text}")
    } else {
        text.to_owned()
    }
}

/// Keep the path and the aggregate arguments separate from any quoted
/// ordering. Only the ordering literal is itself a new expression.
fn bundle_args<'a, 'n>(
    source: &'a str,
    bundle: &'n Node,
) -> Result<(&'a str, Option<String>, &'n [Node]), Error> {
    let invalid = || Error::Expression(bundle.text(source).into());
    let [path, options @ .., name, args] = bundle.children.as_slice() else {
        return Err(invalid());
    };
    if bundle.kind != Kind::Bundle
        || path.kind != Kind::Path
        || name.kind != Kind::BundleName
        || name.text(source) != ".aggregate"
        || args.kind != Kind::Group
    {
        return Err(invalid());
    }
    let order = match options {
        [] => None,
        [order] if order.kind == Kind::Ordering => {
            let [op, group] = order.children.as_slice() else {
                return Err(invalid());
            };
            let [literal] = group.children.as_slice() else {
                return Err(invalid());
            };
            if op.text(source) != ".order_by"
                || group.kind != Kind::Group
                || literal.kind != Kind::OrderingGroup
            {
                return Err(invalid());
            }
            let text = syntax::unquote(literal.text(source))?;
            literal.interpreted();
            order.interpreted();
            Some(text)
        }
        _ => return Err(invalid()),
    };
    let path = path.path_text(source)?;
    name.interpreted();
    Ok((path, order, &args.children))
}

// Inspect only the leading aggregate modifier and its operand. A nested
// function owns its own modifiers, and an infix * is multiplication.
fn valid_aggregate_value(source: &str, nodes: &[Node], distinct: bool) -> bool {
    let modifier = |n: &Node| {
        let text = n.text(source);
        text.eq_ignore_ascii_case("DISTINCT") || text.eq_ignore_ascii_case("ALL")
    };
    let value = match nodes {
        [first, rest @ ..] if !distinct && modifier(first) => rest,
        _ => nodes,
    };
    matches!(value, [first, ..] if !modifier(first) && first.text(source) != "*")
}

enum MeasureTarget {
    Projection { order_by: Option<String> },
    SubqueryColumn,
}

fn aggregate_columns<'a>(
    path: &'a str,
    source: &str,
    items: &[Node],
    target: MeasureTarget,
) -> Result<Vec<AggregateColumn<'a>>, Error> {
    let mut result = Vec::new();
    let mut pivot = None;
    for entry in parts(items) {
        let [item] = entry else {
            return Err(Error::Expression(fragment(source, entry).into()));
        };
        let [node] = item.children.as_slice() else {
            return Err(Error::Expression(item.text(source).into()));
        };
        if item.kind != Kind::Item {
            return Err(Error::Expression(item.text(source).into()));
        }
        if node.kind == Kind::Pivot {
            // A pivot is a projection expansion, never a scalar column
            // definition. Even a single bucket would otherwise lose its filter.
            if matches!(target, MeasureTarget::SubqueryColumn) {
                return Err(Error::Relation(
                    "aggregate requires aggregate function calls".into(),
                ));
            }
            if pivot.replace(node).is_some() {
                return Err(Error::Relation(
                    "Use one pivot=(dimension, [values]) per aggregate()".into(),
                ));
            }
            item.interpreted();
            continue;
        }
        let [function, group, suffix @ ..] = node.children.as_slice() else {
            return Err(Error::Relation(
                "aggregate requires aggregate function calls".into(),
            ));
        };
        if node.kind != Kind::Measure || group.kind != Kind::Group {
            return Err(Error::Expression(node.text(source).into()));
        }
        let operator = function;
        let function = operator.text(source);
        let operands = group.args(source);
        let outer = match suffix {
            [] => None,
            [keyword, name] if keyword.kind == Kind::Alias => Some(label(name.text(source))?),
            _ => return Err(Error::Expression(fragment(source, suffix).into())),
        };
        let function_name = function.trim().to_ascii_lowercase();
        let mut add = |columns: String,
                       (label, generated): (String, bool),
                       mode: Option<RowMode>,
                       projection| {
            result.push(AggregateColumn {
                path,
                columns,
                label,
                generated,
                bucket: None,
                operation: function_name.clone(),
                projection,
                mode,
                order: match &target {
                    MeasureTarget::Projection { order_by } => order_by.clone(),
                    MeasureTarget::SubqueryColumn => None,
                },
                retained_order: None,
            });
        };
        // Python measure_name gives the default; an outer AS replaces it.
        let name = |expr: &str, operation: &str| -> Result<(String, bool), Error> {
            if let Some(outer) = &outer {
                return Ok((outer.to_owned(), false));
            }
            if matches!(target, MeasureTarget::SubqueryColumn) {
                // The model supplies the output name, including for expressions.
                return Ok((path.to_owned(), false));
            }
            match measure_name(path, expr, operation) {
                MeasureName::Name(name) => Ok((name, true)),
                MeasureName::RequiresAlias => Err(Error::Query(
                    "A relation aggregate with a computed argument requires an explicit AS alias"
                        .into(),
                )),
            }
        };
        let operands = operands.trim();
        match function_name.as_str() {
            "count" => {
                if !operands.is_empty() {
                    return Err(Error::UnsupportedFeature(
                        "aggregate: only count() without arguments is supported".into(),
                    ));
                }
                add(
                    "COUNT(*)".into(),
                    name("", "count")?,
                    None,
                    RetainedProjection::Measure(ChildProjection::default()),
                );
            }
            "to_json" | "to_xml" => add(
                if operands.is_empty() { "*" } else { operands }.into(),
                name(operands, &function_name[3..])?,
                Some(if function_name == "to_json" {
                    RowMode::Json
                } else {
                    RowMode::Xml
                }),
                match group.children.as_slice() {
                    [] if operands.is_empty() => RetainedProjection::Wildcard,
                    [clause] if clause.kind == Kind::Columns => {
                        let mut rows = clause.clone();
                        let start = group.body.end - source[group.body.clone()].trim_start().len();
                        rows.relocate(start, 0);
                        RetainedProjection::Rows(rows)
                    }
                    _ => return Err(Error::Expression(group.text(source).into())),
                },
            ),
            "join" | "sum" | "avg" | "min" | "max" => {
                if operands.is_empty() {
                    return Err(Error::Relation(format!(
                        "{function_name} requires an expression"
                    )));
                }
                if function_name == "join" {
                    let args = parts(&group.children).collect::<Vec<_>>();
                    if !(2..=3).contains(&args.len()) || args.iter().any(|arg| arg.is_empty()) {
                        return Err(Error::Relation(
                            "join requires an expression, separator and optional placeholder"
                                .into(),
                        ));
                    }
                    let mut projection = ChildProjection::default();
                    let expr = fragment(source, args[0]);
                    let value = column_expression(expr);
                    let mut columns = String::from("COALESCE(NULLIF(CAST(");
                    projection.append(args[0], columns.len() + value.len() - expr.len());
                    columns.push_str(&value);
                    columns.push_str(" AS text), ''), ");
                    if let Some(placeholder) = args.get(2) {
                        projection.append(placeholder, columns.len());
                        columns.push_str(fragment(source, placeholder));
                    } else {
                        columns.push_str("''");
                    }
                    columns.push_str(") AS value,");
                    projection.append(args[1], columns.len());
                    columns.push_str(fragment(source, args[1]));
                    columns.push_str(" AS separator");
                    add(
                        columns,
                        name(expr, "join")?,
                        Some(RowMode::Join),
                        RetainedProjection::Measure(projection),
                    );
                    node.interpreted();
                    item.interpreted();
                    continue;
                }
                if outer.is_some() && parts(&group.children).count() > 1 {
                    return Err(Error::Relation(
                        "Use AS on each argument of a multiple-column aggregate".into(),
                    ));
                }
                for part in parts(&group.children) {
                    let [value] = part else {
                        return Err(Error::Expression(fragment(source, part).into()));
                    };
                    if value.kind != Kind::Value {
                        return Err(Error::Expression(value.text(source).into()));
                    }
                    let operand = value.children.as_slice();
                    let (nodes, inner) = match operand {
                        [expr @ .., keyword, name] if keyword.kind == Kind::Alias => {
                            (expr, Some(name.text(source)))
                        }
                        _ => (operand, None),
                    };
                    let expr = fragment(source, nodes);
                    if !valid_aggregate_value(source, nodes, false)
                        || (inner.is_some() && outer.is_some())
                    {
                        return Err(Error::Relation(
                            "An aggregate argument requires an expression and at most one AS"
                                .into(),
                        ));
                    }
                    let output = match inner {
                        Some(inner) => (label(inner)?, false),
                        None => name(expr, &function_name)?,
                    };
                    let column = column_expression(expr);
                    let mut projection = ChildProjection {
                        aggregate: true,
                        ..Default::default()
                    };
                    projection.append(nodes, function_name.len() + 1 + column.len() - expr.len());
                    add(
                        format!("{}({column})", function_name.to_uppercase()),
                        output,
                        None,
                        RetainedProjection::Measure(projection),
                    );
                    value.interpreted();
                }
            }
            _ => {
                return Err(Error::UnsupportedFeature(format!(
                    "aggregate: {function_name}() is not available in this release"
                )))
            }
        }
        if operator.kind == Kind::Numeric {
            operator.interpreted();
        }
        node.interpreted();
        item.interpreted();
    }
    if let Some(spec) = pivot {
        return pivot::expand(source, spec, result);
    }
    Ok(result)
}

pub(super) fn column_aggregate(
    path: &str,
    args: &str,
) -> Result<(String, Option<RowMode>, RetainedProjection), Error> {
    let expression = format!("@source.aggregate({args})");
    let nodes = asql_grammar::parse(&expression, "columns")?;
    let [projection] = nodes.children.as_slice() else {
        return Err(Error::Expression(args.into()));
    };
    let [bundle] = projection.children.as_slice() else {
        return Err(Error::Expression(args.into()));
    };
    let (_, _, items) = bundle_args(&expression, bundle)?;
    let mut columns = aggregate_columns(path, &expression, items, MeasureTarget::SubqueryColumn)?;
    if columns.len() != 1 {
        return Err(Error::Relation(format!(
            "{path}: subQueryColumn aggr takes one aggregate"
        )));
    }
    let col = columns.pop().unwrap();
    Ok((col.columns, col.mode, col.projection))
}
