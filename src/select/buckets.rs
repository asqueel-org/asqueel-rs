//! Coalesce the measures of a pivot on a single direct edge. Keep the
//! correlation out of the CASE operand (SQL Server disallows outer columns
//! in a local aggregate) and preserve COUNT=0 / SUM=NULL for empty owners.
use super::{shared_sources::lateral, split_alias, Compiled, SelectContext};
use crate::Dialect;
use indexmap::IndexMap;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Default)]
pub(super) struct Buckets(IndexMap<Edge, Vec<Measure>>);
#[derive(Hash, PartialEq, Eq)]
struct Edge {
    table: String,
    alias: String,
    fk: String,
    pk: String,
    eligible: String,
}
struct Measure {
    raw: String,
    token: String,
    sql: String,
    count: bool,
}
impl SelectContext<'_> {
    pub(super) fn bucket(&mut self, child: &SelectContext<'_>, plan: &Compiled) -> Option<String> {
        if self.table.dialect == Dialect::Postgres
            || plan.has_joins
            || plan.has_group
            || plan.has_order
            || plan.plan.dependencies.limit.is_some()
            || child.source_sql.is_some()
        {
            return None;
        }
        let [col] = plan.projection.as_slice() else {
            return None;
        };
        let (expr, _) = split_alias(col).ok()?;
        let alias = format!("\"{}0\"", child.alias_prefix);
        let root = format!("\"{}0\"", self.alias_prefix);
        static FILTER: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^\(\(("\w+"\."\w+")=("\w+"\."\w+")\) AND \((.+)\)\)$"#).unwrap()
        });
        static YEAR: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^(?:EXTRACT\(YEAR FROM ("\w+"\."\w+")\)|DATEPART\(YEAR, ("\w+"\."\w+")\)|CAST\(strftime\('%Y', ("\w+"\."\w+")\) AS INTEGER\)) = [0-9]+$"#).unwrap()
        });
        let filter = FILTER.captures(&plan.filter)?;
        let pred = &filter[3];
        let field = YEAR
            .captures(pred)?
            .iter()
            .skip(1)
            .flatten()
            .next()?
            .as_str();
        let fk = &filter[1];
        let pk = &filter[2];
        if !field.starts_with(&alias) || !fk.starts_with(&alias) || !pk.starts_with(&root) {
            return None;
        }
        let count = expr.eq_ignore_ascii_case("COUNT(*)");
        let (fun, arg) = if count {
            ("COUNT", "1")
        } else {
            let arg = expr.strip_prefix("SUM(")?.strip_suffix(')')?;
            if !super::shared_sources::plain_column(arg) || !arg.starts_with(&alias) {
                return None;
            }
            ("SUM", arg)
        };
        let eligible = if self.table.dialect == Dialect::Sqlite {
            let [id] = self.root.physical_keys.as_slice() else {
                return None;
            };
            if !matches!(self.kind, super::Kind::Root)
                || self.source_sql.is_some()
                || !matches!(self.root.dtypes.get(id)?.as_str(), "I" | "L")
                || pk != format!("{root}.{}", self.root.column(id).ok()?)
            {
                return None;
            }
            let foreign = child
                .root
                .columns
                .iter()
                .find(|(k, _)| {
                    child
                        .root
                        .column(k)
                        .is_ok_and(|v| fk == format!("{alias}.{v}"))
                })?
                .0;
            if !matches!(child.root.dtypes.get(foreign)?.as_str(), "I" | "L") {
                return None;
            }
            // Avoid evaluating SUM for orphan rows, including overflowing groups.
            let owners = self.root.qualified_name().ok()?;
            format!("{fk} IN (SELECT {pk} FROM {owners} AS {root})")
        } else {
            String::new()
        };
        let edge = Edge {
            eligible,
            table: child.root.qualified_name().ok()?,
            alias,
            fk: fk.into(),
            pk: pk.into(),
        };
        let token = format!("(\0bucket{}\0)", self.next_measure_id());
        self.buckets.0.entry(edge).or_default().push(Measure {
            raw: format!(" ( {} ) ", plan.plan.sql),
            token: token.clone(),
            count,
            sql: format!("{fun}(CASE WHEN {pred} THEN {arg} END)"),
        });
        Some(token)
    }
}
impl Buckets {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub(super) fn lower(
        &self,
        d: Dialect,
        uses: &str,
        enabled: bool,
    ) -> (Vec<String>, Vec<(String, String)>) {
        let mut joins = vec![];
        let mut leaves = vec![];
        for (edge, items) in &self.0 {
            let Edge {
                table,
                alias,
                fk,
                pk,
                eligible,
            } = edge;
            let name = format!("\"__asq_pivot{}\"", joins.len());
            if !enabled
                || uses.contains(&name)
                || items.iter().filter(|m| uses.contains(&m.token)).count() < 2
            {
                leaves.extend(items.iter().map(|m| (m.token.clone(), m.raw.clone())));
                continue;
            }
            let mut fields = IndexMap::new();
            for m in items {
                let next = fields.len();
                let n = fields.entry(m.sql.clone()).or_insert(next);
                let mut value = format!("{name}.\"p{n}\"");
                if d == Dialect::Sqlite && m.count {
                    value = format!("COALESCE({value}, 0)")
                }
                leaves.push((m.token.clone(), value))
            }
            let values = fields
                .into_iter()
                .map(|(e, n)| format!("{e} AS \"p{n}\""))
                .collect::<Vec<_>>()
                .join(", ");
            joins.push(if d==Dialect::Sqlite {
                format!("\n LEFT JOIN (SELECT {fk} AS k, {values} FROM {table} AS {alias} WHERE {eligible} GROUP BY {fk}) AS {name} ON {name}.k={pk}")
            }else{
                lateral(d,format!("SELECT {values} FROM {table} AS {alias} WHERE {fk}={pk}"),&name)
            })
        }
        (joins, leaves)
    }
}
