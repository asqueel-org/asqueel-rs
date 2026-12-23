//! A choice is a row, not a scalar per projected field. Intern the bound
//! relation and sort before emitting joins. A nested choice starts a new
//! scope whose owner is the winner of the preceding step.
use super::{
    shared_sources::{lateral, plain_column, stable},
    split_alias, Compiled, SelectContext,
};
use crate::Dialect;
use indexmap::IndexMap;
use std::collections::BTreeMap;

#[derive(Clone)]
struct Lookup {
    table: String,
    alias: String,
    condition: String,
    key: String,
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Source {
    table: String,
    alias: String,
    filter: String,
    order: String,
    key: String,
}

#[derive(Clone)]
enum Output {
    Column(String),
    Next(Box<Row>),
    Measure(String),
}

#[derive(Clone)]
pub(super) struct Row {
    source: Source,
    path: Vec<Lookup>,
    output: Output,
}
struct Use {
    row: Row,
    raw: String,
    token: String,
}
#[derive(Default)]
pub(super) struct Registry {
    lookups: BTreeMap<usize, Lookup>,
    reads: Vec<Use>,
    measures: Vec<String>,
}

impl Row {
    pub(super) fn capture(child: &SelectContext<'_>, plan: &Compiled) -> Option<Self> {
        let [column] = plan.projection.as_slice() else {
            return None;
        };
        let [pk] = child.root.physical_keys.as_slice() else {
            return None;
        };
        let alias = format!("\"{}0\"", child.alias_prefix);
        let key = child.root.column(pk).ok()?;
        if plan.has_group
            || !child.scalar_sources.is_empty()
            || !stable(&plan.filter)
            || !stable(&plan.ordering)
            || plan.filter.is_empty()
            || !plan.ordering.contains(&format!("{alias}.{key}"))
        {
            return None;
        }
        let mut path = vec![];
        for j in &child.join_order {
            let edge = child.direct.lookups.get(&(j + 1))?;
            // Only project through a to-one path after the selection. A join
            // participating in filtering or ordering belongs inside the choice.
            if plan.filter.contains(&edge.alias)
                || plan.ordering.contains(&edge.alias)
                || !edge.safe()
            {
                return None;
            }
            path.push(edge.clone());
        }
        let (expr, _) = split_alias(column).ok()?;
        let output = if plain_column(expr) {
            Output::Column(expr.into())
        } else if child
            .direct
            .measures
            .iter()
            .any(|m| m.trim() == expr.trim())
        {
            Output::Measure(expr.into())
        } else {
            let [use_] = child.direct.reads.as_slice() else {
                return None;
            };
            if expr.trim() != use_.raw.trim() {
                return None;
            }
            Output::Next(Box::new(use_.row.clone()))
        };
        let source = Source {
            table: child.root.qualified_name().ok()?,
            alias,
            filter: plan.filter.clone(),
            order: plan.ordering.clone(),
            key,
        };
        Some(Self {
            source,
            path,
            output,
        })
    }
}

impl Lookup {
    fn safe(&self) -> bool {
        // A custom join may replace the declared FK. Require the actual
        // equality to cover the full target PK and exclude disjunctions.
        let rhs = format!("{}.{}", self.alias, self.key);
        // A nullable forward edge adds a PK guard around the next lookup.
        // Match the exact wrapper emitted by get_relation_alias.
        let condition = match self.condition.split_once(" IS NOT NULL AND (") {
            Some((guard, rest)) if plain_column(guard) && !guard.starts_with(&self.alias) => {
                let Some(inner) = rest.strip_suffix(')') else {
                    return false;
                };
                inner
            }
            _ => self.condition.as_str(),
        };
        let Some((lhs, right)) = condition.rsplit_once('=') else {
            return false;
        };
        right.trim() == rhs
            && !lhs.contains(&self.alias)
            && !lhs.to_uppercase().contains(" OR ")
            && stable(&lhs.replace("COALESCE(", "("))
    }
}

impl Registry {
    pub(super) fn record_measure(&mut self, plan: &Compiled) {
        let [col] = plan.projection.as_slice() else {
            return;
        };
        let Ok((expr, _)) = split_alias(col) else {
            return;
        };
        if plan.has_joins || plan.has_order || plan.has_group || !stable(&plan.filter) {
            return;
        }
        if ["SUM(", "AVG(", "COUNT(", "MIN(", "MAX("].iter().any(|op| {
            expr.strip_prefix(op)
                .and_then(|v| v.strip_suffix(')'))
                .is_some_and(|arg| arg == "*" || plain_column(arg))
        }) {
            self.measures.push(format!("( {} )", plan.plan.sql));
        }
    }
    pub(super) fn lookup(
        &mut self,
        n: usize,
        table: String,
        alias: String,
        condition: String,
        key: String,
    ) {
        self.lookups.insert(
            n,
            Lookup {
                table,
                alias,
                condition,
                key,
            },
        );
    }
    pub(super) fn has_reads(&self) -> bool {
        !self.reads.is_empty()
    }
    pub(super) fn retain(&mut self, row: Row, raw: String, token: String, nested: bool) -> String {
        let text = if nested { raw.clone() } else { token.clone() };
        self.reads.push(Use { row, raw, token });
        text
    }
    pub(super) fn lower(
        &self,
        d: Dialect,
        uses: &str,
        enabled: bool,
    ) -> (Vec<String>, Vec<(String, String)>) {
        let mut plan = Plan::default();
        let mut frequencies = IndexMap::<&Source, usize>::new();
        for r in &self.reads {
            *frequencies.entry(&r.row.source).or_default() +=
                uses.matches(r.token.as_str()).count();
        }
        let mut values = vec![];
        for r in &self.reads {
            let shared = enabled
                && !uses.contains("__asq_row")
                && uses.contains(&r.token)
                && frequencies
                    .iter()
                    .any(|(s, n)| *n > 1 && s.table == r.row.source.table);
            let expression = if shared {
                plan.project(d, &r.row, &[])
            } else {
                r.raw.clone()
            };
            values.push((r.token.clone(), expression));
        }
        (plan.joins, values)
    }
}

#[derive(Default)]
struct Plan {
    rows: IndexMap<Source, String>,
    paths: IndexMap<(String, String), String>,
    joins: Vec<String>,
}

fn rebind(text: &str, scope: &[(String, String)]) -> String {
    scope.iter().fold(text.to_owned(), |s, (from, to)| {
        s.replace(&format!("{from}."), &format!("{to}."))
    })
}
impl Plan {
    fn project(&mut self, d: Dialect, row: &Row, outer: &[(String, String)]) -> String {
        let mut src = row.source.clone();
        src.filter = rebind(&src.filter, outer);
        src.order = rebind(&src.order, outer);
        let next = format!("\"__asq_row{}\"", self.rows.len());
        let name=self.rows.entry(src.clone()).or_insert_with(||{
            let Source{table,alias,filter,order,key}=&src;
            let join=if d==Dialect::Sqlite{
                format!("\n LEFT JOIN {table} AS {next} ON {next}.{key} = (SELECT {alias}.{key} FROM {table} AS {alias} WHERE {filter} ORDER BY {order} LIMIT 1)")
            }else{
                let (top,limit)=if d==Dialect::Mssql{("TOP (1) ","")}else{(""," LIMIT 1")};
                lateral(d,format!("SELECT {top}{alias}.* FROM {table} AS {alias} WHERE {filter} ORDER BY {order}{limit}"),&next)
            };
            self.joins.push(join);
            next
        }).clone();
        let mut scope = outer.to_vec();
        scope.push((src.alias, name.clone()));
        for lookup in &row.path {
            let path = format!("\"__asq_row_path{}\"", self.paths.len());
            let condition = rebind(&lookup.condition, &scope);
            let real = self
                .paths
                .entry((lookup.table.clone(), condition.clone()))
                .or_insert_with(|| {
                    let on = rebind(&condition, &[(lookup.alias.clone(), path.clone())]);
                    self.joins.push(format!(
                        "\n LEFT JOIN {} AS {path} ON {name}.{} IS NOT NULL AND ({on})",
                        lookup.table, src.key
                    ));
                    path
                });
            scope.push((lookup.alias.clone(), real.clone()));
        }
        match &row.output {
            Output::Column(expr) => rebind(expr, &scope),
            // An absent winner yields NULL even for a nested COUNT.
            Output::Measure(expr) => format!(
                "CASE WHEN {name}.{} IS NOT NULL THEN {} END",
                src.key,
                rebind(expr, &scope)
            ),
            Output::Next(child) => self.project(d, child, &scope),
        }
    }
}
