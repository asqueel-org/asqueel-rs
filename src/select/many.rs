//! Expand a many projection before field discovery; resolve its placeholder in a child SELECT.
use super::inference::{scalar_dtype, Typing};
use super::projection_names::{measure_name, MeasureName};
use super::{SelectContext, SubqueryDefinition};
use crate::{symbol, Error};
use std::{borrow::Cow, collections::BTreeMap};

mod choice;
mod filtered;
pub(super) use choice::SelectedOrder;
pub(super) mod pivot;
mod projected;
pub(super) use projected::ProjectedGroup;
mod recursive;
mod row_source;
mod scalar;
pub(super) use scalar::{ChildProjection, Scalar};
mod syntax;
mod text_slice;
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
        && matches!(columns, [column] if column.typing != Typing::Inferred
            && matches!(column.dtype.as_deref(),Some("I" | "L")))
    {
        format!("CAST(( {sql} ) AS SIGNED)")
    } else {
        format!("( {sql} )")
    }
}

/// The former `sum($net, $tax)` gave two totals. It must not become a text.
/// A formula without a dtype does not prove that the separator is a text.
pub(super) fn check_separator(
    mode: Option<RowMode>,
    columns: &[super::ResultColumn],
) -> Result<(), Error> {
    if !matches!(mode, Some(RowMode::Join)) {
        return Ok(());
    }
    let text = |column: &super::ResultColumn| {
        column.typing != Typing::Assumed
            && column
                .dtype
                .as_deref()
                .is_none_or(|dtype| matches!(dtype, "A" | "C" | "T"))
    };
    match columns.iter().find(|column| column.name == "asq_separator") {
        Some(column) if !text(column) => Err(Error::Relation(
            "The second argument of sum is a text separator. Use one call for each numeric sum"
                .into(),
        )),
        _ => Ok(()),
    }
}

/// The dtype of the one value that a child SELECT gives to its parent row.
pub(super) fn value_dtype(
    mode: Option<RowMode>,
    exists: bool,
    columns: &[super::ResultColumn],
) -> Option<String> {
    match mode {
        Some(RowMode::Join) => Some("T".into()),
        Some(RowMode::Json | RowMode::Xml) => None,
        None if exists => Some("B".into()),
        None => scalar_dtype(columns),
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
    /// The inline `@(...)` that restricts the rows of each measure.
    filter: Option<choice::Choice>,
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

    /// The orders that the result does not use. Raw SQL validates a retained
    /// order in its own scope, so this includes only the others.
    fn inactive_order(
        &self,
        inline: Option<&SelectedOrder>,
        order: Option<&str>,
        rows: bool,
    ) -> Option<String> {
        let compatible = !self.table.raw_sql && !rows;
        let inline = inline
            .filter(|_| order.is_some() || compatible)
            .map(|selected| selected.sql.as_str());
        let orders: Vec<_> = inline
            .into_iter()
            .chain(order.filter(|_| compatible))
            .collect();
        (!orders.is_empty()).then(|| orders.join(", "))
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
                .chain(aggregate.filter.iter().flat_map(choice::Choice::inputs))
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
                filter: aggregate.filter.as_ref(),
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
        let unread = match &aggregate.filter {
            Some(filter) => {
                let active = self.inherited.clone();
                self.filter_rows(owner, base, &mut source, filter, &active, usage)?
            }
            None => None,
        };
        if let Some(bucket) = &bucket {
            source.and_condition(bucket);
        }
        let target = self.table.relation_target(&source.table)?;
        let inactive_order = self.inactive_order(
            unread.as_ref(),
            aggregate.order.as_deref(),
            aggregate.mode.is_some(),
        );
        // The order of the bundle replaces an inline order without a limit.
        let unread = unread.filter(|_| aggregate.order.is_none());
        let definition = SubqueryDefinition {
            pivot: bucket.is_some(),
            columns: aggregate.columns.clone(),
            projection: Some(aggregate.projection.clone()),
            mode: aggregate.mode,
            selected_order: if aggregate.mode.is_some() && aggregate.order.is_none() {
                source.selected_order
            } else {
                aggregate.retained_order.clone().or(unread)
            },
            inactive_order,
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

/// The text of `order_by=` in a bundle, without the quotes of a literal.
fn bundle_order(source: &str, ordering: &Node) -> Result<String, Error> {
    let [key, equals, value] = ordering.children.as_slice() else {
        return Err(Error::Expression(ordering.text(source).into()));
    };
    if key.text(source) != "order_by"
        || equals.text(source) != "="
        || value.kind != Kind::OrderingGroup
    {
        return Err(Error::Expression(ordering.text(source).into()));
    }
    let text = match value.children.as_slice() {
        [literal] if literal.kind == Kind::Quoted => syntax::unquote(literal.text(source))?,
        terms => fragment(source, terms).to_owned(),
    };
    if text.trim().is_empty() {
        return Err(Error::Relation(
            "order_by requires a nonempty ordering".into(),
        ));
    }
    value.interpreted();
    ordering.interpreted();
    Ok(text)
}

/// Keep the path and the aggregate arguments separate from any ordering.
/// The items include the ordering, which is not a measure.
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
    match options {
        [] => (),
        [_, rows] if rows.kind == Kind::Selector => (),
        _ => return Err(invalid()),
    }
    let mut order = None;
    for item in &args.children {
        let [ordering] = item.children.as_slice() else {
            continue;
        };
        if item.kind != Kind::Item || ordering.kind != Kind::Ordering {
            continue;
        }
        if order.is_some() {
            return Err(Error::Relation(
                "Use one order_by= in each aggregate()".into(),
            ));
        }
        order = Some(bundle_order(source, ordering)?);
        item.interpreted();
    }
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
    Projection {
        order_by: Option<String>,
        filter: Option<choice::Choice>,
    },
    SubqueryColumn,
}

fn aggregate_columns<'a>(
    dialect: crate::Dialect,
    path: &'a str,
    source: &str,
    items: &[Node],
    target: MeasureTarget,
) -> Result<Vec<AggregateColumn<'a>>, Error> {
    let mut result = Vec::new();
    let mut pivot = None;
    let filter = match &target {
        MeasureTarget::Projection { filter, .. } => filter.as_ref(),
        MeasureTarget::SubqueryColumn => None,
    };
    let named_path = match filter {
        Some(filter) => format!("{path}{}", filter.suffix),
        None => path.to_owned(),
    };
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
        if node.kind == Kind::Ordering {
            if matches!(target, MeasureTarget::SubqueryColumn) {
                return Err(Error::Relation(
                    "subQueryColumn: put order_by in the query, not in aggr".into(),
                ));
            }
            continue;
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
                    MeasureTarget::Projection { order_by, .. } => order_by.clone(),
                    MeasureTarget::SubqueryColumn => None,
                },
                retained_order: None,
                filter: filter.cloned(),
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
            match measure_name(&named_path, expr, operation) {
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
            "sum" | "avg" | "min" | "max" => {
                if operands.is_empty() {
                    return Err(Error::Relation(format!(
                        "{function_name} requires an expression"
                    )));
                }
                let args = parts(&group.children).collect::<Vec<_>>();
                let separator = match args.as_slice() {
                    [_] => None,
                    [_, separator] if function_name == "sum" => Some(*separator),
                    _ => return Err(Error::Expression(node.text(source).into())),
                };
                if args
                    .iter()
                    .any(|arg| !valid_aggregate_value(source, arg, separator.is_some()))
                {
                    return Err(Error::Relation(
                        "An aggregate argument requires one expression".into(),
                    ));
                }
                let expr = fragment(source, args[0]);
                let value = column_expression(expr);
                // column_expression can add a prefix to the authored text.
                let prefix = value.len() - expr.len();
                if let Some(separator) = separator {
                    // The separator selects a text. NULL gives an empty text.
                    let mut projection = ChildProjection::default();
                    let mut columns = String::from("COALESCE(NULLIF(CAST(");
                    projection.append(args[0], columns.len() + prefix);
                    columns.push_str(&value);
                    columns.push_str(match dialect {
                        crate::Dialect::Mysql => " AS CHAR), ''), '') AS value,",
                        crate::Dialect::Mssql => " AS NVARCHAR(MAX)), ''), '') AS value,",
                        _ => " AS text), ''), '') AS value,",
                    });
                    projection.append(separator, columns.len());
                    columns.push_str(fragment(source, separator));
                    columns.push_str(" AS asq_separator");
                    add(
                        columns,
                        name(expr, "sum")?,
                        Some(RowMode::Join),
                        RetainedProjection::Measure(projection),
                    );
                } else {
                    let mut projection = ChildProjection {
                        aggregate: true,
                        ..Default::default()
                    };
                    projection.append(args[0], function_name.len() + 1 + prefix);
                    add(
                        format!("{}({value})", function_name.to_uppercase()),
                        name(expr, &function_name)?,
                        None,
                        RetainedProjection::Measure(projection),
                    );
                }
            }
            _ => {
                return Err(Error::UnsupportedFeature(format!(
                    "aggregate: {function_name}() is not available in this release"
                )))
            }
        }
        node.interpreted();
        item.interpreted();
    }
    if let Some(spec) = pivot {
        return pivot::expand(source, spec, result);
    }
    if result.is_empty() {
        return Err(Error::Relation(
            "aggregate requires at least one aggregate".into(),
        ));
    }
    Ok(result)
}

pub(super) fn column_aggregate(
    dialect: crate::Dialect,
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
    let mut columns = aggregate_columns(
        dialect,
        path,
        &expression,
        items,
        MeasureTarget::SubqueryColumn,
    )?;
    if columns.len() != 1 {
        return Err(Error::Relation(format!(
            "{path}: subQueryColumn aggr takes one aggregate"
        )));
    }
    let col = columns.pop().unwrap();
    Ok((col.columns, col.mode, col.projection))
}
