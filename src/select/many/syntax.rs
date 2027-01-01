//! Translate Parol expression nodes into owner-relative scalar reads and
//! aggregate projections. Only the child SELECT resolves the child's fields.
use super::super::{path_name, regexp, subqueries::FormulaSql, TableModel};
use super::{
    aggregate_columns, choice, column_expression, measure_name, scalar::Scalar, MeasureName,
    Projections, SelectContext,
};
use crate::{
    asql_grammar::{self, fragment, parts, Kind, Node},
    Error,
};
use std::collections::{BTreeMap, VecDeque};

fn filter_arg<'s>(s: &'s str, arg: &Node) -> Result<&'s str, Error> {
    let [value] = arg.children.as_slice() else {
        return Err(Error::Expression(arg.text(s).into()));
    };
    let text = match (arg.kind, value.kind) {
        (Kind::Bound, Kind::Simple) => filter_arg(s, value)?,
        (Kind::Simple, Kind::Reference) => value.reference(s)?.text(s),
        (Kind::Bound, Kind::Parameter) => {
            value.interpreted();
            value.text(s)
        }
        // The macro WORD terminal also carries literal bounds such as 0.
        // Consume its grammar span without crediting native SQL as a field.
        (Kind::Simple, Kind::Word | Kind::Native | Kind::Quoted) => value.text(s),
        _ => return Err(Error::Expression(arg.text(s).into())),
    };
    arg.interpreted();
    Ok(text)
}

fn selection(s: &str, n: &Node) -> Result<choice::Choice, Error> {
    let [selector] = n.children.as_slice() else {
        return Err(choice::criteria_error());
    };
    choice::Choice::from_selector(s, selector)
}

/// Two filters on one path need different default names.
fn scalar_name(s: &str, n: &Node, filter: Option<&choice::Choice>) -> Result<MeasureName, Error> {
    let (path, op) = n.head(s)?;
    let suffix = filter.map_or("", |filter| filter.suffix.as_str());
    Ok(measure_name(&format!("{path}{suffix}"), n.args(s), op))
}

/// Keep the entire result subtree for the child. Nested selectors only
/// contribute to the default alias here, before the child resolves names.
fn result<'n>(
    s: &str,
    tail: &'n [Node],
    mut label: String,
    steps: &mut VecDeque<choice::Choice>,
) -> Result<(&'n Node, MeasureName), Error> {
    let invalid = || Error::Relation("Selection requires a result field".into());
    let [dot, output, ..] = tail else {
        return Err(invalid());
    };
    if dot.text(s) != "." || dot.span.end != output.span.start || output.kind != Kind::ChoiceResult
    {
        return Err(invalid());
    }
    let mut current = output;
    let mut depth = 0;
    let name = loop {
        match current.children.as_slice() {
            [n] if n.kind == Kind::Scalar => {
                let filter = super::filtered::options(s, n)?;
                break match scalar_name(s, n, filter.as_ref())? {
                    MeasureName::Name(name) => MeasureName::Name(label + &name),
                    MeasureName::RequiresAlias => MeasureName::RequiresAlias,
                };
            }
            [n, dot, next]
                if n.kind == Kind::Choice
                    && dot.text(s) == "."
                    && dot.span.end == next.span.start
                    && next.kind == Kind::ChoiceResult =>
            {
                label += &path_name(n.head(s)?.0);
                if depth == steps.len() {
                    steps.push_back(selection(s, n)?);
                }
                label += &steps[depth].suffix;
                depth += 1;
                current = next;
            }
            [n] if matches!(n.kind, Kind::Word | Kind::Related) => {
                if n.kind == Kind::Word {
                    label.push('_');
                }
                label += &path_name(n.text(s));
                break MeasureName::Name(label);
            }
            _ => return Err(invalid()),
        }
    };
    if depth != steps.len() {
        return Err(invalid());
    }
    output.interpreted();
    Ok((output, name))
}

fn missing_choice_field() -> Error {
    Error::Relation("@ requires a result field after the call".into())
}

fn scalar(
    s: &str,
    n: &Node,
    tail: &[Node],
    single: Option<&str>,
    steps: &mut VecDeque<choice::Choice>,
) -> Result<(Scalar, usize), Error> {
    let path = n.call_path().path_text(s)?;
    // A named optional row is already a selection. Only @(...).field
    // can supply its options directly. Further calls require another edge.
    if single == Some(path) && (n.kind != Kind::Choice || n.head(s)?.1 != "@") {
        return Err(missing_choice_field());
    }
    let args = n.args(s);
    let mut end = n.span.end;
    let mut spec = None;
    let mut exists_nodes = Vec::new();
    let mut projection = super::ChildProjection::default();
    // A named optional row opens its own SELECT before the remaining
    // call. Keep the suffix tree and already decoded selector criteria.
    if let Some(prefix) = single.filter(|prefix| prefix.len() < path.len()) {
        let start = n.span.start + prefix.len() + 1;
        let suffix = n
            .path_suffix(start)
            .ok_or_else(|| Error::Relation(format!("Invalid selector path: {path}")))?;
        projection.nodes.push(suffix);
        let name = match n.kind {
            Kind::Choice => {
                let selected = match steps.pop_front() {
                    Some(step) => step,
                    None => selection(s, n)?,
                };
                projection.steps = std::mem::take(steps);
                let (output, name) = result(
                    s,
                    tail,
                    format!("{}{}", path_name(path), selected.suffix),
                    &mut projection.steps,
                )?;
                projection.steps.push_front(selected);
                end = output.span.end;
                projection.append(&tail[..2], tail[0].span.start - start);
                name
            }
            Kind::Exists => {
                return Err(Error::UnsupportedFeature(
                    "Unsupported operation after a row choice: exists".into(),
                ))
            }
            Kind::Scalar => {
                let filter = super::filtered::options(s, n)?;
                scalar_name(s, n, filter.as_ref())?
            }
            _ => unreachable!("scalar production"),
        };
        return Ok((
            Scalar {
                projection: super::RetainedProjection::Implicit(projection),
                aggregate_operand: false,
                path: prefix.to_owned(),
                columns: s[start..end].to_owned(),
                predicate: None,
                exists_nodes,
                choice: Some(Default::default()),
                filter: None,
                name,
                origin: Default::default(),
            },
            end,
        ));
    }
    let mut filter = None;
    let (columns, predicate, name) = match n.kind {
        Kind::Exists => {
            if n.children.iter().any(|a| a.kind == Kind::Comma) {
                return Err(Error::Relation(
                    "exists accepts at most one condition".into(),
                ));
            }
            let start = n.body.end - s[n.body.clone()].trim_start().len();
            exists_nodes = n.children.clone();
            for node in &mut exists_nodes {
                node.relocate(start, 0);
            }
            (
                "1".into(),
                Some(args.to_owned()),
                MeasureName::Name(format!("{}_exists", path_name(path))),
            )
        }
        Kind::Choice => {
            let mut selected = match steps.pop_front() {
                Some(step) => step,
                None => selection(s, n)?,
            };
            projection.steps = std::mem::take(steps);
            if single == Some(path) && args.is_empty() {
                selected.suffix.clear();
            }
            let (output, label) = result(
                s,
                tail,
                format!("{}{}", path_name(path), selected.suffix),
                &mut projection.steps,
            )?;
            end = output.span.end;
            spec = Some(selected);
            let field = output.text(s);
            let columns = column_expression(field);
            projection.append(&output.children, columns.len() - field.len());
            (columns, None, label)
        }
        Kind::Scalar => {
            filter = super::filtered::options(s, n)?;
            let Some(call) = n.children.last() else {
                return Err(Error::Expression(n.text(s).into()));
            };
            let [function, group] = call.children.as_slice() else {
                return Err(Error::Expression(call.text(s).into()));
            };
            if call.kind != Kind::ScalarCall || group.kind != Kind::Group {
                return Err(Error::Expression(call.text(s).into()));
            }
            let op = function.text(s);
            let expr = if group.children.is_empty() && op == "count" {
                "*".to_owned()
            } else {
                let [operand] = group.children.as_slice() else {
                    return Err(Error::Expression(group.text(s).into()));
                };
                if operand.kind != Kind::Operand {
                    return Err(Error::Expression(operand.text(s).into()));
                }
                let (distinct, operands) = match operand.children.as_slice() {
                    [flag, rest @ ..] if flag.kind == Kind::Distinct => {
                        flag.interpreted();
                        (true, rest)
                    }
                    nodes => (false, nodes),
                };
                let value = fragment(s, operands);
                if !super::valid_aggregate_value(s, operands, distinct)
                    || operands
                        .iter()
                        .any(|x| x.kind == Kind::Comma || x.text(s).eq_ignore_ascii_case("AS"))
                {
                    return Err(Error::Relation(format!(
                        "{op}() requires one scalar expression"
                    )));
                }
                operand.interpreted();
                let prefix = if distinct { "DISTINCT " } else { "" };
                let column = column_expression(value);
                let start = op.len() + 1 + prefix.len() + column.len() - value.len();
                projection.aggregate = true;
                projection.append(operands, start);
                format!("{prefix}{column}")
            };
            if function.kind == Kind::Numeric {
                function.interpreted();
            }
            call.interpreted();
            (
                format!("{}({expr})", op.to_uppercase()),
                None,
                scalar_name(s, n, filter.as_ref())?,
            )
        }
        _ => unreachable!("scalar production"),
    };
    Ok((
        Scalar {
            projection: super::RetainedProjection::Scalar(projection),
            aggregate_operand: false,
            path: path.to_owned(),
            columns,
            predicate,
            exists_nodes,
            choice: spec,
            filter,
            name,
            origin: Default::default(),
        },
        end,
    ))
}

#[derive(Default)]
struct Scope<'a> {
    formula: Option<(&'a str, &'a super::super::SqlBindings)>,
    keys: Option<&'a mut std::collections::BTreeSet<String>>,
    periods: BTreeMap<String, (Option<String>, Option<String>)>,
    join: bool,
    steps: VecDeque<choice::Choice>,
    aggregate_operand: bool,
    slots: FormulaSql,
    /// The clause that a slice diagnostic names.
    clause: &'static str,
}
impl SelectContext<'_> {
    fn lower_nodes(
        &self,
        s: &str,
        nodes: &[Node],
        model: &TableModel,
        calls: &mut BTreeMap<String, Scalar>,
        edits: &mut Vec<(std::ops::Range<usize>, String)>,
        scope: &mut Scope,
    ) -> Result<(), Error> {
        let mut cursor = 0;
        let slices = self.slice_operands(s, nodes, scope.clause)?;
        for (i, n) in nodes.iter().enumerate() {
            if n.span.start < cursor {
                continue;
            }
            if let Some(operand) = slices.iter().find(|o| o.base.start == i) {
                let base = &nodes[operand.base.clone()];
                let suffix = &nodes[operand.base.end..operand.end];
                let value_type = self.text_type(s, base, model, scope.formula.is_some());
                let mut inner = Vec::new();
                self.lower_nodes(s, base, model, calls, &mut inner, scope)?;
                let offset = n.span.start;
                for (r, _) in &mut inner {
                    r.start -= offset;
                    r.end -= offset;
                }
                let value = apply(fragment(s, base), inner);
                let sql = self.slice_sql(s, &value, suffix, value_type, scope.clause)?;
                cursor = suffix[suffix.len() - 1].span.end;
                edits.push((offset..cursor, sql));
                for slice in suffix {
                    slice.interpreted();
                }
                continue;
            }
            if n.kind == Kind::List {
                let formula = scope.formula.is_some();
                self.check_brackets(s, nodes, i, model, formula, scope.clause)?;
            }
            let n = if n.kind == Kind::Reference {
                let target = n.reference(s)?;
                if target.kind == Kind::Field {
                    continue;
                }
                target
            } else {
                if n.kind == Kind::Related {
                    n.related(s)?;
                }
                n
            };
            if n.kind == Kind::NamedQuery && n.text(s).eq_ignore_ascii_case("#FORMAT") {
                if let Some(group) = nodes.get(i + 1).filter(|next| next.kind == Kind::Group) {
                    let args: Vec<_> = parts(&group.children).collect();
                    let [expr, mask] = args.as_slice() else {
                        return Err(Error::Query(
                            "#FORMAT expects an expression and a literal mask".into(),
                        ));
                    };
                    let mask = regexp::literal(s, mask).ok_or_else(|| {
                        Error::Query("#FORMAT expects a quoted literal mask".into())
                    })?;
                    let Some(first) = expr.first() else {
                        return Err(Error::Query("#FORMAT needs an expression".into()));
                    };
                    let mut inner = Vec::new();
                    self.lower_nodes(s, expr, model, calls, &mut inner, scope)?;
                    for (r, _) in &mut inner {
                        r.start -= first.span.start;
                        r.end -= first.span.start;
                    }
                    let value = apply(fragment(s, expr), inner);
                    let dtype = self.format_type(model, &value, calls, 24)?;
                    let sql = super::super::format_mask::render(
                        &value,
                        dtype.as_deref(),
                        &mask,
                        self.table.dialect,
                    )?;
                    cursor = group.span.end;
                    edits.push((n.span.start..cursor, sql));
                    n.interpreted();
                    continue;
                }
            }
            // A name with an argument list is a macro. The same name without
            // arguments stays a named subquery of the formula.
            if let (Some(function), Some(group)) = (
                Some(n)
                    .filter(|n| n.kind == Kind::NamedQuery)
                    .and_then(|n| regexp::Function::named(n.text(s))),
                nodes.get(i + 1).filter(|next| next.kind == Kind::Group),
            ) {
                let sql = self.regexp_sql(s, function, group, model, calls, scope)?;
                cursor = group.span.end;
                edits.push((n.span.start..cursor, sql));
                n.interpreted();
                continue;
            }
            let (mut call, end) = match n.kind {
                Kind::Owner if n.owner_sql.is_some() => {
                    edits.push((n.span.clone(), n.owner_sql.clone().unwrap()));
                    n.interpreted();
                    continue;
                }
                Kind::NamedQuery | Kind::Owner if scope.formula.is_some() => {
                    let slot = scope.slots.defer(n, s);
                    edits.push((n.span.clone(), slot));
                    n.interpreted();
                    continue;
                }
                Kind::Environment => {
                    let Some((name, bindings)) = scope.formula else {
                        continue;
                    };
                    let mut keys = parts(&n.children).map(|p| fragment(s, p));
                    let value = super::super::macros::environment_value(
                        keys.next().unwrap(),
                        keys.next(),
                        self.table,
                        self.snapshot,
                        model,
                        name,
                        bindings,
                    )?;
                    edits.push((n.span.clone(), value));
                    n.interpreted();
                    continue;
                }
                Kind::Search | Kind::Score => {
                    let sql = self.search.render(s, n, scope.formula.is_some())?;
                    if sql != n.text(s) {
                        edits.push((n.span.clone(), sql));
                        n.interpreted();
                    }
                    continue;
                }
                Kind::Template => {
                    let mut args = parts(&n.children);
                    let literal = fragment(s, args.next().unwrap());
                    let mut values = Vec::new();
                    for arg in args {
                        let [expr @ .., _, name] = arg else {
                            return Err(Error::Expression(n.text(s).into()));
                        };
                        let mut inner = Vec::new();
                        self.lower_nodes(s, expr, model, calls, &mut inner, scope)?;
                        let offset = expr[0].span.start;
                        for (r, _) in &mut inner {
                            r.start -= offset;
                            r.end -= offset;
                        }
                        values.push((name.text(s), apply(fragment(s, expr), inner)));
                    }
                    edits.push((
                        n.span.clone(),
                        super::super::macros::concat(literal, values, self.table.dialect)?,
                    ));
                    n.interpreted();
                    continue;
                }
                Kind::Macro => {
                    let args = parts(&n.children).collect::<Vec<_>>();
                    let mut span = n.span.clone();
                    let replacement = match args.as_slice() {
                        [[value], [low], [high]]
                            if scope.join || scope.formula.is_some() || scope.keys.is_some() =>
                        {
                            let mut sql = super::super::in_range::in_range(
                                filter_arg(s, value)?,
                                filter_arg(s, low)?,
                                filter_arg(s, high)?,
                            );
                            span.end = s.len() - s[span.end..].trim_start().len();
                            if scope.join {
                                sql.push(' ');
                            }
                            sql
                        }
                        [[field], name] if scope.keys.is_some() => self.period_sql(
                            filter_arg(s, field)?,
                            fragment(s, name).trim_start_matches(':'),
                            scope.keys.as_deref_mut().unwrap(),
                            &mut scope.periods,
                        )?,
                        _ => continue,
                    };
                    edits.push((span, replacement));
                    n.interpreted();
                    continue;
                }
                Kind::Sort | Kind::Term => {
                    let (expr, modifier) = match n.children.as_slice() {
                        [expr @ .., suffix]
                            if matches!(suffix.kind, Kind::Direction | Kind::NullPlacement) =>
                        {
                            (expr, Some(suffix))
                        }
                        expr => (expr, None),
                    };
                    self.lower_nodes(s, expr, model, calls, edits, scope)?;
                    if let Some(suffix) = modifier {
                        let start = suffix.span.start;
                        if expr.last().is_some_and(|last| last.span.end == start) {
                            edits.push((start..start, " ".into()));
                        }
                    }
                    n.interpreted();
                    continue;
                }
                Kind::Group | Kind::List => {
                    let outer = scope.aggregate_operand;
                    if n.kind == Kind::Group && i > 0 {
                        scope.aggregate_operand |= matches!(
                            nodes[i - 1].text(s).trim().to_ascii_lowercase().as_str(),
                            "avg" | "sum" | "min" | "max" | "count" | "count_big"
                        );
                    }
                    self.lower_nodes(s, &n.children, model, calls, edits, scope)?;
                    scope.aggregate_operand = outer;
                    continue;
                }
                Kind::Related => {
                    let text = n.text(s);
                    let Some(path) = choice::single_prefix(self.table, model, s, &n.children[0])
                    else {
                        continue;
                    };
                    let field = &text[path.len() + 1..];
                    let label = format!(
                        "{}{}{}",
                        path_name(path),
                        if field.starts_with('@') { "" } else { "_" },
                        path_name(field)
                    );
                    (
                        Scalar {
                            projection: super::RetainedProjection::Implicit(
                                super::ChildProjection {
                                    nodes: n
                                        .path_suffix(n.span.start + path.len() + 1)
                                        .into_iter()
                                        .collect(),
                                    ..Default::default()
                                },
                            ),
                            aggregate_operand: false,
                            path: path.to_owned(),
                            columns: column_expression(field),
                            predicate: None,
                            exists_nodes: Vec::new(),
                            choice: Some(Default::default()),
                            filter: None,
                            name: MeasureName::Name(label),
                            origin: Default::default(),
                        },
                        n.span.end,
                    )
                }
                Kind::Exists | Kind::Choice | Kind::Scalar => scalar(
                    s,
                    n,
                    &nodes[i + 1..],
                    choice::single_prefix(self.table, model, s, n.call_path()),
                    &mut scope.steps,
                )?,
                Kind::Bundle => {
                    return Err(Error::UnsupportedFeature(
                        "aggregate is supported only in projections".into(),
                    ))
                }
                // Keep the colon of a native interval out of the parameter scan.
                Kind::Native
                    if n.text(s) == ":"
                        && !s[..n.span.start].ends_with('\\')
                        && s[n.span.end..].starts_with(|c: char| c.is_ascii_digit()) =>
                {
                    edits.push((n.span.clone(), r"\:".into()));
                    continue;
                }
                Kind::Native
                    if n.text(s) == "@"
                        && nodes
                            .get(i + 1)
                            .is_some_and(|next| next.kind == Kind::Group) =>
                {
                    return Err(Error::Relation("Row selection requires a relation".into()))
                }
                _ => continue,
            };
            let mut token = format!("_scalar_{}", calls.len());
            while self.token_reserved(&token)
                || model.columns.contains_key(&token)
                || model.formulas.contains_key(&token)
                || calls.contains_key(&token)
            {
                token.insert(0, '_');
            }
            edits.push((n.span.start..end, format!("${token}")));
            call.aggregate_operand = scope.aggregate_operand;
            if self.table.raw_sql && std::env::var_os("ASQUEEL_PAROL_TRACE").is_some() {
                if matches!(call.projection, super::RetainedProjection::Implicit(_)) {
                    eprintln!("retain implicit");
                }
                if !call.exists_nodes.is_empty()
                    || call
                        .choice
                        .as_ref()
                        .is_some_and(|c| !c.condition_nodes.is_empty())
                {
                    eprintln!("retain condition");
                }
            }
            calls.insert(token, call);
            if n.kind != Kind::Related {
                n.interpreted();
            }
            cursor = end;
        }
        Ok(())
    }

    fn format_type(
        &self,
        model: &TableModel,
        sql: &str,
        calls: &BTreeMap<String, Scalar>,
        depth: u8,
    ) -> Result<Option<String>, Error> {
        use super::super::{inference::Inference, FieldReferences, Kind as RowKind};
        if depth == 0 {
            return Ok(None);
        }
        let mut refs = FieldReferences::default().raw(true);
        let expression = refs.discover(sql);
        let mut types = BTreeMap::new();
        for (token, path) in &refs.paths {
            let code = if let Some(call) = calls.get(path) {
                if let Some(child) = self.path_model(model, Some(&call.path), depth) {
                    self.format_type(child, &call.columns, &BTreeMap::new(), depth - 1)?
                } else {
                    None
                }
            } else {
                let (steps, name) = path
                    .rsplit_once('.')
                    .map_or((None, path.as_str()), |(p, n)| (Some(p), n));
                if steps.is_none() && std::ptr::eq(model, self.root) {
                    if let RowKind::Derived(d) = self.kind {
                        if let Some(col) = d.exposed(name) {
                            types.insert(token.clone(), col.dtype.clone());
                            continue;
                        }
                    }
                }
                let Some(target) = self.path_model(model, steps, depth) else {
                    continue;
                };
                if let Some(t) = target.declared_dtype(name) {
                    Some(t.clone())
                } else {
                    match target.formulas.get(name) {
                        Some(crate::Formula::Alias(expr) | crate::Formula::Sql(Some(expr), _)) => {
                            self.format_type(target, expr, &BTreeMap::new(), depth - 1)?
                        }
                        _ => None,
                    }
                }
            };
            types.insert(token.clone(), code);
        }
        let params = self.bindings.params.borrow();
        Inference {
            dialect: self.table.dialect,
            references: &|key| types.get(key).cloned().flatten(),
            slots: &[],
            parameters: &params,
        }
        .checked(&expression)
    }

    fn regexp_sql(
        &self,
        s: &str,
        function: regexp::Function,
        group: &Node,
        model: &TableModel,
        calls: &mut BTreeMap<String, Scalar>,
        scope: &mut Scope,
    ) -> Result<String, Error> {
        let (operands, insensitive) = function.operands(s, group)?;
        let mut values = Vec::new();
        for nodes in operands {
            let mut lowered = Vec::new();
            self.lower_nodes(s, nodes, model, calls, &mut lowered, scope)?;
            let mut edits = regexp::protect(s, nodes, lowered);
            let offset = nodes[0].span.start;
            for (r, _) in &mut edits {
                r.start -= offset;
                r.end -= offset;
            }
            values.push(regexp::Operand {
                sql: apply(fragment(s, nodes), edits),
                literal: regexp::literal(s, nodes),
            });
        }
        function.render(&values, insensitive, self.table.dialect)
    }

    pub(in crate::select) fn formula_expression(
        &self,
        s: &str,
        model: &TableModel,
        calls: &mut BTreeMap<String, Scalar>,
        column: &str,
        bindings: &super::super::SqlBindings,
    ) -> Result<FormulaSql, Error> {
        let clause = asql_grammar::parse(s, "formula")?;
        let nodes = &clause.children;
        let mut edits = vec![];
        let mut scope = Scope {
            formula: Some((column, bindings)),
            clause: "formula",
            ..Default::default()
        };
        self.lower_nodes(s, nodes, model, calls, &mut edits, &mut scope)?;
        clause.interpreted();
        trace("formula", nodes, calls.len(), 0);
        scope.slots.text = apply(s, edits);
        Ok(scope.slots)
    }
    pub(in crate::select) fn expression(
        &self,
        s: &str,
        role: &str,
        model: &TableModel,
        calls: &mut BTreeMap<String, Scalar>,
    ) -> Result<String, Error> {
        let nodes = asql_grammar::parse(s, role)?;
        self.lower_expression(s, &nodes, model, calls, None, &[])
    }
    pub(in crate::select) fn lower_selected_order(
        &self,
        s: &str,
        order: &super::SelectedOrder,
        calls: &mut BTreeMap<String, Scalar>,
    ) -> Result<String, Error> {
        if order.sql != s {
            return Err(Error::Expression(
                "selector order changed after binding".into(),
            ));
        }
        let mut edits = Vec::new();
        let trace = std::env::var_os("ASQUEEL_PAROL_TRACE").is_some();
        let label = if order.collection.is_some() {
            "collection"
        } else {
            "order"
        };
        if trace {
            eprintln!("reuse {label} begin");
        }
        let mut lower = |nodes: &[Node]| {
            self.lower_nodes(
                s,
                nodes,
                self.root,
                calls,
                &mut edits,
                &mut Scope {
                    clause: "order_by",
                    ..Default::default()
                },
            )
        };
        let result = if let Some(clause) = &order.collection {
            let result = lower(&clause.children);
            if result.is_ok() {
                clause.interpreted();
            }
            result
        } else {
            order.terms.iter().try_for_each(|nodes| lower(nodes))
        };
        if trace {
            eprintln!("reuse {label} end");
        }
        result?;
        Ok(apply(s, edits))
    }
    pub(in crate::select) fn join_expression(
        &self,
        s: &str,
        model: &TableModel,
        calls: &mut BTreeMap<String, Scalar>,
    ) -> Result<String, Error> {
        let nodes = asql_grammar::parse(s, "where")?;
        let mut edits = vec![];
        self.lower_nodes(
            s,
            &nodes.children,
            model,
            calls,
            &mut edits,
            &mut Scope {
                join: true,
                clause: "join",
                ..Default::default()
            },
        )?;
        nodes.interpreted();
        trace("join", &nodes.children, calls.len(), 0);
        Ok(apply(s, edits))
    }
    pub(in crate::select) fn lower_expression(
        &self,
        s: &str,
        clause: &Node,
        model: &TableModel,
        calls: &mut BTreeMap<String, Scalar>,
        keys: Option<&mut std::collections::BTreeSet<String>>,
        condition: &[Node],
    ) -> Result<String, Error> {
        let mut edits = Vec::new();
        let nodes = &clause.children;
        let mut scope = Scope {
            keys,
            clause: match clause.kind {
                Kind::OrderBy => "order_by",
                Kind::GroupBy => "group_by",
                Kind::Having => "having",
                _ => "where",
            },
            ..Default::default()
        };
        let role = match clause.kind {
            Kind::Empty => "where",
            Kind::Where | Kind::Having => {
                self.lower_nodes(s, nodes, model, calls, &mut edits, &mut scope)?;
                if clause.kind == Kind::Where {
                    "where"
                } else {
                    "having"
                }
            }
            Kind::OrderBy | Kind::GroupBy => {
                for term in parts(nodes) {
                    if clause.kind == Kind::OrderBy && !matches!(term,[n] if n.kind==Kind::Sort) {
                        return Err(Error::Expression(fragment(s, term).into()));
                    }
                    self.lower_nodes(s, term, model, calls, &mut edits, &mut scope)?;
                }
                if clause.kind == Kind::OrderBy {
                    "order_by"
                } else {
                    "group_by"
                }
            }
            _ => return Err(Error::Expression(s.into())),
        };
        if clause.kind != Kind::Empty {
            clause.interpreted();
            trace(role, nodes, edits.len(), 0);
        }
        if !condition.is_empty() {
            let traced = std::env::var_os("ASQUEEL_PAROL_TRACE").is_some();
            if traced {
                eprintln!("reuse condition begin");
            }
            let result = self.lower_nodes(s, condition, model, calls, &mut edits, &mut scope);
            if traced {
                eprintln!("reuse condition end");
            }
            result?;
        }
        Ok(apply(s, edits))
    }

    pub(in crate::select) fn projections<'s>(
        &mut self,
        s: &'s str,
        calls: &mut BTreeMap<String, Scalar>,
        conversions: &mut Vec<(String, bool)>,
        bags: bool,
    ) -> Result<Projections<'s>, Error> {
        use super::RetainedProjection::{Implicit, Measure, Rows, Scalar, Wildcard};
        let retained = self.bound_projection.take();
        // A step after a selector is relative to the chosen row. Validate
        // that edge before either re-parsing or reusing the projection.
        if let Some(Scalar(projection) | Implicit(projection)) = &retained {
            if let Some(step) = projection
                .nodes
                .first()
                .filter(|n| !projection.aggregate && matches!(n.kind, Kind::Choice | Kind::Scalar))
            {
                choice::validate_step(self.table, self.root, s, step.call_path())?;
            }
        }
        let Some(input) = retained.filter(|_| self.table.raw_sql) else {
            let clause = asql_grammar::parse(s, "columns")?;
            if let Some(group) = &mut self.projected_group {
                group.bind(s, &clause)?;
            }
            let result = self.lower_columns(s, &clause, calls, conversions, bags)?;
            trace("columns", &clause.children, calls.len(), result.1.len());
            return Ok(result);
        };
        let kind = match &input {
            Scalar(_) => "projection",
            Implicit(_) => "implicit",
            Measure(_) | Rows(_) | Wildcard => "measure",
        };
        let traced = std::env::var_os("ASQUEEL_PAROL_TRACE").is_some();
        if traced {
            eprintln!("reuse {kind} begin");
        }
        let result = match input {
            Rows(clause) => self.lower_columns(s, &clause, calls, conversions, bags),
            Wildcard => self
                .star_projection(bags)
                .map(|sql| (sql.into(), BTreeMap::new())),
            Scalar(input) | Implicit(input) | Measure(input) => {
                let mut edits = Vec::new();
                self.lower_nodes(
                    s,
                    &input.nodes,
                    self.root,
                    calls,
                    &mut edits,
                    &mut Scope {
                        aggregate_operand: input.aggregate,
                        steps: input.steps,
                        clause: "columns",
                        ..Default::default()
                    },
                )
                .map(|()| {
                    (
                        if edits.is_empty() {
                            s.into()
                        } else {
                            apply(s, edits).into()
                        },
                        BTreeMap::new(),
                    )
                })
            }
        };
        if traced {
            eprintln!("reuse {kind} end");
        }
        result
    }

    fn lower_columns<'s>(
        &self,
        s: &'s str,
        clause: &Node,
        calls: &mut BTreeMap<String, Scalar>,
        conversions: &mut Vec<(String, bool)>,
        bags: bool,
    ) -> Result<Projections<'s>, Error> {
        let nodes = &clause.children;
        let mut edits = Vec::new();
        let mut aggregates = BTreeMap::new();
        let mut previous = None;
        let mut generated = Vec::new();
        for projection in nodes.iter().filter(|n| n.kind != Kind::Comma) {
            if projection.kind != Kind::Projection {
                return Err(Error::Expression(projection.text(s).into()));
            }
            if let Some(end) = previous {
                let separator = end..projection.span.start;
                if &s[separator.clone()] != "," {
                    edits.push((separator, ",".into()));
                }
            }
            previous = Some(projection.span.end);
            let term = projection.children.as_slice();
            if matches!(term,[n] if n.kind==Kind::Wildcard) {
                edits.push((projection.span.clone(), self.star_projection(bags)?));
                projection.interpreted();
                continue;
            }
            let text = projection.text(s);
            if text.starts_with('*') {
                return Err(Error::UnsupportedFeature(format!("column wildcard '{text}' is not available in this release; use * or explicit columns")));
            }
            // Canonicalize only the AS delimiter identified by Parol. SQL
            // strings, quoted labels and CAST expressions retain their bytes.
            let alias_edit = if let [.., last, keyword, label] = term {
                if keyword.kind == Kind::Alias {
                    keyword.interpreted();
                }
                let gap = last.span.end..label.span.start;
                (keyword.kind == Kind::Alias
                    && &s[gap.clone()] != " AS "
                    && s[last.span.end..keyword.span.start].trim().is_empty()
                    && s[keyword.span.end..label.span.start].trim().is_empty())
                .then(|| (gap, String::from(" AS ")))
            } else {
                None
            };
            if let [n, suffix @ ..] = term {
                if n.kind == Kind::Bag && !matches!(self.kind, super::super::Kind::Child) {
                    let [arg] = n.children.as_slice() else {
                        return Err(Error::Expression(n.text(s).into()));
                    };
                    let field = filter_arg(s, arg)?;
                    let name = n.text(s).split('(').next().unwrap().trim();
                    if field.contains('@') {
                        return Err(Error::Query(format!("{name} takes a column of the queried table, not the relation path {field}")));
                    }
                    let label = match suffix {
                        [] => field.trim_start_matches('$'),
                        [_, alias] => alias.text(s),
                        _ => return Err(Error::Expression(fragment(s, term).into())),
                    };
                    conversions.push((label.to_owned(), name == "#BAGCOLS"));
                    edits.push((n.span.clone(), field.into()));
                    n.interpreted();
                    projection.interpreted();
                    edits.extend(alias_edit);
                    continue;
                }
            }
            if let [n] = term {
                if n.kind == Kind::Bundle {
                    let (path, order, items) = super::bundle_args(s, n)?;
                    let filter = super::filtered::options(s, n)?;
                    if choice::single_prefix(self.table, self.root, s, &n.children[0]) == Some(path)
                    {
                        return Err(missing_choice_field());
                    }
                    let measures = aggregate_columns(
                        self.table.dialect,
                        path,
                        s,
                        items,
                        super::MeasureTarget::Projection {
                            order_by: order.clone(),
                            filter,
                        },
                    )?;
                    let retained = match order {
                        Some(sql) if self.table.raw_sql => {
                            let clause = asql_grammar::parse(&sql, "order_by")?;
                            if clause.kind != Kind::OrderBy {
                                return Err(Error::Relation(
                                    "order_by requires a nonempty ordering".into(),
                                ));
                            }
                            trace("bundle_order", &clause.children, 0, 0);
                            Some(super::SelectedOrder {
                                sql,
                                collection: Some(std::sync::Arc::new(clause)),
                                ..Default::default()
                            })
                        }
                        _ => None,
                    };
                    let mut fields = Vec::new();
                    let scalar_only = measures.iter().all(|m| m.mode.is_none());
                    for mut agg in measures {
                        // A scalar bundle validates the shared order once.
                        // Row collections each need it to render ordered rows.
                        if agg.mode.is_some() || (scalar_only && fields.is_empty()) {
                            agg.retained_order = retained.clone();
                            if retained.is_some()
                                && std::env::var_os("ASQUEEL_PAROL_TRACE").is_some()
                            {
                                eprintln!("retain collection");
                            }
                        }
                        let mut token = format!("_many_{}", aggregates.len());
                        while self.token_reserved(&token)
                            || self.root.columns.contains_key(&token)
                            || self.root.formulas.contains_key(&token)
                        {
                            token.insert(0, '_');
                        }
                        fields.push(if agg.generated {
                            format!("${token}")
                        } else {
                            format!("${token} AS {}", crate::ident(&agg.label)?)
                        });
                        aggregates.insert(token, agg);
                    }
                    edits.push((n.span.clone(), fields.join(",")));
                    n.interpreted();
                    projection.interpreted();
                    continue;
                }
            }
            let mut scope = Scope {
                clause: "columns",
                ..Default::default()
            };
            self.lower_nodes(s, term, self.root, calls, &mut edits, &mut scope)?;
            edits.extend(alias_edit);
            if let Some(name) = self.slice_name(s, term)? {
                let end = projection.span.end;
                edits.push((end..end, format!(" AS {}", crate::ident(&name)?)));
                generated.push((name, text));
            }
            projection.interpreted();
        }
        for (name, text) in generated {
            let key = crate::casefold::casefold(&name);
            let conflict = nodes.iter().any(|other| {
                let other_name = match other.children.as_slice() {
                    [n] if n.kind == Kind::Wildcard => {
                        return self.root.all_columns.contains(&name)
                    }
                    [.., keyword, label] if keyword.kind == Kind::Alias => {
                        super::label(label.text(s)).ok()
                    }
                    [n] if n.kind == Kind::Reference => {
                        Some(path_name(n.text(s).trim_start_matches('$')))
                    }
                    term => self.slice_name(s, term).ok().flatten(),
                };
                other.text(s) != text
                    && other_name.is_some_and(|n| crate::casefold::casefold(&n) == key)
            });
            if conflict {
                return Err(Error::Query(format!(
                    "Duplicate generated column '{name}'. Use an explicit AS alias"
                )));
            }
        }
        clause.interpreted();
        Ok((
            if edits.is_empty() {
                s.into()
            } else {
                apply(s, edits).into()
            },
            aggregates,
        ))
    }
}

fn apply(s: &str, edits: Vec<(std::ops::Range<usize>, String)>) -> String {
    let mut result = String::with_capacity(s.len());
    let mut start = 0;
    for (r, value) in edits {
        result.push_str(&s[start..r.start]);
        result.push_str(&value);
        start = r.end;
    }
    result.push_str(&s[start..]);
    result
}
pub(super) fn unquote(s: &str) -> Result<String, Error> {
    let invalid = || Error::Relation("order_by requires one quoted query ordering".into());
    let q = s
        .chars()
        .next()
        .filter(|q| matches!(q, '\'' | '"'))
        .ok_or_else(invalid)?;
    let value = s[1..].strip_suffix(q).ok_or_else(invalid)?;
    let doubled = format!("{q}{q}");
    if value.replace(&doubled, "").contains(q) {
        return Err(invalid());
    }
    Ok(value.replace(&doubled, &q.to_string()))
}
pub(super) fn trace(role: &str, nodes: &[Node], calls: usize, bundles: usize) {
    if std::env::var_os("ASQUEEL_PAROL_TRACE").is_some() {
        eprintln!(
            "parol {role} nodes={} scalars={calls} measures={bundles}",
            nodes.len()
        );
    }
}
