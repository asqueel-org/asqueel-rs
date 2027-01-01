//! Read the Parol nodes of one clause into its meaning.
//!
//! Each condition of AND, OR and NOT is read separately. A condition that these
//! rules do not cover becomes `Expr::Opaque` with its authored text.
use super::meaning::*;
use super::{Analyzer, Scope};
use crate::asql_grammar::{parse, Kind, Node};
use crate::Dialect;

type Nodes<'n> = [&'n Node];

/// A scope and the authored text that the nodes refer to.
#[derive(Clone, Copy)]
pub(super) struct Place<'p, 'a> {
    pub scope: &'p Scope<'a>,
    pub sql: &'p str,
}

/// Longer operators first. The grammar returns one node for each character.
const OPERATORS: &[&str] = &[
    "->>", "#>>", "!~*", "->", "#>", "@>", "<@", "@@", "@?", "||", "&&", "?|", "?&", ">=", "<=",
    "<>", "!=", "~*", "!~", "::", ">", "<", "=", "+", "-", "*", "/", "%", "^", "~", "&", "|", "#",
    "?",
];
const COMPARISONS: &[&str] = &["=", "<>", "!=", "<", "<=", ">", ">="];
const ARITHMETIC: &[&str] = &["+", "-", "*", "/", "%"];
/// Binary operators from the lowest precedence to the highest.
const LEVELS: [&[&str]; 3] = [
    &[
        "||", "->", "->>", "#>", "#>>", "@>", "<@", "&&", "~", "~*", "!~", "!~*",
    ],
    &["+", "-"],
    &["*", "/", "%"],
];
const AGGREGATES: &[&str] = &[
    "COUNT",
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "STRING_AGG",
    "GROUP_CONCAT",
    "ARRAY_AGG",
    "JSON_AGG",
    "JSONB_AGG",
    "BOOL_AND",
    "BOOL_OR",
    "EVERY",
    "STDDEV",
    "STDDEV_POP",
    "STDDEV_SAMP",
    "VARIANCE",
    "VAR_POP",
    "VAR_SAMP",
];
const WINDOW_FUNCTIONS: &[&str] = &[
    "ROW_NUMBER",
    "RANK",
    "DENSE_RANK",
    "PERCENT_RANK",
    "CUME_DIST",
    "NTILE",
    "LAG",
    "LEAD",
    "FIRST_VALUE",
    "LAST_VALUE",
    "NTH_VALUE",
];
/// Values that SQL writes without parentheses.
const CLOCK: &[&str] = &[
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "LOCALTIMESTAMP",
];
/// Functions that return a set of rows.
const SETS: &[&str] = &["GENERATE_SERIES", "UNNEST"];
/// Scalar functions whose name states the operation.
const FUNCTIONS: &[&str] = &[
    "ABS",
    "AGE",
    "CEIL",
    "CEILING",
    "CHAR_LENGTH",
    "COALESCE",
    "CONCAT",
    "CONCAT_WS",
    "DATE",
    "DATE_PART",
    "DATE_TRUNC",
    "EXP",
    "FLOOR",
    "GREATEST",
    "GROUPING",
    "IFNULL",
    "INITCAP",
    "LEAST",
    "LEFT",
    "LENGTH",
    "LN",
    "LOWER",
    "LPAD",
    "LTRIM",
    "MOD",
    "NOW",
    "NULLIF",
    "POWER",
    "REPLACE",
    "RIGHT",
    "ROUND",
    "RPAD",
    "RTRIM",
    "SIGN",
    "SQRT",
    "STRFTIME",
    "STRPOS",
    "SUBSTR",
    "SUBSTRING",
    "TO_CHAR",
    "TO_DATE",
    "TO_NUMBER",
    "TO_TIMESTAMP",
    "TRANSLATE",
    "TRIM",
    "TRUNC",
    "UPPER",
];
/// Words before a parenthesis that do not name a function.
const RESERVED: &[&str] = &[
    "ALL", "ANY", "ARRAY", "EXISTS", "IN", "INTERVAL", "ROW", "SELECT", "SOME", "VALUES",
];
/// Words that give an argument list a syntax of its own.
const ARGUMENT_WORDS: &[&str] = &[
    "BOTH",
    "FOR",
    "FROM",
    "IN",
    "LEADING",
    "ORDER",
    "PLACING",
    "SEPARATOR",
    "TRAILING",
    "USING",
];

fn comment(sql: &str, node: &Node) -> bool {
    node.kind == Kind::Native && node.text(sql).starts_with(['-', '/']) && node.text(sql).len() > 1
}

/// The nodes without comments.
pub(super) fn kept<'n>(sql: &str, nodes: &'n [Node]) -> Vec<&'n Node> {
    nodes.iter().filter(|node| !comment(sql, node)).collect()
}

fn source<'s>(sql: &'s str, nodes: &Nodes<'_>) -> &'s str {
    match (nodes.first(), nodes.last()) {
        (Some(first), Some(last)) => &sql[first.span.start..last.span.end],
        _ => "",
    }
}

/// An SQL word in upper case. Other nodes give an empty text.
fn keyword(sql: &str, node: &Node) -> String {
    match node.kind {
        Kind::Word | Kind::Alias => node.text(sql).to_ascii_uppercase(),
        _ => String::new(),
    }
}

/// The text of a quoted name or literal, without its quotes.
pub(super) fn unquoted(text: &str) -> String {
    let Some(quote) = text.chars().next() else {
        return String::new();
    };
    let close = match quote {
        '[' => ']',
        '"' | '`' | '\'' => quote,
        _ => return text.to_owned(),
    };
    let inner = text.strip_prefix(quote).unwrap_or(text);
    let inner = inner.strip_suffix(close).unwrap_or(inner);
    inner.replace(&format!("{close}{close}"), &close.to_string())
}

/// Find the first of `words` outside CASE ... END.
fn find_word(sql: &str, nodes: &Nodes<'_>, words: &[&str]) -> Option<(usize, String)> {
    let mut cases = 0_usize;
    for (index, node) in nodes.iter().enumerate() {
        let word = keyword(sql, node);
        match word.as_str() {
            "CASE" => cases += 1,
            "END" => cases = cases.saturating_sub(1),
            found if cases == 0 && words.contains(&found) => return Some((index, found.into())),
            _ => (),
        }
    }
    None
}

/// Split at AND or OR, outside CASE ... END. The AND of BETWEEN is not a separator.
fn split_word<'s, 'n>(sql: &str, nodes: &'s Nodes<'n>, separator: &str) -> Vec<&'s Nodes<'n>> {
    let (mut start, mut cases, mut ranges) = (0_usize, 0_usize, 0_usize);
    let mut parts = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        match keyword(sql, node).as_str() {
            "CASE" => cases += 1,
            "END" => cases = cases.saturating_sub(1),
            _ if cases > 0 => (),
            "BETWEEN" => ranges += 1,
            "AND" if ranges > 0 => ranges -= 1,
            word if word == separator => {
                parts.push(&nodes[start..index]);
                start = index + 1;
            }
            _ => (),
        }
    }
    parts.push(&nodes[start..]);
    parts
}

/// The operator at one position and its number of nodes.
fn operator(sql: &str, nodes: &Nodes<'_>, at: usize) -> Option<(&'static str, usize)> {
    let mut end = nodes[at].span.start;
    let mut text = String::new();
    let mut found = None;
    for (index, node) in nodes[at..].iter().enumerate().take(3) {
        if node.kind != Kind::Native || node.span.start != end {
            break;
        }
        text.push_str(node.text(sql));
        end = node.span.end;
        if let Some(name) = OPERATORS.iter().find(|name| **name == text) {
            found = Some((*name, index + 1));
        }
    }
    found
}

/// Split at the last binary operator of `wanted`.
fn split_operator<'s, 'n>(
    sql: &str,
    nodes: &'s Nodes<'n>,
    wanted: &[&str],
) -> Option<(&'s Nodes<'n>, &'static str, &'s Nodes<'n>)> {
    let (mut index, mut cases, mut operand) = (0_usize, 0_usize, false);
    let mut found = None;
    while index < nodes.len() {
        match keyword(sql, nodes[index]).as_str() {
            "CASE" => cases += 1,
            "END" => cases = cases.saturating_sub(1),
            _ => (),
        }
        match operator(sql, nodes, index) {
            Some((name, width)) => {
                if operand && cases == 0 && wanted.contains(&name) {
                    found = Some((index, name, width));
                }
                operand = false;
                index += width;
            }
            None => {
                operand = true;
                index += 1;
            }
        }
    }
    found.map(|(index, name, width)| (&nodes[..index], name, &nodes[index + width..]))
}

fn split_comma<'s, 'n>(nodes: &'s Nodes<'n>) -> Vec<&'s Nodes<'n>> {
    if nodes.is_empty() {
        return Vec::new();
    }
    nodes.split(|node| node.kind == Kind::Comma).collect()
}

fn comparison(name: &str) -> Comparison {
    match name {
        "=" => Comparison::Equal,
        "<" => Comparison::Less,
        "<=" => Comparison::AtMost,
        ">" => Comparison::Greater,
        ">=" => Comparison::AtLeast,
        _ => Comparison::Different,
    }
}

/// The nodes of one macro argument.
fn argument<'n>(sql: &str, nodes: &Nodes<'n>) -> Vec<&'n Node> {
    let mut nodes = nodes.to_vec();
    while let [node] = nodes.as_slice() {
        if !matches!(node.kind, Kind::Bound | Kind::Simple) {
            break;
        }
        nodes = kept(sql, &node.children);
    }
    nodes
}

impl<'a> Analyzer<'a> {
    pub(super) fn opaque(&mut self, text: &str) -> Expr {
        let text = text.trim().to_owned();
        self.report(Issue::Fragment(text.clone()));
        Expr::Opaque(text)
    }

    /// Read one complete text as a condition or a value.
    pub(super) fn text(&mut self, scope: &Scope<'a>, sql: &str, role: &str) -> Expr {
        match parse(sql, role) {
            Ok(root) => {
                let nodes = kept(sql, &root.children);
                self.expression(Place { scope, sql }, &nodes)
            }
            Err(_) => self.opaque(sql),
        }
    }

    pub(super) fn sort_text(&mut self, scope: &Scope<'a>, sql: &str) -> Vec<Sort> {
        match parse(sql, "order_by") {
            Ok(root) => self.sorts(Place { scope, sql }, &root.children, false),
            Err(_) => vec![Sort {
                value: self.opaque(sql),
                descending: false,
                nulls_first: None,
            }],
        }
    }

    fn sorts(&mut self, at: Place<'_, 'a>, nodes: &[Node], descending: bool) -> Vec<Sort> {
        nodes
            .iter()
            .filter(|node| matches!(node.kind, Kind::Sort | Kind::Term))
            .map(|node| self.sort(at, node, descending))
            .collect()
    }

    fn sort(&mut self, at: Place<'_, 'a>, node: &Node, mut descending: bool) -> Sort {
        let (term, nulls) = match (node.kind, node.children.as_slice()) {
            (Kind::Sort, [term, rest @ ..]) => (term, rest.last()),
            _ => (node, None),
        };
        let mut nodes = kept(at.sql, &term.children);
        if let Some(last) = nodes.last().filter(|node| node.kind == Kind::Direction) {
            descending = last.text(at.sql).eq_ignore_ascii_case("DESC");
            nodes.pop();
        }
        Sort {
            value: self.term(at, &nodes),
            descending,
            nulls_first: nulls
                .map(|node| node.text(at.sql).to_ascii_uppercase())
                .map(|text| text.contains("FIRST")),
        }
    }

    /// The ORDER BY of an aggregate or a window. The grammar keeps it as words.
    fn word_sorts(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Vec<Sort> {
        let mut sorts = Vec::new();
        for mut part in split_comma(nodes) {
            let mut nulls_first = None;
            if let [rest @ .., nulls, place] = part {
                if keyword(at.sql, nulls) == "NULLS" {
                    nulls_first = Some(keyword(at.sql, place) == "FIRST");
                    part = rest;
                }
            }
            let mut descending = false;
            if let [rest @ .., direction] = part {
                let word = keyword(at.sql, direction);
                if matches!(word.as_str(), "ASC" | "DESC") {
                    descending = word == "DESC";
                    part = rest;
                }
            }
            sorts.push(Sort {
                value: self.expression(at, part),
                descending,
                nulls_first,
            });
        }
        sorts
    }

    /// A sort or group term. An integer is the position of a result column.
    pub(super) fn term(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Expr {
        if let [node] = nodes {
            let text = node.text(at.sql);
            if !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit()) {
                return Expr::Position(text.into());
            }
        }
        self.expression(at, nodes)
    }

    /// Read a condition or a value. An uncovered part becomes opaque.
    pub(super) fn expression(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Expr {
        let parts = split_word(at.sql, nodes, "OR");
        if parts.len() > 1 {
            return Expr::Any(self.expressions(at, &parts));
        }
        let parts = split_word(at.sql, nodes, "AND");
        if parts.len() > 1 {
            return Expr::All(self.expressions(at, &parts));
        }
        if let [first, rest @ ..] = nodes {
            if keyword(at.sql, first) == "NOT" && !rest.is_empty() {
                return Expr::Not(Box::new(self.expression(at, rest)));
            }
        }
        match self.predicate(at, nodes) {
            Some(value) => value,
            None => self.opaque(source(at.sql, nodes)),
        }
    }

    fn expressions(&mut self, at: Place<'_, 'a>, parts: &[&Nodes<'_>]) -> Vec<Expr> {
        parts.iter().map(|part| self.expression(at, part)).collect()
    }

    fn predicate(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Option<Expr> {
        let words = &["IS", "IN", "LIKE", "ILIKE", "BETWEEN"];
        if let Some((index, word)) = find_word(at.sql, nodes, words) {
            let (mut left, right) = (&nodes[..index], &nodes[index + 1..]);
            let (test, negated) = if word == "IS" {
                self.state(at, right)?
            } else {
                let mut negated = false;
                if let [rest @ .., last] = left {
                    if keyword(at.sql, last) == "NOT" {
                        (left, negated) = (rest, true);
                    }
                }
                (self.membership(at, &word, right)?, negated)
            };
            return Some(Expr::Check {
                subject: Box::new(self.operand(at, left, 0)?),
                test,
                negated,
            });
        }
        let Some((left, name, right)) = split_operator(at.sql, nodes, COMPARISONS) else {
            return self.operand(at, nodes, 0);
        };
        let subject = Box::new(self.operand(at, left, 0)?);
        if let [quantifier, group] = right {
            let word = keyword(at.sql, quantifier);
            if group.kind == Kind::Group && matches!(word.as_str(), "ANY" | "SOME" | "ALL") {
                let list = self.list(at, group)?.pop()?;
                return Some(Expr::Quantified(
                    comparison(name),
                    subject,
                    word == "ALL",
                    Box::new(list),
                ));
            }
        }
        let object = Box::new(self.operand(at, right, 0)?);
        Some(Expr::Compare(comparison(name), subject, object))
    }

    /// The test after IS.
    fn state(&mut self, at: Place<'_, 'a>, mut nodes: &Nodes<'_>) -> Option<(Test, bool)> {
        let mut negated = false;
        if let [first, rest @ ..] = nodes {
            if keyword(at.sql, first) == "NOT" {
                (nodes, negated) = (rest, true);
            }
        }
        let words: Vec<_> = nodes.iter().map(|node| keyword(at.sql, node)).collect();
        let words: Vec<_> = words.iter().map(String::as_str).collect();
        let test = match words.as_slice() {
            ["NULL" | "UNKNOWN"] => Test::Null,
            ["TRUE"] => Test::True,
            ["FALSE"] => Test::False,
            ["DISTINCT", "FROM", ..] => {
                Test::DifferentOrNull(Box::new(self.operand(at, &nodes[2..], 0)?))
            }
            _ => return None,
        };
        Some((test, negated))
    }

    fn membership(&mut self, at: Place<'_, 'a>, word: &str, nodes: &Nodes<'_>) -> Option<Test> {
        match word {
            "IN" => {
                let [node] = nodes else { return None };
                let items = match node.kind {
                    Kind::Parameter => vec![self.single(at, node)?],
                    Kind::Group => self.list(at, node)?,
                    _ => return None,
                };
                (!items.is_empty()).then_some(Test::In(items))
            }
            "BETWEEN" => {
                let (index, _) = find_word(at.sql, nodes, &["AND"])?;
                let low = self.operand(at, &nodes[..index], 0)?;
                let high = self.operand(at, &nodes[index + 1..], 0)?;
                Some(Test::Between(Box::new(low), Box::new(high)))
            }
            _ => {
                let (pattern, escape) = match find_word(at.sql, nodes, &["ESCAPE"]) {
                    Some((index, _)) => (&nodes[..index], Some(&nodes[index + 1..])),
                    None => (nodes, None),
                };
                let pattern = Box::new(self.operand(at, pattern, 0)?);
                let escape = match escape {
                    Some(nodes) => Some(Box::new(self.operand(at, nodes, 0)?)),
                    None => None,
                };
                Some(Test::Like {
                    pattern,
                    escape,
                    insensitive: word == "ILIKE",
                })
            }
        }
    }

    /// The values between parentheses. A SELECT is not a list.
    fn list(&mut self, at: Place<'_, 'a>, group: &Node) -> Option<Vec<Expr>> {
        let nodes = kept(at.sql, &group.children);
        let first = nodes.first().map(|node| keyword(at.sql, node));
        if first.is_some_and(|word| matches!(word.as_str(), "SELECT" | "WITH" | "VALUES")) {
            return None;
        }
        Some(self.expressions(at, &split_comma(&nodes)))
    }

    fn operand(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>, level: usize) -> Option<Expr> {
        let Some(names) = LEVELS.get(level) else {
            return self.unary(at, nodes);
        };
        let Some((left, name, right)) = split_operator(at.sql, nodes, names) else {
            return self.operand(at, nodes, level + 1);
        };
        if level == 0 {
            // MySQL reads || and && as OR and AND. SQLite gives || and -> a
            // higher precedence than arithmetic.
            let arithmetic = |part: &Nodes<'_>| split_operator(at.sql, part, ARITHMETIC).is_some();
            match at.scope.table.dialect {
                Dialect::Mysql if matches!(name, "||" | "&&") => return None,
                Dialect::Sqlite if arithmetic(left) || arithmetic(right) => return None,
                _ => (),
            }
        }
        let left = Box::new(self.operand(at, left, level)?);
        let right = Box::new(self.operand(at, right, level + 1)?);
        Some(Expr::Binary(name, left, right))
    }

    fn unary(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Option<Expr> {
        if nodes.is_empty() {
            return None;
        }
        match operator(at.sql, nodes, 0) {
            Some(("-", 1)) => Some(match self.unary(at, &nodes[1..])? {
                Expr::Literal(number) if number.starts_with(|c: char| c.is_ascii_digit()) => {
                    Expr::Literal(format!("-{number}"))
                }
                value => Expr::Negative(Box::new(value)),
            }),
            Some(("+", 1)) => self.unary(at, &nodes[1..]),
            _ => self.postfix(at, nodes),
        }
    }

    /// A value followed by `::type` or by slices.
    fn postfix(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Option<Expr> {
        if let Some((value, _, dtype)) = split_operator(at.sql, nodes, &["::"]) {
            let named = matches!(dtype.first()?.kind, Kind::Word);
            if !named
                || !dtype
                    .iter()
                    .all(|node| matches!(node.kind, Kind::Word | Kind::Group | Kind::List))
                || find_word(at.sql, dtype, &["AT", "COLLATE"]).is_some()
            {
                return None;
            }
            let value = self.postfix(at, value)?;
            return Some(Expr::Cast(
                Box::new(value),
                source(at.sql, dtype).to_owned(),
            ));
        }
        if let [rest @ .., last] = nodes {
            if last.kind == Kind::Slice {
                let value = self.postfix(at, rest)?;
                return Some(Expr::Slice(Box::new(value), last.text(at.sql).into()));
            }
        }
        self.primary(at, nodes)
    }

    fn primary(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Option<Expr> {
        match nodes {
            [] => None,
            [node] => self.single(at, node),
            [first, .., last]
                if keyword(at.sql, first) == "CASE" && keyword(at.sql, last) == "END" =>
            {
                self.case(at, &nodes[1..nodes.len() - 1])
            }
            [choice, dot, result] if choice.kind == Kind::Choice && dot.text(at.sql) == "." => {
                self.choice(at, choice, result)
            }
            [dtype, text]
                if text.kind == Kind::Quoted
                    && text.text(at.sql).starts_with('\'')
                    && matches!(
                        keyword(at.sql, dtype).as_str(),
                        "DATE" | "TIME" | "TIMESTAMP" | "INTERVAL"
                    ) =>
            {
                Some(Expr::Typed(
                    dtype.text(at.sql).to_ascii_lowercase(),
                    text.text(at.sql).into(),
                ))
            }
            [name, group] if name.kind == Kind::NamedQuery && group.kind == Kind::Group => {
                let op = name.text(at.sql).to_ascii_uppercase();
                if !matches!(
                    op.as_str(),
                    "#FORMAT" | "#REGEXP_MATCH" | "#REGEXP_REPLACE" | "#REGEXP_EXTRACT"
                ) {
                    return None;
                }
                Some(Expr::Call(op, self.list(at, group)?))
            }
            [name, group, rest @ ..] if name.kind == Kind::Word && group.kind == Kind::Group => {
                self.call(at, name, group, rest)
            }
            _ => None,
        }
    }

    fn single(&mut self, at: Place<'_, 'a>, node: &Node) -> Option<Expr> {
        let text = node.text(at.sql);
        match node.kind {
            Kind::Reference => self.single(at, node.reference(at.sql).ok()?),
            Kind::Field => self.field(at.scope, text.trim_start_matches('$')),
            Kind::Related => {
                let [path, _, field] = node.children.as_slice() else {
                    return None;
                };
                let (rows, scope) = self.rows(at, path)?;
                self.column(&scope, rows.path, field.text(at.sql))
            }
            Kind::Parameter => {
                let name = text.trim_start_matches(':');
                Some(Expr::Parameter(name.into(), at.scope.binding(name)))
            }
            Kind::Owner => {
                let name = text.split_once('.')?.1.trim_start_matches('$');
                Some(Expr::Outer(name.into()))
            }
            Kind::Exists => {
                let (mut rows, scope) = self.rows(at, node.call_path())?;
                let nodes = kept(at.sql, &node.children);
                if !nodes.is_empty() {
                    let place = Place {
                        scope: &scope,
                        sql: at.sql,
                    };
                    rows.conditions.push(self.expression(place, &nodes));
                }
                Some(Expr::Exists(rows))
            }
            Kind::Scalar => self.related(at, node),
            Kind::Group => {
                let mut items = self.list(at, node)?;
                match items.len() {
                    0 => None,
                    1 => items.pop(),
                    _ => Some(Expr::Tuple(items)),
                }
            }
            Kind::Quoted if text.starts_with('\'') => Some(Expr::Literal(text.into())),
            Kind::Quoted => {
                let name = unquoted(text);
                at.scope.outputs(&name, true).then_some(Expr::Output(name))
            }
            Kind::Word => match text.to_ascii_uppercase().as_str() {
                "NULL" => Some(Expr::Null),
                "TRUE" => Some(Expr::Bool(true)),
                "FALSE" => Some(Expr::Bool(false)),
                name if CLOCK.contains(&name) => Some(Expr::Call(name.into(), Vec::new())),
                _ if text.contains('\'') => Some(Expr::Literal(text.into())),
                _ => at
                    .scope
                    .outputs(text, false)
                    .then(|| Expr::Output(text.into())),
            },
            Kind::Native => {
                let number = text.trim_start_matches('.');
                let known = number.starts_with(|c: char| c.is_ascii_digit())
                    || text.starts_with('$') && text.len() > 1;
                known.then(|| Expr::Literal(text.into()))
            }
            Kind::Environment => {
                let key = kept(at.sql, &node.children);
                let key = key.first()?.text(at.sql);
                Some(Expr::Environment(unquoted(key)))
            }
            Kind::Template => {
                let items = kept(at.sql, &node.children);
                let parts = split_comma(&items);
                let (pattern, rest) = parts.split_first()?;
                let mut args = vec![Expr::Literal(source(at.sql, pattern).to_owned())];
                for part in rest {
                    let [expr @ .., _, label] = *part else {
                        return None;
                    };
                    args.push(Expr::Literal(label.text(at.sql).to_owned()));
                    args.push(self.expression(at, expr));
                }
                Some(Expr::Call("#TEMPLATE".into(), args))
            }
            Kind::Macro => self.filter_macro(at, node),
            _ => None,
        }
    }

    fn filter_macro(&mut self, at: Place<'_, 'a>, node: &Node) -> Option<Expr> {
        let nodes = kept(at.sql, &node.children);
        let parts: Vec<_> = split_comma(&nodes)
            .into_iter()
            .map(|part| argument(at.sql, part))
            .collect();
        let name = node.text(at.sql).to_ascii_uppercase();
        match parts.as_slice() {
            [value, low, high] if name.starts_with("#IN_RANGE") => Some(Expr::InRange(
                Box::new(self.operand(at, value, 0)?),
                Box::new(self.operand(at, low, 0)?),
                Box::new(self.operand(at, high, 0)?),
            )),
            [value, period] if name.starts_with("#PERIOD") => {
                let value = Box::new(self.operand(at, value, 0)?);
                let period = source(at.sql, period).trim_start_matches(':');
                Some(Expr::Period(value, period.into()))
            }
            _ => None,
        }
    }

    fn case(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Option<Expr> {
        let words = &["WHEN", "THEN", "ELSE"];
        let (first, _) = find_word(at.sql, nodes, words)?;
        let operand = match &nodes[..first] {
            [] => None,
            nodes => Some(Box::new(self.expression(at, nodes))),
        };
        let mut branches = Vec::new();
        let mut otherwise = None;
        let mut condition = None;
        let mut start = first;
        while start < nodes.len() {
            let word = keyword(at.sql, nodes[start]);
            let end = find_word(at.sql, &nodes[start + 1..], words)
                .map_or(nodes.len(), |(index, _)| start + 1 + index);
            let value = self.expression(at, &nodes[start + 1..end]);
            match word.as_str() {
                "WHEN" => condition = Some(value),
                "THEN" => branches.push((condition.take()?, value)),
                _ => otherwise = Some(Box::new(value)),
            }
            start = end;
        }
        Some(Expr::Case {
            operand,
            branches,
            otherwise,
        })
    }

    fn call(
        &mut self,
        at: Place<'_, 'a>,
        name: &Node,
        group: &Node,
        mut rest: &Nodes<'_>,
    ) -> Option<Expr> {
        let name = name.text(at.sql).to_ascii_uppercase();
        if RESERVED.contains(&name.as_str()) {
            return None;
        }
        let nodes = kept(at.sql, &group.children);
        let mut filter = None;
        if let [word, condition, tail @ ..] = rest {
            if keyword(at.sql, word) == "FILTER" && condition.kind == Kind::Group {
                let condition = kept(at.sql, &condition.children);
                let (first, condition) = condition.split_first()?;
                if keyword(at.sql, first) != "WHERE" {
                    return None;
                }
                filter = Some(Box::new(self.expression(at, condition)));
                rest = tail;
            }
        }
        let over = match rest {
            [] => None,
            [word, window] if keyword(at.sql, word) == "OVER" && window.kind == Kind::Group => {
                Some(kept(at.sql, &window.children))
            }
            _ => return None,
        };
        // SQLite also has scalar MIN and MAX with several arguments.
        let scalar = matches!(name.as_str(), "MIN" | "MAX") && split_comma(&nodes).len() > 1;
        let function = if AGGREGATES.contains(&name.as_str()) && !scalar {
            self.aggregated |= over.is_none();
            self.aggregate(at, name.clone(), &nodes, filter)?
        } else if filter.is_some() {
            return None;
        } else {
            if over.is_some() && !WINDOW_FUNCTIONS.contains(&name.as_str()) {
                return None;
            }
            self.function(at, name.clone(), &nodes, over.is_some())?
        };
        match over {
            Some(window) => self.window(at, function, &name, &window),
            None => Some(function),
        }
    }

    fn aggregate(
        &mut self,
        at: Place<'_, 'a>,
        function: String,
        mut nodes: &Nodes<'_>,
        filter: Option<Box<Expr>>,
    ) -> Option<Expr> {
        let mut distinct = false;
        if let [first, rest @ ..] = nodes {
            let word = keyword(at.sql, first);
            if matches!(word.as_str(), "DISTINCT" | "ALL") {
                (nodes, distinct) = (rest, word == "DISTINCT");
            }
        }
        let mut order = Vec::new();
        if let Some((index, _)) = find_word(at.sql, nodes, &["ORDER"]) {
            let by = nodes.get(index + 1)?;
            if keyword(at.sql, by) != "BY" {
                return None;
            }
            order = self.word_sorts(at, &nodes[index + 2..]);
            nodes = &nodes[..index];
        }
        let every_row = matches!(nodes, [node] if node.text(at.sql) == "*");
        if function != "COUNT" && (every_row || nodes.is_empty()) {
            return None;
        }
        let values = if every_row {
            Vec::new()
        } else {
            self.expressions(at, &split_comma(nodes))
        };
        Some(Expr::Aggregate {
            function,
            distinct,
            values,
            order,
            filter,
        })
    }

    fn function(
        &mut self,
        at: Place<'_, 'a>,
        name: String,
        nodes: &Nodes<'_>,
        window: bool,
    ) -> Option<Expr> {
        if name == "CAST" {
            let (index, _) = find_word(at.sql, nodes, &["AS"])?;
            let value = self.expression(at, &nodes[..index]);
            let dtype = source(at.sql, &nodes[index + 1..]).to_owned();
            return Some(Expr::Cast(Box::new(value), dtype));
        }
        if name == "EXTRACT" {
            let [part, from, value @ ..] = nodes else {
                return None;
            };
            if keyword(at.sql, from) != "FROM" {
                return None;
            }
            let part = unquoted(part.text(at.sql)).to_ascii_lowercase();
            return Some(Expr::Extract(part, Box::new(self.expression(at, value))));
        }
        if find_word(at.sql, nodes, ARGUMENT_WORDS).is_some() {
            return None;
        }
        self.expands |= SETS.contains(&name.as_str());
        let known = window
            || [FUNCTIONS, SETS]
                .iter()
                .any(|names| names.contains(&name.as_str()));
        if !known {
            self.report(Issue::Function(name.clone()));
        }
        let arguments = self.expressions(at, &split_comma(nodes));
        Some(Expr::Call(name, arguments))
    }

    fn window(
        &mut self,
        at: Place<'_, 'a>,
        function: Expr,
        name: &str,
        nodes: &Nodes<'_>,
    ) -> Option<Expr> {
        let frame_at = find_word(at.sql, nodes, &["ROWS", "RANGE", "GROUPS"]);
        let end = frame_at.as_ref().map_or(nodes.len(), |(index, _)| *index);
        let order_at = find_word(at.sql, &nodes[..end], &["ORDER"]).map(|(index, _)| index);
        let partition = match &nodes[..order_at.unwrap_or(end)] {
            [] => Vec::new(),
            [first, by, dimensions @ ..]
                if keyword(at.sql, first) == "PARTITION" && keyword(at.sql, by) == "BY" =>
            {
                self.expressions(at, &split_comma(dimensions))
            }
            _ => return None,
        };
        let order = match order_at {
            Some(index) if keyword(at.sql, nodes.get(index + 1)?) == "BY" => {
                self.word_sorts(at, &nodes[index + 2..end])
            }
            Some(_) => return None,
            None => Vec::new(),
        };
        let ranked = WINDOW_FUNCTIONS.contains(&name)
            && !matches!(name, "FIRST_VALUE" | "LAST_VALUE" | "NTH_VALUE");
        let frame = match frame_at {
            Some((index, unit)) => Some(self.frame(at, unit, &nodes[index + 1..])?),
            // SQL supplies this frame when the window has an order only.
            None if !order.is_empty() && !ranked => Some(Frame {
                unit: "RANGE".into(),
                start: Bound::First,
                end: Bound::Current,
            }),
            None => None,
        };
        Some(Expr::Window {
            function: Box::new(function),
            partition,
            order,
            frame,
        })
    }

    fn frame(&mut self, at: Place<'_, 'a>, unit: String, nodes: &Nodes<'_>) -> Option<Frame> {
        if let [first, bounds @ ..] = nodes {
            if keyword(at.sql, first) == "BETWEEN" {
                let (index, _) = find_word(at.sql, bounds, &["AND"])?;
                return Some(Frame {
                    unit,
                    start: self.bound(at, &bounds[..index])?,
                    end: self.bound(at, &bounds[index + 1..])?,
                });
            }
        }
        Some(Frame {
            unit,
            start: self.bound(at, nodes)?,
            end: Bound::Current,
        })
    }

    fn bound(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>) -> Option<Bound> {
        let [value @ .., side] = nodes else {
            return None;
        };
        let first = value.first().map(|node| keyword(at.sql, node))?;
        Some(match (first.as_str(), keyword(at.sql, side).as_str()) {
            ("CURRENT", "ROW") => Bound::Current,
            ("UNBOUNDED", "PRECEDING") => Bound::First,
            ("UNBOUNDED", "FOLLOWING") => Bound::Last,
            (_, "PRECEDING") => Bound::Before(Box::new(self.operand(at, value, 0)?)),
            (_, "FOLLOWING") => Bound::After(Box::new(self.operand(at, value, 0)?)),
            _ => return None,
        })
    }

    /// The records at the end of a relation path, and the scope of one record.
    fn rows(&mut self, at: Place<'_, 'a>, path: &Node) -> Option<(Rows, Scope<'a>)> {
        let names: Vec<_> = path
            .edges()
            .iter()
            .filter_map(|edge| edge.children.last())
            .map(|name| name.text(at.sql))
            .collect();
        let (steps, model) = self.walk(at.scope, &names)?;
        let rows = Rows {
            target: self.table_label(at.scope.table, model),
            path: steps,
            ..Rows::default()
        };
        Some((rows, at.scope.within(model)))
    }

    /// `@rows.sum($value)`, with its optional row filter.
    fn related(&mut self, at: Place<'_, 'a>, node: &Node) -> Option<Expr> {
        let (mut rows, scope) = self.rows(at, node.call_path())?;
        let place = Place {
            scope: &scope,
            sql: at.sql,
        };
        if let Some(selector) = node.row_filter() {
            self.selector(place, selector, &mut rows)?;
        }
        let call = node.children.last()?;
        let [function, group] = call.children.as_slice() else {
            return None;
        };
        let mut nodes = kept(at.sql, &group.children);
        if let [operand] = nodes.as_slice() {
            if operand.kind == Kind::Operand {
                nodes = kept(at.sql, &operand.children);
            }
        }
        self.measure(place, function.text(at.sql), &nodes, rows, Vec::new())
    }

    /// One aggregate over `rows`. A bare word names a column.
    fn measure(
        &mut self,
        at: Place<'_, 'a>,
        function: &str,
        nodes: &Nodes<'_>,
        rows: Rows,
        order: Vec<Sort>,
    ) -> Option<Expr> {
        let (distinct, nodes) = match nodes {
            [first, rest @ ..]
                if first.kind == Kind::Distinct || keyword(at.sql, first) == "DISTINCT" =>
            {
                (true, rest)
            }
            _ => (false, nodes),
        };
        let mut values = Vec::new();
        for part in split_comma(nodes) {
            values.push(match part {
                [node] if node.text(at.sql) == "*" => continue,
                [node] if node.kind == Kind::Word => self.field(at.scope, node.text(at.sql))?,
                _ => self.expression(at, part),
            });
        }
        Some(Expr::Related {
            function: function.to_ascii_uppercase(),
            distinct,
            values,
            rows,
            order,
        })
    }

    fn choice(&mut self, at: Place<'_, 'a>, choice: &Node, result: &Node) -> Option<Expr> {
        let (mut rows, scope) = self.rows(at, choice.call_path())?;
        let place = Place {
            scope: &scope,
            sql: at.sql,
        };
        self.selector(place, choice.children.first()?, &mut rows)?;
        let value = match result.children.as_slice() {
            [node] if node.kind == Kind::Word => self.field(&scope, node.text(at.sql))?,
            [node] => self.single(place, node)?,
            [inner, _, result] if inner.kind == Kind::Choice => {
                self.choice(place, inner, result)?
            }
            _ => return None,
        };
        Some(Expr::Choice {
            rows,
            value: Box::new(value),
        })
    }

    /// `@min(...)`, `@max(...)` or `@(condition, order_by=..., limit=...)`.
    fn selector(&mut self, at: Place<'_, 'a>, node: &Node, rows: &mut Rows) -> Option<()> {
        let [mark, group] = node.children.as_slice() else {
            return None;
        };
        for item in &group.children {
            match item.kind {
                Kind::Terms => {
                    let descending = mark.text(at.sql).eq_ignore_ascii_case("@max");
                    rows.order = self.sorts(at, &item.children, descending);
                }
                Kind::Options => {
                    for option in item
                        .children
                        .iter()
                        .filter(|option| option.kind == Kind::ChoiceOption)
                    {
                        self.option(at, &kept(at.sql, &option.children), rows)?;
                    }
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn option(&mut self, at: Place<'_, 'a>, nodes: &Nodes<'_>, rows: &mut Rows) -> Option<()> {
        let (name, value) = match nodes {
            [name, equal, value @ ..] if equal.text(at.sql) == "=" => (name.text(at.sql), value),
            _ => ("", nodes),
        };
        let literal = match value {
            [node] if node.kind == Kind::Quoted => Some(unquoted(node.text(at.sql))),
            _ => None,
        };
        match name.to_ascii_lowercase().as_str() {
            "condition" => rows.conditions.push(match literal {
                Some(text) => self.text(at.scope, &text, "where"),
                None => self.expression(at, value),
            }),
            "order_by" => {
                rows.order = match (literal, value) {
                    (Some(text), _) => self.sort_text(at.scope, &text),
                    (None, [terms]) if terms.kind == Kind::Terms => {
                        self.sorts(at, &terms.children, false)
                    }
                    _ => return None,
                }
            }
            "limit" => rows.limit = Some(source(at.sql, value).trim().to_owned()),
            _ => rows.conditions.push(self.expression(at, nodes)),
        }
        Some(())
    }

    /// The columns of `@rows.aggregate(...)`. Pivots, JSON and XML have no explanation.
    pub(super) fn bundle(&mut self, at: Place<'_, 'a>, node: &Node) -> Option<Vec<Column>> {
        let path = node.children.first()?;
        let items: Vec<_> = node
            .children
            .last()?
            .children
            .iter()
            .filter(|item| item.kind == Kind::Item)
            .map(|item| item.children.first())
            .collect::<Option<_>>()?;
        let mut columns = Vec::new();
        for item in items.iter().filter(|item| item.kind != Kind::Ordering) {
            let [function, group, label @ ..] = item.children.as_slice() else {
                return None;
            };
            let name = function.text(at.sql).to_ascii_uppercase();
            if item.kind != Kind::Measure || !AGGREGATES.contains(&name.as_str()) {
                return None;
            }
            // Each measure reads its own copy of the same records.
            let (mut rows, scope) = self.rows(at, path)?;
            let place = Place {
                scope: &scope,
                sql: at.sql,
            };
            if let Some(selector) = node.row_filter() {
                self.selector(place, selector, &mut rows)?;
            }
            let mut order = Vec::new();
            if let Some(item) = items.iter().find(|item| item.kind == Kind::Ordering) {
                let terms = &item.children.last()?.children;
                order = match terms.as_slice() {
                    [text] if text.kind == Kind::Quoted => {
                        self.sort_text(&scope, &unquoted(text.text(at.sql)))
                    }
                    _ => self.sorts(place, terms, false),
                };
            }
            let nodes = kept(at.sql, &group.children);
            columns.push(Column {
                label: label.last().map(|label| unquoted(label.text(at.sql))),
                value: self.measure(place, &name, &nodes, rows, order)?,
            });
        }
        Some(columns)
    }
}
