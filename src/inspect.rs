#![allow(dead_code)]
mod asql_grammar;
mod sql_lexer;
use sql_lexer as sql_parameters;
use sql_parameters::word;

// The standalone inspector has no model layer. Match the model's ASCII identifiers.
fn symbol(name: &str) -> bool {
    name.is_ascii() && word(name) && !name.starts_with(|c: char| c.is_ascii_digit())
}

include!(concat!(env!("OUT_DIR"), "/asql_modules.rs"));
#[derive(Debug)]
enum Error {
    Query(String),
    Relation(String),
    Expression(String),
    UnsupportedFeature(String),
}
use genro_bag::{genro_tytx::Registry, register_bag, Attrs, Bag, WriteOptions};
use std::io::Read;
fn put(b: &mut Bag, k: &str, v: Bag, attrs: Attrs) {
    b.set_item_with(
        k,
        v,
        WriteOptions {
            attrs: Some(attrs),
            ..Default::default()
        },
    )
    .unwrap();
}
fn tree(s: &str, nodes: &[asql_grammar::Node]) -> Bag {
    let mut b = Bag::new();
    // Keep the public inspector's flat term list while the compiler uses
    // Parol's structural wrappers to bind selector options and directions.
    fn entries<'a>(nodes: &'a [asql_grammar::Node], out: &mut Vec<&'a asql_grammar::Node>) {
        use asql_grammar::Kind;
        for node in nodes {
            match node.kind {
                Kind::ScalarCall => {
                    if let [_, group] = node.children.as_slice() {
                        entries(&group.children, out);
                    }
                }
                Kind::Channel => continue,
                Kind::Reference
                | Kind::Input
                | Kind::RankArgs
                | Kind::Weights
                | Kind::Bound
                | Kind::Simple
                | Kind::Columns
                | Kind::Projection
                | Kind::Sort
                | Kind::Term
                | Kind::Numeric
                | Kind::Operand
                | Kind::Distinct
                | Kind::ChoiceOption
                | Kind::Item
                | Kind::Measure
                | Kind::Pivot
                | Kind::Dimension
                | Kind::Part
                | Kind::Domain
                | Kind::Integers
                | Kind::Integer
                | Kind::Interval
                | Kind::Labels =>entries(&node.children, out),
                _ => out.push(node),
            }
        }
    }
    let mut visible = Vec::new();
    entries(nodes, &mut visible);
    for (i, n) in visible.into_iter().enumerate() {
        let mut a = Attrs::from([
            ("kind".into(), format!("{:?}", n.kind).into()),
            ("text".into(), n.text(s).into()),
            ("start".into(), (n.span.start as i64).into()),
            ("end".into(), (n.span.end as i64).into()),
            ("body_start".into(), (n.body.start as i64).into()),
            ("body_end".into(), (n.body.end as i64).into()),
        ]);
        let production = match n.kind {
            asql_grammar::Kind::Macro => "Filter".to_owned(),
            kind => format!("{kind:?}"),
        };
        if let Some(&(_, r)) = asql_grammar::PRODUCTIONS
            .iter()
            .find(|(name, _)| *name == production)
        {
            a.insert("rule".into(), r.into());
        }
        let ordering = n
            .children
            .iter()
            .filter(|_| n.kind == asql_grammar::Kind::Bundle)
            .filter(|child| child.kind == asql_grammar::Kind::Group)
            .flat_map(|items| &items.children)
            .flat_map(|item| &item.children)
            .find(|child| child.kind == asql_grammar::Kind::Ordering);
        if let Some(o) = ordering
            .and_then(|order| order.children.last())
            .filter(|literal| literal.kind == asql_grammar::Kind::OrderingGroup)
            .map(|literal| &literal.span)
        {
            a.insert("order_start".into(), (o.start as i64).into());
            a.insert("order_end".into(), (o.end as i64).into());
        }
        put(&mut b, &format!("n{i}"), tree(s, &n.children), a);
    }
    b
}
// Use the parser's lexical boundaries so quoted parentheses and comments
// cannot move diagnostics. Keep the whole clause when no exact span is known.
fn delimiter_error(s: &str) -> Option<(&'static str, &'static str, usize, usize)> {
    let mut stack = Vec::new();
    for range in asql_grammar::code_ranges(s, false) {
        for (i, c) in s[range.clone()].char_indices() {
            let at = range.start + i;
            match c {
                '(' => stack.push(')'),
                '[' => stack.push(']'),
                ')' | ']' if stack.pop() != Some(c) => {
                    return Some((
                        "unexpected_close",
                        "Unexpected closing delimiter",
                        at,
                        at + 1,
                    ))
                }
                _ => {}
            }
        }
    }
    stack.pop().map(|_| {
        (
            "missing_close",
            "Missing closing delimiter",
            s.len(),
            s.len(),
        )
    })
}
fn main() -> std::io::Result<()> {
    let role = std::env::args().nth(1).unwrap_or_default();
    if !matches!(
        role.as_str(),
        "columns" | "where" | "group_by" | "having" | "order_by" | "formula"
    ) {
        eprintln!("Expected a clause role");
        std::process::exit(2);
    }
    let mut s = String::new();
    std::io::stdin().take(65537).read_to_string(&mut s)?;
    if s.len() > 65536 {
        return Err(std::io::Error::other("Clause exceeds 64 KiB"));
    }
    let mut b = Bag::new();
    let mut a = Attrs::from([
        ("role".into(), role.clone().into()),
        ("text".into(), s.as_str().into()),
        ("start".into(), 0.into()),
        ("end".into(), (s.len() as i64).into()),
    ]);
    match asql_grammar::parse(&s, &role) {
        Ok(nodes) => {
            a.insert("kind".into(), "Clause".into());
            put(&mut b, &role, tree(&s, &nodes.children), a);
        }
        Err(e) => {
            let msg = match e {
                Error::Query(m)
                | Error::Expression(m)
                | Error::Relation(m)
                | Error::UnsupportedFeature(m) => m,
            };
            a.insert("kind".into(), "Diagnostic".into());
            a.insert("message".into(), msg.as_str().into());
            if let Some((code, message, start, end)) = delimiter_error(&s) {
                a.insert("code".into(), code.into());
                a.insert("message".into(), message.into());
                a.insert("start".into(), (start as i64).into());
                a.insert("end".into(), (end as i64).into());
                a.insert("precision".into(), "exact".into());
            } else {
                a.insert("code".into(), "invalid_clause".into());
                a.insert("precision".into(), "clause".into());
            }
            put(&mut b, "error", Bag::new(), a);
        }
    }
    let mut r = Registry::default();
    register_bag(&mut r).unwrap();
    for line in b.to_tytxl(&r, None).unwrap() {
        print!("{line}");
    }
    Ok(())
}

#[test]
fn inspect_qualified_environment_fallback() {
    let text = "#ENV(label,app.line)";
    let nodes = asql_grammar::parse(text, "columns").unwrap().children;
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].text(text), text);
    assert!(!symbol("2line"));
    assert!(!symbol("città"));
}
