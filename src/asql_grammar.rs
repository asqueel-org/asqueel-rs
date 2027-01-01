//! The generated Parol grammar consumes one fixed-width code per lexeme.
//! The token tape retains byte ranges into the original SQL. SQL_TOKEN never
//! absorbs a logical reference, a relation call or a reserved macro.
use crate::{asql_grammar_trait::AsqlGrammarTrait, Error};
use parol_runtime::Token;
use std::ops::Range;
include!(concat!(env!("OUT_DIR"), "/terminals.rs"));
mod lexer;
pub(crate) use lexer::code_ranges;
#[derive(Default)]
pub(crate) struct AsqlGrammar<'t>(std::marker::PhantomData<&'t str>);
impl<'t> AsqlGrammarTrait<'t> for AsqlGrammar<'t> {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Scalar,
    Exists,
    Choice,
    ChoiceResult,
    Selector,
    SelectorGroup,
    SelectorMark,
    Terms,
    Options,
    Bundle,
    BundleName,
    Path,
    Edge,
    Reference,
    Ordering,
    OrderingGroup,
    Macro,
    Template,
    Environment,
    Bag,
    Search,
    Score,
    Channel,
    Input,
    RankArgs,
    Weights,
    Bound,
    Simple,
    Group,
    List,
    Quoted,
    Related,
    Field,
    Parameter,
    Owner,
    NamedQuery,
    Word,
    Comma,
    Alias,
    Empty,
    Columns,
    Where,
    Formula,
    Having,
    GroupBy,
    OrderBy,
    Projection,
    Wildcard,
    ChoiceOption,
    ScalarCall,
    Operand,
    Numeric,
    Distinct,

    Item,
    Measure,
    Pivot,
    Dimension,
    Part,
    Domain,
    Integers,
    Integer,
    Labels,
    Slice,
    Interval,

    Sort,
    Term,
    Direction,
    NullPlacement,
    Native,
}
#[derive(Clone, Debug)]
pub(crate) struct Node {
    pub kind: Kind,
    pub span: Range<usize>,
    pub body: Range<usize>,
    pub children: Vec<Node>,
    proof: Option<Box<[String]>>,
    pub owner_sql: Option<String>,
    call_path: Option<Box<Node>>,
}

#[derive(Default)]
struct Tree {
    stack: Vec<(&'static str, usize, usize)>,
    visited: Vec<(&'static str, Range<usize>, Option<&'static str>)>,
    index: usize,
    trace: bool,
    branches: Vec<Vec<String>>,
    first: Vec<usize>,
    reductions: Vec<(String, Range<usize>)>,
}
impl<'t> parol_runtime::parser::parse_tree_type::TreeConstruct<'t> for Tree {
    type Error = parol_runtime::ParolError;
    type Tree = ();
    fn open_non_terminal(
        &mut self,
        name: &'static str,
        _: Option<usize>,
    ) -> Result<(), Self::Error> {
        if self.trace {
            if let Some(parent) = self.branches.last_mut() {
                parent.push(name.to_owned());
            }
            self.branches.push(Vec::new());
        }
        self.stack.push((name, self.index, self.reductions.len()));
        Ok(())
    }
    fn close_non_terminal(&mut self) -> Result<(), Self::Error> {
        let (name, start, first) = self.stack.pop().unwrap();
        if self.trace {
            let branch = self.branches.pop().unwrap();
            let rule = format!("{name}: {};", branch.join(" "));
            eprintln!("branch {rule}");
            self.first.push(first);
            self.reductions.push((rule, start..self.index));
        }
        self.visited
            .push((name, start..self.index, self.stack.last().map(|p| p.0)));
        Ok(())
    }
    fn add_token(&mut self, token: &Token<'t>) -> Result<(), Self::Error> {
        if self.trace {
            // Terminal names only. The original source and values stay private.
            self.branches
                .last_mut()
                .unwrap()
                .push(format!("'{}'", token.text()));
        }
        self.index += 1;
        Ok(())
    }
    fn build(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

struct Layer {
    kind: Kind,
    end: usize,
    proof: Option<Box<[String]>>,
}
struct Tape<'a> {
    layers: std::collections::BTreeMap<usize, Vec<Layer>>,
    heads: std::collections::BTreeMap<usize, Layer>,
    source: &'a str,
    spans: Vec<Range<usize>>,
    kinds: Vec<Option<(Kind, usize)>>,
    proofs: std::collections::BTreeMap<usize, Box<[String]>>,
    ends: Vec<usize>,
}

impl Tape<'_> {
    fn text(&self, i: usize) -> &str {
        &self.source[self.spans[i].clone()]
    }
    fn layer(&mut self, start: usize, layer: Layer) -> Node {
        let span = self.spans[start].start..self.spans[layer.end - 1].end;
        Node {
            kind: layer.kind,
            body: span.clone(),
            span,
            children: self.nodes(start..layer.end),
            owner_sql: None,
            call_path: None,
            proof: layer.proof,
        }
    }

    fn nodes(&mut self, range: Range<usize>) -> Vec<Node> {
        let mut i = range.start;
        let mut out = vec![];
        while i < range.end {
            // Multiple grammar nodes can start on the same token. Consume
            // the enclosing reductions before their field or scalar children.
            let head = self.heads.contains_key(&i);
            let take_layer = self
                .layers
                .get(&i)
                .and_then(|v| v.last())
                .is_some_and(|l| !head || !matches!(l.kind, Kind::Edge | Kind::Path));
            if take_layer {
                let layer = self.layers.get_mut(&i).unwrap().pop().unwrap();
                let end = layer.end;
                out.push(self.layer(i, layer));
                i = end;
                continue;
            }
            let text = &self.source[self.spans[i].clone()];
            let (kind, mut last) = self.kinds[i].take().unwrap_or_else(|| match text {
                "(" => (Kind::Group, self.ends[i]),
                "[" => (Kind::List, self.ends[i]),
                "," => (Kind::Comma, i),
                _ if text.starts_with(['\'', '"', '`']) => (Kind::Quoted, i),
                _ if text.starts_with(|c: char| c.is_alphabetic() || c == '_') => (Kind::Word, i),
                _ => (Kind::Native, i),
            });
            // Calls share their first token with the path. Consume the path
            // independently so argument slices stay relative to the group.
            let path_end = self.heads.get(&i).map(|path| path.end);
            let call_path = self
                .heads
                .remove(&i)
                .map(|path| Box::new(self.layer(i, path)));
            let mut children = Vec::new();
            let mut body = self.spans[i].start..self.spans[last].end;
            if matches!(
                kind,
                Kind::Scalar
                    | Kind::Choice
                    | Kind::Exists
                    | Kind::Search
                    | Kind::Score
                    | Kind::Bag
                    | Kind::Environment
                    | Kind::Template
                    | Kind::Macro
                    | Kind::Group
                    | Kind::List
            ) {
                // A scalar call ends with its operand. An earlier group in the
                // same call holds the options of the inline filter.
                if let Some(open) = (i..=last).find(|j| {
                    matches!(self.text(*j), "(" | "[" | "#ENV(")
                        && (kind != Kind::Scalar || self.ends[*j] == last)
                }) {
                    last = self.ends[open];
                    body = self.spans[open].end..self.spans[last].start;
                    children = if matches!(kind, Kind::Scalar | Kind::Choice) {
                        // Retain the scalar_call or selector, including its operator.
                        // An inline filter precedes the scalar_call.
                        let start = path_end.map_or(open - 1, |end| end + 1);
                        self.nodes(start..last + 1)
                    } else {
                        self.nodes(open + 1..last)
                    };
                }
            }
            if matches!(kind, Kind::Search | Kind::Score) && i < last && self.text(i + 1) == "_" {
                let mut channel = self.nodes(i + 1..i + 3);
                channel.append(&mut children);
                children = channel;
            }
            out.push(Node {
                kind,
                span: self.spans[i].start..self.spans[last].end,
                body,
                children,
                owner_sql: None,
                call_path,
                proof: self.proofs.get(&i).cloned(),
            });
            i = last + 1;
        }
        out
    }
}

/// The reason why one measure of `.aggregate(...)` is not valid. `open` is the
/// token of its opening parenthesis.
fn measure_error<'s>(
    op: &str,
    open: usize,
    at: &dyn Fn(usize) -> &'s str,
    ends: &[usize],
) -> Option<Error> {
    let close = ends[open];
    if op == "count" {
        return (close > open + 1).then(|| {
            Error::UnsupportedFeature(
                "aggregate: only count() without arguments is supported".into(),
            )
        });
    }
    if !matches!(op, "sum" | "avg" | "min" | "max") {
        return None;
    }
    if close == open + 1 {
        return Some(Error::Relation(format!("{op} requires an expression")));
    }
    let (mut arguments, mut alias) = (1, false);
    let mut i = open + 1;
    while i < close {
        arguments += usize::from(at(i) == ",");
        alias |= at(i).eq_ignore_ascii_case("AS") && !matches!(at(i - 1), "$" | ".");
        i = ends[i] + 1;
    }
    if alias {
        return Some(Error::Relation(format!(
            "{op}: write AS after the call. Use one call for each result"
        )));
    }
    match op {
        "sum" if arguments > 2 => Some(Error::Relation(
            "sum takes one expression and an optional text separator. Use one call for each result, and COALESCE for missing values".into(),
        )),
        "avg" | "min" | "max" if arguments > 1 => Some(Error::Relation(format!(
            "{op} takes one expression. Use one call for each result"
        ))),
        _ => None,
    }
}

// Translate rejected token spans to the public compiler's diagnostics. This
// path can only return an error, never a recovered parse or a replacement SQL.
fn diagnostic(
    s: &str,
    role: &str,
    spans: &[Range<usize>],
    ends: &[usize],
    fallback: Error,
) -> Error {
    let at = |i: usize| spans.get(i).map_or("", |r| &s[r.clone()]);
    for i in 1..spans.len() {
        match at(i) {
            "#TEMPLATE" if at(i + 1) == "(" => {
                if !at(i + 2).starts_with('\'') {
                    return Error::Query(
                        "#TEMPLATE: the first argument must be a quoted template".into(),
                    );
                }
                let close = ends[i + 1];
                let mut start = i + 4;
                let mut j = start;
                while j <= close {
                    if j == close || at(j) == "," {
                        if j > start && (j < start + 3 || !at(j - 2).eq_ignore_ascii_case("AS")) {
                            let arg = &s[spans[start].start..spans[j - 1].end];
                            return Error::Query(format!("#TEMPLATE: '{arg}' needs \"AS <name>\""));
                        }
                        start = j + 1;
                    }
                    j = ends[j] + 1;
                }
            }
            "@" if at(i + 1) == "(" && at(i - 1) != "." => {
                return Error::Relation("Row selection requires a relation".into())
            }
            "@" if at(i + 1) == "("
                && matches!(at(i + 2), "query" | "table")
                && at(i + 3) == "=" =>
            {
                return Error::Relation("Invalid or repeated row selection option".into())
            }
            name @ ("#BAG" | "#BAGCOLS") if role != "columns" => {
                return Error::Query(format!("{name} is expanded only in the query columns"))
            }
            ".exists" => return Error::Relation("exists accepts at most one condition".into()),
            "@min" | "@max" if at(i + 1) == "(" => {
                let close = ends[i + 1];
                if close == i + 2 || at(close - 1) == "," {
                    return Error::Relation(
                        "Selection requires one or more field expressions".into(),
                    );
                }
                if at(close + 1) != "." || at(close + 2).is_empty() {
                    return Error::Relation("Selection requires a result field".into());
                }
            }
            "pivot" if at(i + 1) == "=" => {
                return Error::Relation("Invalid pivot dimension, domain or measures".into())
            }
            _ => (),
        }
        if at(i) == "["
            && at(i - 1) == "("
            && (2..=4).any(|k| i >= k && at(i - k) == "#TSRANK")
            && (i + 1..ends[i]).filter(|j| at(*j) == ",").count() != 3
        {
            return Error::Query("Expected four full-text weights".into());
        }
        if at(i) != ".aggregate" {
            continue;
        }
        if role != "columns" {
            return Error::UnsupportedFeature("aggregate is supported only in projections".into());
        }
        // An inline filter belongs to the path of the bundle.
        let start = (1..i)
            .find(|j| at(*j) == "(" && ends[*j] + 1 == i && at(j - 1) == "@")
            .map_or(i, |open| open - 1);
        if !matches!(at(ends[i + 1] + 1), "" | ",")
            || spans[1..start]
                .iter()
                .rev()
                .take_while(|r| &s[(*r).clone()] != ",")
                .any(|r| &s[r.clone()] == "(")
        {
            return Error::UnsupportedFeature("aggregate must be a standalone projection".into());
        }
        let close = ends[i + 1];
        let mut j = i + 2;
        while j < close {
            let op = at(j).to_ascii_lowercase();
            match at(j + 1) {
                "(" => {
                    if let Some(error) = measure_error(&op, j + 1, &at, ends) {
                        return error;
                    }
                    j = ends[j + 1] + 1;
                    if at(j).eq_ignore_ascii_case("AS") {
                        j += 2
                    }
                }
                "=" if op == "order_by" => {
                    let start = j + 2;
                    j = start;
                    while j < close && !(at(j) == "," && lexer::starts_item(at(j + 1), at(j + 2))) {
                        j = ends[j] + 1;
                    }
                    if j == start || at(start) == "," {
                        return Error::Relation("order_by requires a nonempty ordering".into());
                    }
                }
                "=" if op == "pivot" && at(j + 2) == "(" => j = ends[j + 2] + 1,
                _ => break,
            }
            if at(j) != "," {
                break;
            }
            j += 1;
        }
    }
    fallback
}

pub(crate) fn parse(text: &str, role: &str) -> Result<Node, Error> {
    if text.contains('\0') {
        return Err(Error::Expression("NUL in SQL expression".into()));
    }
    if text.trim().is_empty() {
        return Ok(Node {
            kind: Kind::Empty,
            span: 0..0,
            body: 0..0,
            children: vec![],
            owner_sql: None,
            call_path: None,
            proof: None,
        });
    }
    let (encoded, spans, ends) = lexer::encode(text, role)?;
    let mut tree = Tree {
        trace: std::env::var_os("ASQUEEL_PAROL_TRACE").is_some(),
        ..Tree::default()
    };
    let mut grammar = AsqlGrammar::default();
    crate::asql_parser::parse_into(&encoded, &mut tree, "expression", &mut grammar).map_err(
        |e| {
            let term = text.trim();
            if role == "columns" && term.starts_with("*@") && crate::symbol(&term[2..]) {
                return Error::UnsupportedFeature(format!(
                    "column wildcard '{term}' is not available"
                ));
            }
            if role == "where" && term.starts_with("#ENV(") {
                return Error::Query("#ENV is expanded only in a formulaColumn sql_formula".into());
            }
            if role == "where"
                && term.starts_with("#TSQUERY(")
                && term.ends_with(')')
                && !term.contains(',')
            {
                return Error::UnsupportedFeature(
                    "macro #TSQUERY is not available in this release with a single argument".into(),
                );
            }
            diagnostic(
                text,
                role,
                &spans,
                &ends,
                Error::Query(format!("Parol {role}: {e}")),
            )
        },
    )?;
    let mut tape = Tape {
        source: text,
        layers: Default::default(),
        heads: Default::default(),
        kinds: vec![None; spans.len()],
        proofs: Default::default(),
        spans,
        ends,
    };
    let trace = std::env::var_os("ASQUEEL_PAROL_TRACE").is_some();
    for (index, (name, r, parent)) in tree.visited.into_iter().enumerate() {
        if trace && PRODUCTIONS.iter().any(|(n, _)| *n == name) {
            eprintln!("visit {role} {name}");
        }
        let kind = match name {
            "Columns" => Kind::Columns,
            "Where" => Kind::Where,
            "GroupBy" => Kind::GroupBy,
            "Having" => Kind::Having,
            "OrderBy" => Kind::OrderBy,
            "Formula" => Kind::Formula,
            "Projection" => {
                if r.len() == 1 && tape.text(r.start) == "*" {
                    tape.kinds[r.start] = Some((Kind::Wildcard, r.start));
                }
                Kind::Projection
            }
            "Sort" => Kind::Sort,
            "Term" => Kind::Term,
            "Selector" | "Rows" => {
                if tape.text(r.start) == "@" {
                    tape.kinds[r.start] = Some((Kind::SelectorMark, r.start));
                }
                Kind::Selector
            }
            "SelectorGroup" => Kind::SelectorGroup,
            "Terms" => Kind::Terms,
            "Options" | "RowOptions" => Kind::Options,
            "ChoiceOption" | "RowOption" => Kind::ChoiceOption,
            "ScalarCall" => Kind::ScalarCall,
            "Operand" => Kind::Operand,
            "Numeric" => Kind::Numeric,
            "OperandOpt" if !r.is_empty() => Kind::Distinct,

            "Item" => Kind::Item,
            "Measure" => Kind::Measure,
            "Pivot" => Kind::Pivot,
            "Dimension" => Kind::Dimension,
            "Part" => Kind::Part,
            "Domain" => Kind::Domain,
            "Integers" => Kind::Integers,
            "Integer" => Kind::Integer,
            "Labels" => Kind::Labels,
            "Slice" => Kind::Slice,
            "Interval" => Kind::Interval,

            "TermOpt" if !r.is_empty() => Kind::Direction,
            "SortOpt" if !r.is_empty() => Kind::NullPlacement,
            "Scalar" => Kind::Scalar,
            "Choice" => Kind::Choice,
            "ChoiceResult" => Kind::ChoiceResult,
            "Bundle" => Kind::Bundle,
            "BundleName" => Kind::BundleName,
            "Path" => Kind::Path,
            "Edge" => Kind::Edge,
            "Reference" => Kind::Reference,
            "Ordering" => Kind::Ordering,
            "OrderingGroup" => Kind::OrderingGroup,
            "Exists" => Kind::Exists,
            "Field" => Kind::Field,
            "Related" => Kind::Related,
            "Parameter" => Kind::Parameter,
            "Owner" => Kind::Owner,
            "NamedQuery" => Kind::NamedQuery,
            "Template" => Kind::Template,
            "Channel" => Kind::Channel,
            "Input" => Kind::Input,
            "RankArgs" => Kind::RankArgs,
            "Weights" => Kind::Weights,
            "Bound" => Kind::Bound,
            "Simple" => Kind::Simple,
            "Search" => Kind::Search,
            "Score" => Kind::Score,
            "Alias" => {
                // Keep the label separate, including its original quoting.
                Kind::Alias
            }
            "Bag" => {
                // Bag has its own optional AS WORD suffix in the EBNF.
                let close = tape.ends[r.start + 1];
                if close + 1 < r.end {
                    tape.kinds[close + 1] = Some((Kind::Alias, close + 1));
                }
                Kind::Bag
            }
            "Environment" => Kind::Environment,
            "Filter" => Kind::Macro,
            _ => continue,
        };
        let proof = trace.then(|| {
            tree.reductions[tree.first[index]..=index]
                .iter()
                .map(|(rule, _)| rule.clone())
                .collect()
        });
        if matches!(
            kind,
            Kind::Columns
                | Kind::Where
                | Kind::GroupBy
                | Kind::Having
                | Kind::OrderBy
                | Kind::Formula
                | Kind::Projection
                | Kind::Sort
                | Kind::Term
                | Kind::Selector
                | Kind::SelectorGroup
                | Kind::Terms
                | Kind::Options
                | Kind::ChoiceOption
                | Kind::ChoiceResult
                | Kind::Channel
                | Kind::Input
                | Kind::RankArgs
                | Kind::Weights
                | Kind::Bound
                | Kind::Simple
                | Kind::ScalarCall
                | Kind::Operand
                | Kind::Numeric
                | Kind::Distinct
                | Kind::Bundle
                | Kind::BundleName
                | Kind::Path
                | Kind::Edge
                | Kind::Related
                | Kind::Reference
                | Kind::Ordering
                | Kind::OrderingGroup
                | Kind::Item
                | Kind::Measure
                | Kind::Pivot
                | Kind::Dimension
                | Kind::Part
                | Kind::Domain
                | Kind::Integers
                | Kind::Integer
                | Kind::Labels
                | Kind::Slice
                | Kind::Interval
        ) {
            let layer = Layer {
                kind,
                end: r.end,
                proof,
            };
            if kind == Kind::Path && matches!(parent, Some("Scalar" | "Choice" | "Exists")) {
                tape.heads.insert(r.start, layer);
            } else {
                tape.layers.entry(r.start).or_default().push(layer);
            }
            continue;
        }
        if let Some(proof) = proof {
            tape.proofs.insert(r.start, proof);
        }
        let last = if kind == Kind::Alias {
            r.start
        } else {
            r.end - 1
        };
        tape.kinds[r.start] = Some((kind, last));
    }
    let mut roots = tape.nodes(1..tape.spans.len());
    if roots.len() != 1 {
        return Err(Error::Query(format!("Expected one Parol root for {role}")));
    }
    Ok(roots.pop().unwrap())
}
#[test]
fn retained_relation_paths() {
    let source = "'è',@first.@second.@third.id,@first.@second.sum($amount)";
    let clause = parse(source, "columns").unwrap();
    let reference = &clause.children[2].children[0];
    let related = reference.reference(source).unwrap();
    let suffix = related
        .path_suffix(source.find("@second").unwrap())
        .unwrap();
    let text = "@second.@third.id";
    suffix.related(text).unwrap();
    assert_eq!(suffix.text(text), text);
    assert_eq!(
        suffix.children[0]
            .edges()
            .iter()
            .map(|edge| edge.text(text))
            .collect::<Vec<_>>(),
        ["@second", "@third"]
    );
    assert!(related
        .path_suffix(source.find(".id").unwrap() + 1)
        .is_none());
    let mut scalar = clause.children[4].children[0].clone();
    let child = scalar.text(source);
    scalar.relocate(scalar.span.start, 0);
    let rest = scalar.path_suffix(child.find("@second").unwrap()).unwrap();
    let text = "@second.sum($amount)";
    assert_eq!(rest.head(text).unwrap(), ("@second", "sum"));
    assert_eq!(rest.args(text), "$amount");
    assert_eq!(scalar.head(child).unwrap(), ("@first.@second", "sum"));
    assert_eq!(
        scalar.call_path().path_text(child).unwrap(),
        "@first.@second"
    );
}

#[test]
fn syntax_spans() {
    let sql = r#"@invoices.sum(@lines.max($qty)), @invoices.@max($id).code, @invoices.aggregate(count() AS "uno", order_by='$id'),'à'"#;
    let projections = parse(sql, "columns").unwrap();
    assert_eq!(projections.kind, Kind::Columns);
    let nodes: Vec<_> = projections
        .children
        .iter()
        .filter(|n| n.kind == Kind::Projection)
        .collect();
    assert_eq!(nodes.len(), 4);
    assert_eq!(nodes[0].children[0].kind, Kind::Scalar);
    let call = &nodes[0].children[0].children[0];
    assert_eq!(call.kind, Kind::ScalarCall);
    assert_eq!(call.children[0].kind, Kind::Numeric);
    let operand = &call.children[1].children[0];
    assert_eq!(operand.kind, Kind::Operand);
    assert_eq!(operand.children[0].kind, Kind::Scalar);
    assert_eq!(nodes[1].children[0].kind, Kind::Choice);
    let selector = &nodes[1].children[0].children[0];
    assert_eq!(selector.kind, Kind::Selector);
    assert_eq!(selector.text(sql), "@max($id)");
    assert_eq!(selector.children[0].kind, Kind::SelectorGroup);
    assert_eq!(selector.children[1].children[0].kind, Kind::Terms);
    let qualified = parse("@invoices.@(order_by=$id, limit=1).code", "columns").unwrap();
    let selector = &qualified.children[0].children[0].children[0];
    assert_eq!(selector.kind, Kind::Selector);
    assert_eq!(selector.children[0].kind, Kind::SelectorMark);
    let options = &selector.children[1].children[0];
    assert_eq!(options.kind, Kind::Options);
    assert_eq!(options.children[0].children[2].kind, Kind::Terms);
    let output = &nodes[1].children[2];
    assert_eq!(output.kind, Kind::ChoiceResult);
    assert_eq!(output.children[0].kind, Kind::Word);
    assert_eq!(output.text(sql), "code");
    let nested = parse("@a.@max($id).@b.@min($id).@c.sum($qty)", "columns").unwrap();
    let result = &nested.children[0].children[2];
    assert_eq!(result.kind, Kind::ChoiceResult);
    assert_eq!(result.children[0].kind, Kind::Choice);
    assert_eq!(result.children[2].kind, Kind::ChoiceResult);
    assert_eq!(result.children[2].children[0].kind, Kind::Scalar);
    assert_eq!(nodes[1].text(sql), "@invoices.@max($id).code");
    let bundle = &nodes[2].children[0];
    assert_eq!(bundle.kind, Kind::Bundle);
    let [path, name, args] = bundle.children.as_slice() else {
        panic!("missing bundle nodes")
    };
    assert_eq!(path.kind, Kind::Path);
    let order = &args.children[2].children[0];
    assert_eq!(order.kind, Kind::Ordering);
    let literal = &order.children[2];
    assert_eq!(literal.kind, Kind::OrderingGroup);
    assert_eq!(literal.text(sql), "'$id'");
    assert_eq!(name.kind, Kind::BundleName);
    assert_eq!(args.kind, Kind::Group);
    assert_eq!(nodes[3].text(sql), "'à'");
    assert!(parse("@invoices.sum($qty", "columns").is_err());
    for invalid in ["#TSRANK(flag)", "#TSRANK(1.5)", "#TSRANK([1,2,x,4],8)"] {
        assert!(parse(invalid, "columns").is_err(), "{invalid}");
    }
}

#[test]
fn slice_nodes_keep_source_positions() {
    let sql = "'è',$surname[0:1] AS letter,@customer.surname[-4:],UPPER($name)[ - 2 ][:]";
    let clause = parse(sql, "columns").unwrap();
    let projections: Vec<_> = clause
        .children
        .iter()
        .filter(|n| n.kind == Kind::Projection)
        .collect();
    assert_eq!(projections.len(), 4);

    let term = &projections[1].children;
    assert_eq!(term[0].kind, Kind::Reference);
    assert_eq!(term[1].kind, Kind::Slice);
    assert_eq!(term[1].text(sql), "[0:1]");
    assert_eq!(term[1].span.start, sql.find("[0:1]").unwrap());
    assert_eq!(term[2].kind, Kind::Alias);
    let list = &term[1].children[0];
    assert_eq!(list.kind, Kind::List);
    let interval = &list.children[0];
    assert_eq!(interval.kind, Kind::Interval);
    assert_eq!(
        interval
            .children
            .iter()
            .map(|n| (n.kind, n.text(sql)))
            .collect::<Vec<_>>(),
        [
            (Kind::Integer, "0"),
            (Kind::Native, ":"),
            (Kind::Integer, "1")
        ]
    );

    let open = &projections[2].children[1].children[0].children[0];
    assert_eq!(open.text(sql), "-4:");
    assert_eq!(open.children.len(), 2);

    // Two slices follow the call. The first holds an integer.
    let chained = &projections[3].children;
    assert_eq!(chained.len(), 4);
    assert_eq!(chained[2].children[0].children[0].kind, Kind::Integer);
    assert_eq!(chained[3].text(sql), "[:]");
}

#[test]
fn slices_need_an_adjacent_logical_operand_and_integer_bounds() {
    fn slices(nodes: &[Node]) -> usize {
        nodes
            .iter()
            .map(|n| usize::from(n.kind == Kind::Slice) + slices(&n.children))
            .sum()
    }
    for (sql, count) in [
        ("$code[0]", 1),
        ("'text'[1:]", 1),
        ("COALESCE($code[0:2],'x')", 1),
        ("@orders.@max($id).code[:3]", 1),
        ("@orders.max($code[0:3])[1]", 2),
        // These brackets stay native SQL.
        ("ARRAY[1,2][1]", 0),
        ("tags[1]", 0),
        ("$id::text[]", 0),
        ("$code [0:1]", 0),
        ("$code/* note */[0:1]", 0),
        ("$code[0:4:2]", 0),
        ("$code[::2]", 0),
        ("$code[first]", 0),
        ("$code[:stop]", 0),
        ("$code[1.5]", 0),
        ("$data['key']", 0),
        ("'$code[0:1]'", 0),
        ("1 /* $code[0:1] */", 0),
        ("@invoices.aggregate(count() AS n,pivot=($qty,[1:3]))", 0),
    ] {
        let clause = parse(sql, "columns").unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(slices(&clause.children), count, "{sql}");
    }
    assert!(parse("$code[0:1", "columns").is_err());
}

#[test]
fn native_clauses_do_not_supply_logical_evidence() {
    for (role, kind, sql) in [
        ("columns", Kind::Columns, "ABS(1), 'text'"),
        ("where", Kind::Where, "ABS(1) > 0"),
        ("having", Kind::Having, "COUNT(*) > 0"),
        ("formula", Kind::Formula, "COALESCE(NULL, 1)"),
        ("group_by", Kind::GroupBy, "ABS(1), 2"),
        ("order_by", Kind::OrderBy, r#""id" DESC NULLS FIRST"#),
    ] {
        let native = parse(sql, role).unwrap();
        assert_eq!(native.kind, kind);
        assert!(!native.logical(), "{role}: {sql}");
        for literal in [
            "$tag$@items.count(), $id #ENV(missing) :hidden '$tag$",
            r"E'it\'s @items.count(), $id #ENV(missing) :hidden'",
        ] {
            let opaque = parse(literal, role).unwrap();
            assert_eq!(opaque.kind, kind);
            assert!(!opaque.logical(), "{role}: {literal}");
        }
        let logical = parse("$id", role).unwrap();
        assert_eq!(logical.kind, kind);
        assert!(logical.logical(), "{role}");
    }
}

impl Node {
    /// A named selection splits a validated reference or call path. The
    /// suffix is a child expression, not a new grammar reduction.
    pub(crate) fn path_suffix(&self, start: usize) -> Option<Self> {
        let mut suffix = self.clone();
        let path = match &mut suffix.call_path {
            Some(path) => path.as_mut(),
            None => suffix.children.first_mut()?,
        };
        if !path.edges().iter().any(|e| e.span.start == start) {
            return None;
        }
        // Keep the original separators and terminals. The shortened
        // reductions were not parsed separately and carry no new proof.
        fn trim_prefix(path: &mut Node, start: usize) {
            path.proof = None;
            path.span.start = start;
            path.body.start = start;
            let edge = path.children.last_mut().unwrap();
            edge.proof = None;
            if edge.span.start == start {
                let edge = path.children.pop().unwrap();
                path.children = vec![edge];
            } else {
                trim_prefix(&mut path.children[0], start);
            }
        }
        trim_prefix(path, start);
        suffix.proof = None;
        suffix.span.start = start;
        if suffix.kind == Kind::Related {
            suffix.body.start = start;
        }
        suffix.relocate(start, 0);
        Some(suffix)
    }

    /// The grammar folds a sequence leftwards. Return its original edges in
    /// source order without tokenising their text a second time.
    pub fn edges(&self) -> Vec<&Node> {
        debug_assert_eq!(self.kind, Kind::Path);
        let mut path = self;
        let mut edges = Vec::new();
        while let [prefix, _, edge] = path.children.as_slice() {
            edges.push(edge);
            path = prefix;
        }
        edges.push(&path.children[0]);
        edges.reverse();
        edges
    }

    pub fn call_path(&self) -> &Node {
        self.call_path.as_deref().expect("Parol call has a path")
    }

    /// Move a retained subtree into a generated child SELECT. All positions
    /// are byte offsets, including nested groups and quoted selector terms.
    pub(crate) fn relocate(&mut self, from: usize, to: usize) {
        let shift = |r: &mut Range<usize>| {
            *r = (r.start - from + to)..(r.end - from + to);
        };
        shift(&mut self.span);
        shift(&mut self.body);
        if let Some(path) = &mut self.call_path {
            path.relocate(from, to);
        }
        for child in &mut self.children {
            child.relocate(from, to);
        }
    }

    fn logical(&self) -> bool {
        match self.kind {
            Kind::Native
            | Kind::Word
            | Kind::Comma
            | Kind::Quoted
            | Kind::Direction
            | Kind::NullPlacement
            | Kind::Empty => false,
            Kind::Columns
            | Kind::Projection
            | Kind::OrderBy
            | Kind::GroupBy
            | Kind::Having
            | Kind::Where
            | Kind::Formula
            | Kind::Term
            | Kind::Sort
            | Kind::Group
            | Kind::List => self.children.iter().any(Node::logical),
            _ => true,
        }
    }
    pub fn interpreted(&self) {
        if let Some(proof) = &self.proof {
            if !self.logical() {
                return;
            }
            for (i, rule) in proof.iter().enumerate() {
                let relation = if i + 1 == proof.len() {
                    "direct"
                } else {
                    "inside"
                };
                eprintln!("semantic {relation} {:?} {rule}", self.kind);
            }
        }
    }
    pub fn text<'s>(&self, s: &'s str) -> &'s str {
        &s[self.span.clone()]
    }
    pub fn args<'s>(&self, s: &'s str) -> &'s str {
        s[self.body.clone()].trim()
    }
    pub fn path_text<'s>(&self, s: &'s str) -> Result<&'s str, Error> {
        let invalid = || Error::Expression(self.text(s).into());
        if self.kind != Kind::Path {
            return Err(invalid());
        }
        let edge = match self.children.as_slice() {
            [edge] => edge,
            [prefix, dot, edge] if dot.text(s) == "." => {
                prefix.path_text(s)?;
                edge
            }
            _ => return Err(invalid()),
        };
        let [mark, name] = edge.children.as_slice() else {
            return Err(invalid());
        };
        if edge.kind != Kind::Edge || mark.text(s) != "@" || name.text(s).is_empty() {
            return Err(invalid());
        }
        edge.interpreted();
        self.interpreted();
        Ok(self.text(s))
    }

    pub fn reference<'n>(&'n self, s: &str) -> Result<&'n Node, Error> {
        let invalid = || Error::Expression(self.text(s).into());
        let [value] = self.children.as_slice() else {
            return Err(invalid());
        };
        if self.kind != Kind::Reference {
            return Err(invalid());
        }
        match value.kind {
            Kind::Field if value.text(s).starts_with('$') => value.interpreted(),
            Kind::Related => value.related(s)?,
            _ => return Err(invalid()),
        }
        self.interpreted();
        Ok(value)
    }

    pub fn related(&self, s: &str) -> Result<(), Error> {
        let [path, dot, field] = self.children.as_slice() else {
            return Err(Error::Expression(self.text(s).into()));
        };
        if self.kind != Kind::Related || dot.text(s) != "." || field.text(s).is_empty() {
            return Err(Error::Expression(self.text(s).into()));
        }
        path.path_text(s)?;
        self.interpreted();
        Ok(())
    }

    /// The `@(...)` that restricts the rows of an aggregate.
    pub fn row_filter(&self) -> Option<&Node> {
        self.children
            .iter()
            .find(|n| n.kind == Kind::Selector)
            .filter(|_| matches!(self.kind, Kind::Scalar | Kind::Bundle))
    }

    pub fn head<'s>(&self, s: &'s str) -> Result<(&'s str, &'s str), Error> {
        let invalid = || Error::Expression(self.text(s).into());
        let path = self.call_path.as_ref().ok_or_else(invalid)?;
        if let (Kind::Scalar, [_, _, call]) = (self.kind, self.children.as_slice()) {
            let function = call.children.first().ok_or_else(invalid)?;
            return Ok((path.text(s), function.text(s)));
        }
        let op = s[path.span.end..self.body.start - 1]
            .trim()
            .strip_prefix('.')
            .ok_or_else(invalid)?;
        Ok((path.text(s), op))
    }
}

pub(crate) fn fragment<'s>(s: &'s str, nodes: &[Node]) -> &'s str {
    match (nodes.first(), nodes.last()) {
        (Some(a), Some(b)) => &s[a.span.start..b.span.end],
        _ => "",
    }
}
pub(crate) fn parts(nodes: &[Node]) -> impl Iterator<Item = &[Node]> {
    nodes.split(|n| n.kind == Kind::Comma)
}

#[test]
fn canonical_cases() {
    let data = include_str!("../tests/parol_cases.tsv");
    let mut failures = Vec::new();
    for (i, line) in data.lines().enumerate() {
        let mut cols = line.splitn(3, '\t');
        let role = cols.next().unwrap();
        let kind = cols.next().unwrap();
        let sql = cols.next().unwrap();
        eprintln!("probe {} {role} {kind}", i + 1);
        let result = parse(sql, role);
        eprintln!("accepted {}", result.is_ok());
        let good = match kind {
            "valid" | "stress" | "sql" | "postgres" | "demo" | "control" | "shadow" => Some(true),
            "invalid" => Some(false),
            _ => None,
        };
        if good.is_some_and(|ok| ok != result.is_ok()) {
            failures.push(format!(
                "{}: {sql} {:?}",
                i + 1,
                result
                    .err()
                    .map(|e| format!("{e:?}").chars().take(120).collect::<String>())
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Rename one field or edge without changing the generated terminal stream.
/// Keep only the reductions actually enclosing that occurrence.
#[cfg(test)]
fn reference_probes(
    case: usize,
    role: &str,
    sql: &str,
    encoded: &str,
    spans: &[Range<usize>],
    tree: &Tree,
) {
    for (index, (rule, range)) in tree.reductions.iter().enumerate() {
        let kind = rule.split_once(':').unwrap().0;
        match kind {
            "Edge" | "Field" | "Related" => {}
            "Simple" | "OwnerGroup" | "ChoiceResult" if range.len() == 1 => {}
            _ => continue,
        }
        let span = spans[range.end - 1].clone();
        let mut changed = sql.to_owned();
        changed.replace_range(span, "missing_probe_field");
        let (tokens, _, _) = lexer::encode(&changed, role).unwrap();
        assert_eq!(
            tokens, encoded,
            "semantic mutation changed syntax in {case}"
        );
        let ancestors = tree
            .reductions
            .iter()
            .enumerate()
            .skip(index)
            .filter(|(i, _)| tree.first[*i] <= index)
            .map(|(_, (r, _))| r)
            .take_while(|r| !r.starts_with("Entry"))
            .collect::<Vec<_>>();
        eprintln!(
            "reference_probe {}",
            serde_json::json!({"case":case,"role":role,"text":changed,"node":index,"path":ancestors})
        );
    }
}

/// Mutate actual terminals in each observed reduction. Rejection here only
/// checks the generated grammar, independently of lexing, SQL and semantics.
#[test]
fn branch_mutations() {
    use std::collections::BTreeMap;
    let corpus = include_str!("../tests/parol_cases.tsv");
    let mut witnesses = BTreeMap::new();
    for (i, line) in corpus.lines().enumerate() {
        let mut cols = line.splitn(3, '\t');
        let role = cols.next().unwrap();
        if matches!(
            cols.next().unwrap(),
            "invalid" | "reject" | "broken" | "semantic"
        ) {
            continue;
        }
        let sql = cols.next().unwrap();
        let Ok((encoded, spans, _)) = lexer::encode(sql, role) else {
            continue;
        };
        let mut tree = Tree {
            trace: true,
            ..Tree::default()
        };
        if crate::asql_parser::parse_into(&encoded, &mut tree, "probe", &mut AsqlGrammar::default())
            .is_err()
        {
            continue;
        }
        reference_probes(i + 1, role, sql, &encoded, &spans, &tree);
        for (rule, r) in tree.reductions {
            if rule.starts_with("Entry") || rule.starts_with(':') || witnesses.contains_key(&rule) {
                continue;
            }
            let mut failed = None;
            let position = r.start * 4;
            for key in [
                "DIGITS",
                "FIELD_NAME",
                "AS",
                ",",
                "@min",
                "LABEL",
                "SQL_TOKEN",
            ] {
                let Some(code) = terminal(key) else { continue };
                let mut changed = encoded.clone();
                changed.replace_range(position..position + if r.is_empty() { 0 } else { 4 }, code);
                if crate::asql_parser::parse_into(
                    &changed,
                    &mut Tree::default(),
                    "mutation",
                    &mut AsqlGrammar::default(),
                )
                .is_err()
                {
                    failed = Some((
                        i + 1,
                        r.start,
                        if r.is_empty() { "insert" } else { "replace" },
                        key,
                    ));
                    break;
                }
            }
            if let Some(w) = failed {
                witnesses.insert(rule, w);
            }
        }
    }
    for (rule, (case, index, operation, key)) in &witnesses {
        eprintln!("negative {case} {index} {operation} {key} {rule}");
    }
    assert!(witnesses.len() >= PRODUCTIONS.len());
}

#[cfg(test)]
mod row_filters;
