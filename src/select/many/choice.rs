use super::super::{
    projection_names::{path_name, value_name},
    TableModel,
};
use crate::asql_grammar::{fragment, parts, Kind, Node};
use crate::{Error, Formula};
#[derive(Clone)]
pub(super) struct OrderTerm {
    pub text: String,
    direction: String,
    nodes: Vec<Node>,
}

#[derive(Clone, Default)]
pub(in crate::select) struct SelectedOrder {
    pub(in crate::select) sql: String,
    pub(super) terms: Vec<Vec<Node>>,
    pub(in crate::select) collection: Option<std::sync::Arc<Node>>,
}

#[derive(Clone, Default)]
pub(super) struct Choice {
    pub condition: String,
    pub condition_nodes: Vec<Node>,
    pub order: Vec<OrderTerm>,
    /// Rows kept for an aggregate. A field always reads one row.
    pub limit: Option<u64>,
    pub suffix: String,
}
pub(super) fn criteria_error() -> Error {
    Error::Relation("Selection requires one or more field expressions".into())
}
fn invalid() -> Error {
    Error::Relation("Invalid or repeated row selection option".into())
}

impl Choice {
    /// The options of `@(...)` before an aggregate. Each matching row remains.
    pub(super) fn from_rows(source: &str, rows: &Node) -> Result<Self, Error> {
        Self::from_options(source, rows, true)
    }

    pub(super) fn from_selector(source: &str, selector: &Node) -> Result<Self, Error> {
        Self::from_options(source, selector, false)
    }

    fn from_options(source: &str, selector: &Node, rows: bool) -> Result<Self, Error> {
        let [operator, group] = selector.children.as_slice() else {
            return Err(criteria_error());
        };
        if selector.kind != Kind::Selector || group.kind != Kind::Group {
            return Err(criteria_error());
        }
        let op = operator.text(source);
        let choice = match (operator.kind, op, group.children.as_slice()) {
            (Kind::SelectorMark, "@", []) => Self::from_nodes(op, source, &[], rows)?,
            (Kind::SelectorMark, "@", [options]) if options.kind == Kind::Options => {
                let selected = Self::from_nodes(op, source, &options.children, rows)?;
                options.interpreted();
                selected
            }
            (Kind::SelectorGroup, "@min" | "@max", [terms]) if terms.kind == Kind::Terms => {
                let selected = Self::from_nodes(op, source, &group.children, false)?;
                operator.interpreted();
                selected
            }
            _ => return Err(criteria_error()),
        };
        selector.interpreted();
        Ok(choice)
    }

    fn from_nodes(op: &str, source: &str, nodes: &[Node], rows: bool) -> Result<Self, Error> {
        let mut choice = Self {
            suffix: if op == "@" {
                "_at".into()
            } else {
                path_name(op)
            },
            ..Default::default()
        };
        let default = if op == "@max" { "DESC" } else { "ASC" };
        if op != "@" {
            choice.order = typed_order(source, nodes, default).map_err(|_| criteria_error())?;
        } else if !nodes.is_empty() {
            let mut keys = std::collections::HashSet::new();
            for (i, group) in parts(nodes).enumerate() {
                let [option] = group else {
                    return Err(invalid());
                };
                if option.kind != Kind::ChoiceOption {
                    return Err(invalid());
                }
                let (key, value) = match option.children.as_slice() {
                    [key, equals, value @ ..]
                        if equals.text(source) == "=" && crate::symbol(key.text(source)) =>
                    {
                        (key.text(source), value)
                    }
                    args if i == 0 => ("condition", args),
                    _ => return Err(invalid()),
                };
                if !keys.insert(key) {
                    return Err(Error::Relation(format!(
                        "Invalid or repeated @() option: {key}"
                    )));
                }
                let quoted = matches!(value,[literal] if literal.kind==Kind::Quoted);
                let text = fragment(source, value);
                let decoded = if quoted {
                    super::syntax::unquote(text)?
                } else {
                    text.to_owned()
                };
                if decoded.trim().is_empty() {
                    return Err(Error::Relation(format!("Empty @() option: {key}")));
                }
                match key {
                    "condition" => {
                        if !quoted {
                            choice.condition_nodes = value.to_vec();
                            for node in &mut choice.condition_nodes {
                                node.relocate(value[0].span.start, 0);
                            }
                        }
                        choice.condition = decoded;
                    }
                    "order_by" if quoted => choice.order = ordering(&decoded, default)?,
                    "order_by" => choice.order = typed_order(source, value, default)?,
                    "limit" if rows => {
                        let limit = decoded.parse::<u64>().ok().filter(|n| *n > 0);
                        choice.limit = Some(limit.ok_or_else(|| {
                            Error::Relation("@() limit requires a positive integer".into())
                        })?);
                    }
                    "limit" if decoded == "1" => (),
                    _ => return Err(invalid()),
                }
                option.interpreted();
            }
        }
        let fields = value_name(&choice.condition);
        if !fields.is_empty() {
            choice.suffix += &format!("_{fields}")
        }
        for term in &choice.order {
            let (expr, dir) = (&term.text, &term.direction);
            choice.suffix += &format!("_{}", value_name(expr));
            if op == "@" || dir != default {
                choice.suffix += &format!("_{}", dir.to_lowercase());
            }
        }
        if let Some(limit) = choice.limit {
            choice.suffix += &format!("_limit_{limit}");
        }
        Ok(choice)
    }
    /// The expressions that contribute fields and parameters.
    pub fn inputs(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.condition.as_str())
            .chain(self.order.iter().map(|term| term.text.as_str()))
    }
    pub fn order_signature(&self) -> Vec<(&str, &str)> {
        self.order
            .iter()
            .map(|t| (t.text.as_str(), t.direction.as_str()))
            .collect()
    }
    pub fn sort(&self, fallback: &[OrderTerm], keys: &[String], grouped: bool) -> SelectedOrder {
        let terms = if self.order.is_empty() {
            fallback
        } else {
            &self.order
        };
        let mut order = SelectedOrder::default();
        for term in terms {
            if !order.sql.is_empty() {
                order.sql.push_str(", ");
            }
            let mut nodes = term.nodes.clone();
            for node in &mut nodes {
                node.relocate(0, order.sql.len());
            }
            order.terms.push(nodes);
            order
                .sql
                .push_str(&format!("{} {} NULLS LAST", term.text, term.direction));
        }
        let dir = if grouped {
            "ASC"
        } else {
            terms.first().map_or("ASC", |term| term.direction.as_str())
        };
        // Generated tie breakers are field references resolved by the child.
        // No authored expression needs to be parsed for them.
        for key in keys {
            let field = format!("${key}");
            if !terms.iter().any(|term| term.text == field) {
                if !order.sql.is_empty() {
                    order.sql.push_str(", ");
                }
                order.sql.push_str(&format!("{field} {dir} NULLS LAST"));
            }
        }
        order
    }
}

pub(super) fn fallback_order(text: Option<&str>) -> Result<Vec<OrderTerm>, Error> {
    text.map(|s| ordering(s, "ASC"))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn keys(model: &TableModel) -> Result<Vec<String>, Error> {
    let pk = model.pkey.as_ref().ok_or_else(invalid)?;
    Ok(match model.formulas.get(pk) {
        Some(Formula::Composite(keys)) => keys.clone(),
        _ => vec![pk.clone()],
    })
}
// A selector may contain SQL functions, but a quoted literal containing a
// dollar sign is not a sortable field. Use the actual reference nodes.
fn typed_order(source: &str, nodes: &[Node], default: &str) -> Result<Vec<OrderTerm>, Error> {
    if let [terms] = nodes {
        if terms.kind == Kind::Terms {
            let order = typed_order(source, &terms.children, default)?;
            terms.interpreted();
            return Ok(order);
        }
    }
    fn has_reference(nodes: &[Node]) -> bool {
        nodes.iter().any(|n| {
            matches!(
                n.kind,
                Kind::Field | Kind::Related | Kind::Choice | Kind::Exists | Kind::Scalar
            ) || has_reference(&n.children)
        })
    }
    parts(nodes)
        .map(|p| {
            let [root] = p else { return Err(invalid()) };
            // Quoted orderings enter through the order_by root. A selector
            // supplies NULLS LAST itself and cannot accept a second policy.
            let term = if root.kind == Kind::Sort {
                let [term] = root.children.as_slice() else {
                    return Err(invalid());
                };
                term
            } else {
                root
            };
            if term.kind != Kind::Term || !has_reference(&term.children) {
                return Err(invalid());
            }
            let (expr, dir) = match term.children.as_slice() {
                [expr @ .., dir] if dir.kind == Kind::Direction => {
                    (expr, dir.text(source).to_ascii_uppercase())
                }
                expr => (expr, default.to_owned()),
            };
            term.interpreted();
            let mut nodes = expr.to_vec();
            for n in &mut nodes {
                n.relocate(expr[0].span.start, 0);
            }
            Ok(OrderTerm {
                text: fragment(source, expr).to_owned(),
                direction: dir,
                nodes,
            })
        })
        .collect()
}
fn ordering(args: &str, default: &str) -> Result<Vec<OrderTerm>, Error> {
    parsed_order(args, default).map(|(terms, _)| terms)
}

pub(super) fn parsed_order(args: &str, default: &str) -> Result<(Vec<OrderTerm>, Node), Error> {
    let nodes = crate::asql_grammar::parse(args, "order_by").map_err(|_| invalid())?;
    let result = typed_order(args, &nodes.children, default)?;
    super::syntax::trace("selector_order", &nodes.children, 0, 0);
    Ok((result, nodes))
}

pub(super) fn single_prefix<'s, 't>(
    table: &'t crate::Table,
    mut model: &'t TableModel,
    source: &'s str,
    path: &Node,
) -> Option<&'s str> {
    for step in path.edges() {
        let name = step.children[1].text(source);
        if model
            .virtual_relations
            .get(name)
            .is_some_and(|r| r.one_one || r.limit.as_ref().and_then(|n| n.as_u64()) == Some(1))
        {
            return Some(&source[path.span.start..step.span.end]);
        }
        let edge = table.relations.lookup(&model.fullname, name).ok()?;
        if edge.many {
            return None;
        }
        model = table.relation_target(&edge.target.table).ok()?;
    }
    None
}

/// Python _choice_edge resolves a subsequent selector or aggregate from
/// the chosen row. Only to-one edges may precede the terminal relation.
pub(super) fn validate_step<'a>(
    table: &'a crate::Table,
    mut model: &'a TableModel,
    source: &str,
    path: &Node,
) -> Result<(), Error> {
    let parts = path.edges();
    let (terminal, prefixes) = parts.split_last().unwrap();
    let edge = terminal.text(source);
    for step in prefixes {
        let prefix = step.text(source);
        let invalid = || {
            Error::UnsupportedFeature(format!(
                "Expected a to-one relation before {edge}: {prefix}"
            ))
        };
        let link = table
            .relations
            .lookup(&model.fullname, step.children[1].text(source))
            .map_err(|_| invalid())?;
        if link.many {
            return Err(invalid());
        }
        model = table.relation_target(&link.target.table)?;
    }
    let name = terminal.children[1].text(source);
    if !table.relations.contains(&model.fullname, name)
        && !model.virtual_relations.contains_key(name)
    {
        return Err(Error::Relation(format!("Unknown relation {edge}")));
    }
    Ok(())
}
