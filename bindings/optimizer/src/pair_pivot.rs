//! Collapse DISTINCT owner pairs and their correlated annual sums into one
//! grouped read of the identical joined relation. Keep the outer queries intact.
use super::{
    aggregates::{expression, simple},
    pair, parse, peel,
    projected::{column, name, scope},
    strategy::year_filter,
    Keys,
};
use sqlparser::ast::*;
use BinaryOperator as Op;

fn table(t: &TableFactor) -> Option<(&ObjectName, &Ident)> {
    let TableFactor::Table {
        name,
        alias: Some(a),
        ..
    } = t
    else {
        return None;
    };
    // Reject samples, functions, table hints and alias column lists.
    let plain = parse(&format!("SELECT 1 FROM {name} AS {}", a.name))?;
    (plain.body.as_select()?.from.first()?.relation == *t).then_some((name, &a.name))
}

fn path(from: &TableWithJoins) -> Option<(&Ident, &Ident, Expr, Expr)> {
    scope(from)?;
    let [j] = from.joins.as_slice() else {
        return None;
    };
    let JoinOperator::Left(JoinConstraint::On(on)) = &j.join_operator else {
        return None;
    };
    let (_, a) = table(&from.relation)?;
    let (_, b) = table(&j.relation)?;
    let (l, r) = pair(on, Op::Eq)?;
    if column(l)?.0 != name(a)? || column(r)?.0 != name(b)? {
        return None;
    }
    Some((a, b, l.clone(), r.clone()))
}

fn rebind(e: &Expr, alias: &Ident) -> Option<Expr> {
    let Expr::CompoundIdentifier(parts) = peel(e) else {
        return None;
    };
    Some(Expr::CompoundIdentifier(vec![
        alias.clone(),
        parts.last()?.clone(),
    ]))
}

fn projection(item: &SelectItem) -> Option<(&Expr, &Ident)> {
    let SelectItem::ExprWithAlias { expr, alias } = item else {
        return None;
    };
    Some((peel(expr), alias))
}

fn rewrite(q: &Query, keys: &Keys) -> Option<Box<Query>> {
    let s = q.body.as_select()?;
    if s.distinct != Some(Distinct::Distinct) {
        return None;
    }
    let mut basic = q.clone();
    let SetExpr::Select(v) = basic.body.as_mut() else {
        return None;
    };
    v.distinct = None;
    simple(&basic, false)?;
    let from = s.from.first()?;
    let (a, b, fk, pk) = path(from)?;
    let header = &from.joins[0].relation;
    let [first, second, measures @ ..] = s.projection.as_slice() else {
        return None;
    };
    let (x, _) = projection(first)?;
    let (y, _) = projection(second)?;
    if column(x)?.0 != name(a)? || column(y)?.0 != name(b)? {
        return None;
    }
    let (nonnull, domain) = pair(s.selection.as_ref()?, Op::And)?;
    let (nx, ny) = pair(nonnull, Op::And)?;
    if *nx != expression(&format!("{x} IS NOT NULL"))?
        || *ny != expression(&format!("{y} IS NOT NULL"))?
    {
        return None;
    }
    let Expr::In {
        expr: year,
        target: InTarget::List(list),
        negated: false,
        global: false,
    } = domain
    else {
        return None;
    };
    let Expr::Extract { expr: date, .. } = year.as_ref() else {
        return None;
    };
    if list.len() < 2
        || list.len() != measures.len()
        || column(date)?.0 != name(b)?
        || **year != expression(&format!("EXTRACT(YEAR FROM {date})"))?
    {
        return None;
    }
    let mut outputs = vec![first.to_string(), second.to_string()];
    let mut bounds = vec![];
    let owners = [name(a)?, name(b)?];
    for (item, period) in measures.iter().zip(list) {
        let (Expr::Subquery(sub), label) = projection(item)? else {
            return None;
        };
        simple(sub, false)?;
        let inner = sub.body.as_select()?;
        let source = inner.from.first()?;
        let (ia, ib, ifk, ipk) = path(source)?;
        if [name(ia)?, name(ib)?].iter().any(|n| owners.contains(n))
            || table(&source.relation)?.0 != table(&from.relation)?.0
            || table(&source.joins[0].relation)?.0 != table(header)?.0
            || ifk != rebind(&fk, ia)?
            || ipk != rebind(&pk, ib)?
        {
            return None;
        }
        let (corr, filter) = pair(inner.selection.as_ref()?, Op::And)?;
        let (cx, cy) = pair(corr, Op::And)?;
        for (c, key, local) in [(cx, x, ia), (cy, y, ib)] {
            let (left, right) = pair(c, Op::Eq)?;
            if *left != rebind(key, local)? || right != key {
                return None;
            }
        }
        let (extract, number) = pair(filter, Op::Eq)?;
        if number != period
            || *extract != expression(&format!("EXTRACT(YEAR FROM {})", rebind(date, ib)?))?
        {
            return None;
        }
        let range = year_filter(&expression(&format!("{year} = {period}"))?, header, keys)?;
        let [measure] = inner.projection.as_slice() else {
            return None;
        };
        let (sum, _) = projection(measure)?;
        let amount = argument(peel(argument(sum)?))?;
        if column(amount)?.0 != name(ia)?
            || *sum != expression(&format!("SUM((COALESCE({amount},0)))"))?
        {
            return None;
        }
        // COALESCE belongs inside SUM. No matching year must produce NULL.
        outputs.push(format!(
            "SUM(COALESCE({},0)) FILTER (WHERE {range}) AS {label}",
            rebind(amount, a)?
        ));
        bounds.push(format!("({range})"));
    }
    parse(&format!(
        "SELECT {} FROM {from} WHERE {nonnull} AND ({}) GROUP BY {x}, {y}",
        outputs.join(", "),
        bounds.join(" OR ")
    ))
}

fn argument(e: &Expr) -> Option<&Expr> {
    let Expr::Function(f) = e else { return None };
    let FunctionArguments::List(args) = &f.args else {
        return None;
    };
    let FunctionArg::Unnamed(FunctionArgExpr::Expr(col)) = args.args.first()? else {
        return None;
    };
    Some(col)
}

pub(super) fn candidate(q: &Query, keys: &Keys) -> Option<String> {
    let mut cursor = q;
    let mut depth = 0;
    loop {
        if cursor.with.is_some() || !cursor.locks.is_empty() {
            return None;
        }
        let SetExpr::Select(s) = cursor.body.as_ref() else {
            return None;
        };
        if s.distinct.is_some() {
            break;
        }
        let [source] = s.from.as_slice() else {
            return None;
        };
        let TableFactor::Derived {
            lateral: false,
            subquery,
            alias: Some(a),
            ..
        } = &source.relation
        else {
            return None;
        };
        if !a.columns.is_empty() {
            return None;
        }
        cursor = subquery;
        depth += 1;
    }
    let grouped = rewrite(cursor, keys)?;
    let mut result = q.clone();
    let mut leaf = &mut result;
    for _ in 0..depth {
        let SetExpr::Select(s) = leaf.body.as_mut() else {
            return None;
        };
        let TableFactor::Derived { subquery, .. } = &mut s.from.first_mut()?.relation else {
            return None;
        };
        leaf = subquery;
    }
    *leaf = *grouped;
    Some(result.to_string())
}
