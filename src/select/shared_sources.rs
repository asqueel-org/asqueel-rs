//! Per-SELECT registry. Store the bound child relation separately from its
//! consumers. Only the resulting leaf references enter the parent expressions.
//! No matching or editing of user expressions in the rendered parent SQL.
use super::{many::RowMode, split_alias, Compiled, Kind, SelectContext};
use crate::Dialect;
use indexmap::IndexMap;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Pick,
    Aggregate,
    Exists,
    Json,
}
impl Operation {
    pub(super) fn new(mode: Option<RowMode>, exists: bool, pick: bool) -> Option<Self> {
        match mode {
            Some(RowMode::Json) => Some(Self::Json),
            Some(_) => None,
            None if exists => Some(Self::Exists),
            None if pick => Some(Self::Pick),
            None => Some(Self::Aggregate),
        }
    }
}
struct Consumer {
    token: String,
    original: String,
    op: Operation,
    fields: Vec<(String, String)>,
    predicate: String,
    order: String,
    joins: Vec<String>,
}
#[derive(Default)]
pub(super) struct Registry {
    groups: IndexMap<(String, String), Vec<Consumer>>,
    keyed: IndexMap<String, (String, String)>,
}

// Volatility and exceptions matter even if two callers render identical SQL.
// Admit plain keys, comparison parameters and a closed set of aggregates.
pub(super) fn stable(sql: &str) -> bool {
    static CALL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)([a-z_][a-z_0-9]*|"[^"]+")\s*\("#).unwrap());
    !sql.contains(['\'', ';', '/', '%', '\0', '$'])
        && !sql.contains("--")
        && !sql.to_lowercase().contains("__asq_")
        && CALL.captures_iter(sql).all(|c| {
            matches!(
                c[1].to_ascii_uppercase().as_str(),
                "FROM"
                    | "AS"
                    | "WHERE"
                    | "ON"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "BY"
                    | "WHEN"
                    | "TOP"
                    | "COUNT"
                    | "SUM"
                    | "MIN"
                    | "MAX"
                    | "AVG"
                    | "HAVING"
            )
        })
}

impl SelectContext<'_> {
    pub(super) fn retain_source(
        &mut self,
        source: &str,
        child: &SelectContext<'_>,
        plan: &Compiled,
        op: Operation,
        original: String,
    ) -> String {
        if !self.table.raw_sql
            || matches!(self.kind, Kind::Child)
            || !stable(source)
            || !stable(&plan.filter)
            || !stable(&plan.ordering)
            || plan.has_group
            || !child.scalar_sources.is_empty()
            || plan.plan.dependencies.distinct
            || plan.plan.dependencies.offset.is_some()
            || plan.plan.dependencies.locked
            || (op == Operation::Pick && plan.ordering.is_empty())
        {
            return original;
        }
        let mut fields: Vec<(String, String)> = Vec::new();
        for col in &plan.projection {
            let Ok((expr, name)) = split_alias(col) else {
                return original;
            };
            if !stable(expr) {
                return original;
            }
            fields.push((
                expr.into(),
                name.unwrap_or(expr).trim_matches('"').to_owned(),
            ));
        }
        if fields.is_empty() || (fields.len() != 1 && op != Operation::Json) {
            return original;
        }
        let joins: Vec<_> = child
            .join_order
            .iter()
            .map(|j| child.joins[*j].clone())
            .collect();
        if joins
            .iter()
            .any(|j| !stable(j) || !j.trim_start().starts_with("LEFT JOIN "))
        {
            return original;
        }
        // A computed MAX has no physical output column of its own. For
        // physical slices resolve its argument against the child model, never
        // against a projected query whose aliases can shadow physical names.
        let expr: &str = &fields[0].0;
        let argument = expr
            .strip_prefix("MAX(")
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(expr);
        let physical = child.source_sql.as_ref().and_then(|_| {
            let col = argument.strip_prefix(&format!("\"{}0\".", child.alias_prefix))?;
            let (logical, _) = child
                .root
                .columns
                .iter()
                .find(|(_, physical)| crate::ident(physical).as_deref().ok() == Some(col))?;
            child.root.dtypes.get(logical).map(String::as_str)
        });
        // An inferred dtype is result metadata. It must not select the SQL form.
        let dtype = physical.or_else(|| {
            let column = plan.plan.columns.first()?;
            (column.typing != super::inference::Typing::Inferred)
                .then_some(column.dtype.as_deref())
                .flatten()
        });
        if op == Operation::Pick
            && matches!(dtype, Some("B" | "X" | "J" | "JS" | "VEC" | "TSV" | "U"))
        {
            return original;
        }
        // A bounded integer maximum has BIGINT cursor metadata in MySQL.
        // Preserve that width in the independent scalar read as well.
        let original = if self.table.dialect == Dialect::Mysql
            && op == Operation::Aggregate
            && matches!(dtype, Some("I" | "L"))
            && expr.starts_with("MAX(")
        {
            format!("CAST({original} AS SIGNED)")
        } else {
            original
        };
        let key = (source.to_owned(), format!("\"{}0\"", child.alias_prefix));
        let id = self.next_measure_id();
        let token = format!(
            "{}(\0collection{id}\0)",
            if op == Operation::Exists {
                "EXISTS "
            } else {
                ""
            }
        );
        self.sources.groups.entry(key).or_default().push(Consumer {
            token: token.clone(),
            original,
            op,
            fields,
            predicate: plan.filter.clone(),
            order: plan.ordering.clone(),
            joins,
        });
        token
    }

    // SQLite lacks LATERAL. Lift only a direct equality to the integer primary
    // key. Include the owner in both GROUP BY and the slice window.
    pub(super) fn keyed_source(
        &self,
        child: &SelectContext<'_>,
        plan: &Compiled,
    ) -> Option<(String, String)> {
        if self.table.dialect != Dialect::Sqlite
            || matches!(self.kind, Kind::Child)
            || self.source_sql.is_some()
            || self.root.physical_keys.len() != 1
            || plan.plan.dependencies.offset.is_some()
            || child
                .root
                .columns
                .values()
                .any(|s| s.to_ascii_lowercase().starts_with("__asq_"))
            || !stable(&plan.plan.sql)
            || (plan.having.is_some() && plan.grouping.is_none())
        {
            return None;
        }
        let pk = &self.root.physical_keys[0];
        if !matches!(self.root.dtypes.get(pk)?.as_str(), "I" | "L") {
            return None;
        }
        let alias = format!("\"{}0\"", self.alias_prefix);
        let id = match self.kind {
            Kind::Root => self.root.column(pk).ok()?,
            Kind::Derived(d) if plan.grouping.is_some() => d.root_field(self.root, pk).ok()?,
            _ => return None,
        };
        let owner = format!("{alias}.{id}");
        // Only a single owner equality and an optional local comparison may
        // be lifted. A second outer reference changes the partition.
        static EDGE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"^\(\(?("\w+"\."\w+")=\(?("\w+"\."\w+")\)?\)?(?: AND ("\w+"\."\w+" *(?:>=|<=|>|<|=) *:\w+))?\)$"#).unwrap()
        });
        let edge = EDGE.captures(&plan.filter)?;
        let fk = &edge[1];
        if edge[2] != owner
            || plan.plan.sql.matches(&owner).count() != 1
            || plan.plan.sql.matches(&format!("{alias}.")).count() != 1
        {
            return None;
        }
        let mut predicate = format!("{fk} IS NOT NULL");
        if plan.grouping.is_some() {
            let owners = if matches!(self.kind, Kind::Root) {
                self.root.qualified_name().ok()?
            } else {
                super::DERIVED_FROM.into()
            };
            predicate =
                format!("{fk} IN (SELECT {owner} FROM {owners} AS {alias}\0eligible_owners\0)");
        }
        if let Some(extra) = edge.get(3) {
            plan.grouping.as_ref()?;
            predicate += &format!(" AND {}", extra.as_str());
        }
        let projection = if child.physical_rows {
            format!("\"{}0\".*", child.alias_prefix)
        } else {
            plan.projection.join(", ")
        };
        let group = plan
            .grouping
            .as_ref()
            .map(|g| format!(" GROUP BY {fk}, {g}"))
            .unwrap_or_default();
        let cols = format!("{fk} AS \"__asq_owner\", {projection}");
        let having = plan
            .having
            .as_ref()
            .map(|h| format!(" HAVING {h}"))
            .unwrap_or_default();
        let query = child
            .render(&cols, &format!(" WHERE {predicate}{group}{having}"), false)
            .ok()?;
        Some((query, owner))
    }
}

pub(super) fn slice(
    input: (String, String),
    alias: &str,
    order: &str,
    limit: u64,
) -> (String, String) {
    let (sql, owner) = input;
    let alias = format!("\"{alias}0\"");
    (format!("SELECT * FROM (SELECT {alias}.*, ROW_NUMBER() OVER (PARTITION BY {alias}.\"__asq_owner\" ORDER BY {order}) AS \"__asq_rank\" FROM ({sql}) AS {alias}) AS {alias} WHERE {alias}.\"__asq_rank\" <= {limit}"),owner)
}

impl Registry {
    pub(super) fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
    pub(super) fn keyed(&mut self, source: &str, keyed: Option<(String, String)>) {
        if let Some(pair) = keyed {
            self.keyed.insert(source.into(), pair);
        }
    }
    pub(super) fn lower(
        &self,
        d: Dialect,
        uses: &str,
        enabled: bool,
        owner_filter: Option<&str>,
    ) -> (Vec<String>, Vec<(String, String)>) {
        let mut joins = Vec::new();
        let mut leaves = Vec::new();
        for ((source, alias), all) in &self.groups {
            let used: Vec<_> = all.iter().filter(|v| uses.contains(&v.token)).collect();
            let name = format!("\"__asq_src{}\"", joins.len());
            let mut rewrite = None;
            if enabled && used.len() > 1 && !uses.contains(&name) {
                if used.iter().all(|v| v.op == Operation::Pick) {
                    rewrite = chosen(d, source, alias, &used, &name, self.keyed.get(source));
                } else {
                    rewrite = summary(d, source, alias, &used, &name, self.keyed.get(source));
                }
            }
            if let Some((join, values)) = rewrite {
                let mut join = join;
                if join.contains("\0eligible_owners\0") {
                    let Some(filter) = owner_filter else {
                        leaves.extend(all.iter().map(|v| (v.token.clone(), v.original.clone())));
                        continue;
                    };
                    let filter = if filter.is_empty() {
                        String::new()
                    } else {
                        format!(" WHERE {filter}")
                    };
                    join = join.replace("\0eligible_owners\0", &filter);
                }
                joins.push(join);
                leaves.extend(used.iter().zip(values).map(|(v, s)| (v.token.clone(), s)));
            } else {
                leaves.extend(all.iter().map(|v| (v.token.clone(), v.original.clone())));
            }
        }
        (joins, leaves)
    }
}

pub(super) fn lateral(d: Dialect, sql: String, name: &str) -> String {
    match d {
        Dialect::Mssql => format!("\n OUTER APPLY ({sql}) AS {name}"),
        _ => format!("\n LEFT JOIN LATERAL ({sql}) AS {name} ON TRUE"),
    }
}
fn slot(fields: &mut IndexMap<String, usize>, expr: String, name: &str) -> String {
    let next = fields.len();
    let n = fields.entry(expr).or_insert(next);
    format!("{name}.\"v{n}\"")
}
fn project(fields: IndexMap<String, usize>) -> String {
    fields
        .into_iter()
        .map(|(s, n)| format!("{s} AS \"v{n}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

fn chosen(
    d: Dialect,
    source: &str,
    alias: &str,
    uses: &[&Consumer],
    name: &str,
    keyed: Option<&(String, String)>,
) -> Option<(String, Vec<String>)> {
    let first = uses[0];
    let longest = uses.iter().max_by_key(|v| v.joins.len())?;
    if uses.iter().any(|v| {
        v.order != first.order
            || v.predicate != first.predicate
            || !longest.joins.starts_with(&v.joins)
    }) {
        return None;
    }
    let mut fields = IndexMap::new();
    let mut values = Vec::new();
    for v in uses {
        let expr = &v.fields[0].0;
        if !plain_column(expr) {
            return None;
        }
        let col = slot(&mut fields, expr.clone(), name);
        values.push(if v.original.starts_with("CAST(") {
            format!("CAST({col} AS SIGNED)")
        } else {
            col
        });
    }
    if d == Dialect::Sqlite {
        // With an additional key lookup the row must be chosen only once.
        // Leave simple scalar lookups alone until a window is costed.
        let (keyed, owner) = keyed?;
        let grouped = keyed.contains("\0eligible_owners\0");
        if !grouped && (longest.joins.is_empty() || !first.predicate.is_empty()) {
            return None;
        }
        let filter = if first.predicate.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", first.predicate)
        };
        let body=format!("SELECT {alias}.\"__asq_owner\", {}, ROW_NUMBER() OVER (PARTITION BY {alias}.\"__asq_owner\" ORDER BY {}) AS \"__asq_choice\" FROM ({keyed}) AS {alias} {}{filter}",
            project(fields), first.order,longest.joins.join(" "));
        return Some((format!("\n LEFT JOIN ({body}) AS {name} ON {name}.\"__asq_owner\" = {owner} AND {name}.\"__asq_choice\" = 1"),values));
    }
    let (top, limit) = if d == Dialect::Mssql {
        ("TOP (1) ", "")
    } else {
        ("", " LIMIT 1")
    };
    let predicate = if first.predicate.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", first.predicate)
    };
    let sql = format!(
        "SELECT {top}{} FROM ({source}) AS {alias} {}{predicate} ORDER BY {}{limit}",
        project(fields),
        longest.joins.join(" "),
        first.order
    );
    Some((lateral(d, sql, name), values))
}

pub(super) fn plain_column(expr: &str) -> bool {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"\w+"\."\w+"$"#).unwrap());
    FIELD.is_match(expr)
}

fn ordered_json(d: Dialect, v: &Consumer) -> Option<String> {
    let mut args = Vec::new();
    for (expr, key) in &v.fields {
        if !plain_column(expr) || !crate::symbol(key) {
            return None;
        }
        args.push(format!("'{key}', {expr}"));
    }
    let args = args.join(", ");
    let order = if v.order.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", v.order)
    };
    Some(match d {
        Dialect::Postgres => format!("jsonb_agg(jsonb_build_object({args}){order})"),
        Dialect::Sqlite => format!("json_group_array(json_object({args}){order})"),
        Dialect::DuckDb => format!("to_json(list(json_object({args}){order}))"),
        _ => return None,
    })
}

fn summary(
    d: Dialect,
    source: &str,
    alias: &str,
    uses: &[&Consumer],
    name: &str,
    keyed: Option<&(String, String)>,
) -> Option<(String, Vec<String>)> {
    let sqlite = d == Dialect::Sqlite;
    let (source, partition) = if sqlite {
        (
            keyed?.0.as_str(),
            format!("PARTITION BY {alias}.\"__asq_owner\" "),
        )
    } else {
        (source, String::new())
    };
    let mut ranks = IndexMap::new();
    let mut fields = IndexMap::new();
    let mut values = Vec::new();
    for v in uses {
        if !v.joins.is_empty() {
            return None;
        }
        let expr = &v.fields[0].0;
        let pred = if matches!(v.predicate.as_str(), "" | "(1=1)" | "1=1") {
            None
        } else {
            Some(&v.predicate)
        };
        let (measure, empty) = match v.op {
            Operation::Aggregate => {
                static AGG: LazyLock<Regex> = LazyLock::new(|| {
                    Regex::new(r#"(?i)^(count|sum|max|min|avg)\((\*|"\w+"\."\w+")\)$"#).unwrap()
                });
                if !AGG.is_match(expr) || pred.is_some() {
                    return None;
                }
                let count = expr.to_ascii_uppercase().starts_with("COUNT(");
                (expr.clone(), (sqlite && count).then_some("0"))
            }
            Operation::Exists => {
                let hit = pred.map_or_else(
                    || "1".to_owned(),
                    |p| format!("CASE WHEN {p} THEN 1 ELSE 0 END"),
                );
                (format!("MAX({hit})"), Some("0"))
            }
            Operation::Pick => {
                if !plain_column(expr) {
                    return None;
                }
                let priority = pred
                    .map(|p| format!("CASE WHEN {p} THEN 0 ELSE 1 END, "))
                    .unwrap_or_default();
                let order = format!("{priority}{}", v.order);
                let next = ranks.len();
                let rank = ranks.entry(order).or_insert(next);
                let guard = pred.map(|p| format!(" AND ({p})")).unwrap_or_default();
                (
                    format!(
                        "MAX(CASE WHEN {alias}.\"__asq_pick{rank}\" = 1{guard} THEN {expr} END)"
                    ),
                    None,
                )
            }
            Operation::Json => {
                if pred.is_some() {
                    return None;
                }
                (
                    ordered_json(d, v)?,
                    Some(if d == Dialect::Postgres {
                        "'[]'::jsonb"
                    } else {
                        "'[]'"
                    }),
                )
            }
        };
        let mut col = slot(&mut fields, measure, name);
        if let Some(empty) = empty {
            col = format!("COALESCE({col}, {empty})")
        }
        if v.op == Operation::Exists {
            col = format!("({col} = 1)")
        }
        if d == Dialect::Mysql && v.original.trim_start().starts_with("CAST(") {
            col = format!("CAST({col} AS SIGNED)");
        }
        values.push(col);
    }
    let mut from = format!("({source}) AS {alias}");
    if !ranks.is_empty() {
        let ranks = ranks
            .into_iter()
            .map(|(order, n)| {
                format!("ROW_NUMBER() OVER ({partition}ORDER BY {order}) AS \"__asq_pick{n}\"")
            })
            .collect::<Vec<_>>()
            .join(", ");
        from = format!("(SELECT {alias}.*, {ranks} FROM {from}) AS {alias}");
    }
    let cols = project(fields);
    let join = if sqlite {
        let owner = &keyed?.1;
        format!("\n LEFT JOIN (SELECT {alias}.\"__asq_owner\", {cols} FROM {from} GROUP BY {alias}.\"__asq_owner\") AS {name} ON {name}.\"__asq_owner\" = {owner}")
    } else {
        lateral(d, format!("SELECT {cols} FROM {from}"), name)
    };
    Some((join, values))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volatile_sources_are_never_interned() {
        for expr in [
            "now()",
            "random ()",
            "counter.nextval()",
            "\"udf\"(x)",
            "a / b",
            "a -- b",
        ] {
            assert!(!stable(expr), "{expr}");
        }
        assert!(stable("SELECT SUM(x) FROM child WHERE (owner = :id)"));
    }
    #[test]
    fn bounded_windows_are_per_owner() {
        let (sql, k) = slice(
            ("SELECT * FROM details".into(), "k".into()),
            "r",
            "n DESC",
            2,
        );
        assert!(sql.contains("PARTITION BY \"r0\".\"__asq_owner\" ORDER BY n DESC"));
        assert!(sql.ends_with("\"__asq_rank\" <= 2"));
        assert_eq!(k, "k");
    }
}
