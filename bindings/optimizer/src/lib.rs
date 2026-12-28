//! Experimental PostgreSQL adapter hook. Only reviewed query shapes are eligible.
use sqlparser::{
    ast::{BinaryOperator, Expr, Query, Statement},
    dialect::PostgreSqlDialect,
    parser::Parser,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Off,
    Observe,
    On,
}

#[derive(Debug)]
pub struct Decision<'a> {
    pub original: &'a str,
    pub candidate: Option<String>,
    mode: Mode,
}

impl<'a> Decision<'a> {
    pub fn execution_sql(&self) -> &str {
        match self.mode {
            Mode::On => self.candidate.as_deref().unwrap_or(self.original),
            _ => self.original,
        }
    }
}

fn parse(sql: &str) -> Option<Box<Query>> {
    let mut statements = Parser::parse_sql(&PostgreSqlDialect {}, sql).ok()?;
    if statements.len() != 1 {
        return None;
    }
    match statements.pop()? {
        Statement::Query(q) => Some(q),
        _ => None,
    }
}

/// The adapter registers a reviewed SELECT with plain equality keys of matching
/// types/collations, deterministic expressions and no other outer references.
/// Matching the full AST keeps the experiment scoped to that model and query.
/// Rebuild when the model changes. Never register arbitrary incoming SQL.
pub struct PostgresRule {
    approved: Box<Query>,
    rewritten: String,
}

impl PostgresRule {
    pub fn for_reviewed_exists(template: &str) -> Option<Self> {
        let approved = parse(template)?;
        let mut candidate = approved.clone();
        rewrite_exists(&mut candidate)?;
        let rewritten = candidate.to_string();
        parse(&rewritten)?;
        Some(Self {
            approved,
            rewritten,
        })
    }

    pub fn evaluate<'a>(&self, sql: &'a str, mode: Mode) -> Decision<'a> {
        let candidate = if mode != Mode::Off
            && !sql.contains("--")
            && !sql.contains("/*")
            && parse(sql).as_ref() == Some(&self.approved)
        {
            Some(self.rewritten.clone())
        } else {
            None
        };
        Decision {
            original: sql,
            candidate,
            mode,
        }
    }
}

fn peel(mut e: &Expr) -> &Expr {
    while let Expr::Nested(inner) = e {
        e = inner
    }
    e
}
fn pair(e: &Expr, op: BinaryOperator) -> Option<(&Expr, &Expr)> {
    match peel(e) {
        Expr::BinaryOp {
            left,
            op: actual,
            right,
        } if *actual == op => Some((peel(left), peel(right))),
        _ => None,
    }
}

mod projected;
use projected::rewrite_exists;

/// For reviewed, deterministic Asqueel projections over ordinary tables with
/// built-in equality and deterministic collations. The caller must establish
/// those schema and cost preconditions. Never applied implicitly.
pub fn projected_exists_candidate(sql: &str) -> Option<String> {
    if sql.contains("--") || sql.contains("/*") {
        return None;
    }
    let mut query = parse(sql)?;
    rewrite_exists(&mut query)?;
    let candidate = query.to_string();
    parse(&candidate)?;
    Some(candidate)
}

mod aggregates;
mod locals;
mod pair_pivot;
mod registry;
mod repeated;
mod shared;
mod strategy;
pub use registry::Keys;
pub use strategy::Plan;
/// Inspect a single generated PostgreSQL SELECT. A proposed plan is not
/// authorization to execute it. See README for the required catalog checks.
pub fn inspect_candidate(sql: &str) -> Option<serde_json::Value> {
    inspect_with_keys(sql, &Keys::default())
}

/// Inspect a generated SELECT with verified physical keys for the current model.
pub fn inspect_with_keys(sql: &str, keys: &Keys) -> Option<serde_json::Value> {
    inspect_plan(sql, keys, Plan::Auto)
}

pub fn inspect_plan(sql: &str, keys: &Keys, plan: Plan) -> Option<serde_json::Value> {
    inspect_inner(sql, keys, plan, None)
}

/// Only the compiler may supply equivalence classes of immutable SQL slots.
pub fn inspect_bound(
    sql: &str,
    keys: &Keys,
    slots: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<serde_json::Value> {
    inspect_inner(sql, keys, Plan::Auto, slots)
}
fn inspect_inner(
    sql: &str,
    keys: &Keys,
    plan: Plan,
    slots: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Option<serde_json::Value> {
    let before = parse(sql)?;
    let (rule, after) = if sql.contains("--") || sql.contains("/*") {
        ("unchanged", sql.to_owned())
    } else if let Some(s) = slots.and_then(|m| locals::candidate(&before, m)) {
        ("local_measures", s)
    } else if let Some(s) = registry::candidate(&before, keys) {
        ("shared_choices", s)
    } else if let Some(s) = shared::candidate(&before, keys, plan) {
        ("shared_measures", s)
    } else if let Some((kind, s)) = aggregates::candidate(&before, keys, plan) {
        (kind, s)
    } else if let Some(s) = aggregates::nested_pivot(&before, keys, plan) {
        ("nested_pivot", s)
    } else if let Some(s) = pair_pivot::candidate(&before, keys) {
        ("pair_pivot", s)
    } else if let Some(s) = repeated::candidate(&before) {
        ("repeated_measures", s)
    } else if let Some(s) = repeated::group_candidate(&before) {
        ("ranked_measures", s)
    } else if let Some(s) = projected_exists_candidate(sql) {
        ("projected_exists", s)
    } else {
        ("unchanged", sql.to_owned())
    };
    let tree = parse(&after)?;
    Some(
        serde_json::json!({"rule":rule,"before":{"sql":sql,"ast":before},"after":{"sql":after,"ast":tree}}),
    )
}
