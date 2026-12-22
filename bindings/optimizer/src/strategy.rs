use super::{pair, peel, projected::column, Keys};
use sqlparser::ast::*;

/// Forced alternatives are for measuring otherwise eligible plans.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Plan {
    #[default]
    Auto,
    Global,
    Lateral,
}

#[derive(Default)]
pub(super) struct Selection {
    unique: bool,
    partition: bool,
    pub page: bool,
}

impl Selection {
    pub fn observe(&mut self, e: &Expr, table: &ObjectName, keys: &Keys) {
        if let Some((l, r)) = pair(e, BinaryOperator::Eq) {
            if let Some((_, key)) = column(l) {
                self.unique |= keys.proves(table, &key);
                // Only an environment-bound equality suggests a partition.
                // Arbitrary equalities need not be selective.
                self.partition |= matches!(r,Expr::Value(v) if matches!(&v.value,Value::Placeholder(p) if p.starts_with(":env_")));
            }
        }
    }
    pub fn lateral(&self, plan: Plan) -> bool {
        match plan {
            Plan::Global => false,
            Plan::Lateral => true,
            Plan::Auto => self.unique || self.page || self.partition,
        }
    }
}

// Only called on a validated local EXTRACT(YEAR FROM column) = integer.
// Leave timestamps and unknown physical types untouched.
pub(super) fn year_filter(filter: &Expr, source: &TableFactor, keys: &Keys) -> Option<String> {
    let (lhs, rhs) = pair(filter, BinaryOperator::Eq)?;
    let Expr::Extract { expr, .. } = peel(lhs) else {
        return None;
    };
    let TableFactor::Table { name, .. } = source else {
        return None;
    };
    if !keys.date(name, &column(expr)?.1) {
        return None;
    }
    let year = rhs.to_string().parse::<u32>().ok()?;
    if !(1..9999).contains(&year) {
        return None;
    }
    Some(format!(
        "{expr} >= DATE '{year:04}-01-01' AND {expr} < DATE '{:04}-01-01'",
        year + 1
    ))
}
