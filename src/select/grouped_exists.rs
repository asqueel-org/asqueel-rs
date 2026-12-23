//! Decorrelate shared disjunctive flags for broad reads. Keep one row per
//! exact owner key and turn missing groups into false before applying NOT.
use super::{many::Scalar, Kind, SelectContext};
use crate::Dialect;
use regex::Regex;
use std::sync::LazyLock;

// Match only the compiler's stable, bound scalar shape. The correlation is
// reconstructed from the model, never inferred from the user's predicate.
// Reject other scopes, including extra comparisons with the parent.
fn child_test<'a>(
    sql: &'a str,
    table: &str,
    keys: &[(String, String)],
    base: &str,
) -> Option<(&'a str, &'a str)> {
    static HEADER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^EXISTS\s*\(\s*SELECT\s+1\s+(?:AS\s+"_1"\s+)?FROM\s+((?:"\w+"\.)?"\w+")\s+AS\s+("\w+")\s+WHERE\s+"#).unwrap()
    });
    static TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^("\w+")\."\w+"\s*(?:<=|>=|<>|!=|=|<|>)\s*(?::\w+|\d+)$"#).unwrap()
    });
    let cap = HEADER.captures(sql)?;
    let alias = cap.get(2)?.as_str();
    if &cap[1] != table || alias == base {
        return None;
    }
    let correlation = keys
        .iter()
        .map(|(fk, pk)| format!("{alias}.{fk}={base}.{pk}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let body = sql[cap.get(0)?.end()..].strip_suffix(')')?.trim();
    let test = body
        .strip_prefix(&format!("(({correlation}) AND ("))?
        .strip_suffix("))")?
        .trim();
    if &TEST.captures(test)?[1] != alias {
        return None;
    }
    Some((alias, test))
}

impl SelectContext<'_> {
    pub(super) fn grouped_flags(
        &self,
        flags: &[(&Scalar, &str, String)],
        base: &str,
        inner: &[String],
    ) -> Option<(String, Vec<String>)> {
        // Equality, ranges, lists and unknown parent predicates may reduce
        // the driving set to a few keys. Leave their probes correlated.
        static EXCLUSION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^\("\w+"\."\w+"\s*(?:<>|!=)\s*'(?:[^']|'')*'\)$"#).unwrap()
        });
        if !matches!(
            self.table.dialect,
            Dialect::Mssql | Dialect::Mysql | Dialect::Sqlite
        ) || !matches!(self.kind, Kind::Root)
            || self.source_sql.is_some()
            || !inner.iter().all(|s| EXCLUSION.is_match(s))
        {
            return None;
        }
        let path = &flags.first()?.0.path;
        if path.contains('.') || flags.iter().any(|(call, _, _)| call.path != *path) {
            return None;
        }
        let edge = self
            .table
            .relations
            .lookup(&self.root.fullname, path.trim_start_matches('@'))
            .ok()?;
        if !edge.many
            || edge.forward
            || edge.insensitive
            || edge.switches_store
            || edge.condition.is_some()
            || edge.custom_condition.is_some()
        {
            return None;
        }
        let child = self.table.relation_target(&edge.target.table).ok()?;
        let local = edge.origin.keys();
        let remote = edge.target.keys();
        if local.is_empty() || local.len() != remote.len() {
            return None;
        }
        let mut keys = vec![];
        for (pk, fk) in local.iter().zip(remote) {
            let t = self.root.dtypes.get(pk)?;
            if !matches!(t.as_str(), "I" | "L") || child.dtypes.get(fk) != Some(t) {
                return None;
            }
            keys.push((child.column(fk).ok()?, self.root.column(pk).ok()?));
        }
        let table = child.qualified_name().ok()?;
        let mut tests = vec![];
        let mut common = None;
        let mut output = vec![];
        for (i, (_, sql, name)) in flags.iter().enumerate() {
            let (alias, test) = child_test(sql, &table, &keys, base)?;
            if common.replace(alias).is_some_and(|prev| prev != alias) {
                return None;
            }
            tests.push(test);
            output.push(format!(r#"COALESCE("__asql_hits"."f{i}",0) AS "{name}""#));
        }
        let alias = common?;
        // A covering index on the ordered correlation keys followed by
        // the compared column avoids the materialization on these shapes.
        if (self.table.dialect == Dialect::Sqlite
            || (self.table.dialect == Dialect::Mysql && remote.len() > 1))
            && child.probe_indexes.iter().any(|cols| {
                cols.starts_with(remote)
                    && cols
                        .get(remote.len())
                        .and_then(|n| child.column(n).ok())
                        .is_some_and(|field| {
                            let prefix = format!("{alias}.{field}");
                            tests.iter().all(|test| test.starts_with(&prefix))
                        })
            })
        {
            return None;
        }
        let mut projection = vec![];
        let mut on = vec![];
        let mut group = vec![];
        for (i, (fk, pk)) in keys.iter().enumerate() {
            projection.push(format!(r#"{alias}.{fk} AS "k{i}""#));
            on.push(format!(r#""__asql_hits"."k{i}"={base}.{pk}"#));
            group.push(format!("{alias}.{fk}"));
        }
        let filter = if let [test] = tests.as_slice() {
            projection.push(r#"1 AS "f0""#.into());
            format!(" WHERE {test}")
        } else {
            for (i, test) in tests.iter().enumerate() {
                projection.push(format!(
                    r#"MAX(CASE WHEN {test} THEN 1 ELSE 0 END) AS "f{i}""#
                ));
            }
            String::new()
        };
        let join = format!(
            r#" LEFT JOIN (SELECT {} FROM {table} AS {alias}{filter} GROUP BY {}) AS "__asql_hits" ON {}"#,
            projection.join(", "),
            group.join(", "),
            on.join(" AND ")
        );
        Some((join, output))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_scope_and_keys() {
        let keys = vec![(r#""fk""#.into(), r#""id""#.into())];
        let sql = r#"EXISTS (SELECT 1 AS "_1" FROM "child" AS "c" WHERE (("c"."fk"="p"."id") AND ("c"."n">:limit)))"#;
        let valid = |s: &str| child_test(s, r#""child""#, &keys, r#""p""#).is_some();
        assert!(valid(sql));
        assert!(!valid(&sql.replace(":limit", r#""p"."cutoff""#)));
        assert!(!valid(&sql.replace("fk", "other")));
        assert!(!valid(&sql.replace(":limit", "1 OR 1=1")));
    }
}
