//! `recursiveRelation`: the rows that one or more steps of a declared path
//! collect from an owner row, as a predicate on the primary key of these rows.
//!
//! `Walk` is the path resolved on the model. `Closure` is the recursive CTE,
//! built from physical identifiers only. The dialect selects one of two forms:
//! a CTE inside the predicate for one owner row, or a CTE for all the owners on MySQL and SQL Server
//! at the start of the statement.
use super::super::{Active, SelectContext};
use crate::{ident, relations::VirtualRelation, symbol, Dialect, Error, Table, TableModel};
use std::fmt::Write;

const WALK: &str = "__asq_walk";
const ROW: &str = "__asq_row";

/// One relation of the path, with the logical keys of its two sides.
struct Hop<'a> {
    origin: &'a TableModel,
    target: &'a TableModel,
    keys: Vec<(&'a str, &'a str)>,
    insensitive: bool,
}

struct Walk<'a> {
    relation: Vec<Hop<'a>>,
    through: Vec<Hop<'a>>,
    /// The table of the collected rows.
    rows: &'a TableModel,
}

struct Equality {
    left: String,
    right: String,
    insensitive: bool,
}

impl Equality {
    fn render(&self) -> String {
        if self.insensitive {
            format!("lower({})=lower({})", self.left, self.right)
        } else {
            format!("{}={}", self.left, self.right)
        }
    }
}

struct Join {
    table: String,
    alias: String,
    on: Vec<Equality>,
}

/// One SELECT of the CTE. Only inner joins: SQL Server rejects an outer join
/// in the recursive member.
struct Member {
    table: String,
    alias: String,
    joins: Vec<Join>,
    filter: Vec<Equality>,
    /// The primary key of the collected row.
    keys: Vec<String>,
}

struct Closure {
    seed: Member,
    step: Member,
}

fn column(alias: &str, model: &TableModel, name: &str) -> Result<String, Error> {
    Ok(format!("{}.{}", ident(alias)?, model.column(name)?))
}

fn conjunction(items: &[Equality]) -> String {
    items
        .iter()
        .map(Equality::render)
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn numbered(prefix: &str, count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("\"{prefix}{n}\"")).collect()
}

impl Table {
    /// Resolve each relation of a path. Only the last one can collect many rows.
    fn hops<'a>(
        &'a self,
        label: &str,
        start: &'a TableModel,
        path: &str,
        single: bool,
    ) -> Result<Vec<Hop<'a>>, Error> {
        let invalid = |reason: String| Error::Relation(format!("{label}: {reason}"));
        let mut model = start;
        let mut hops = Vec::new();
        let steps: Vec<_> = path.trim().split('.').collect();
        for (index, step) in steps.iter().enumerate() {
            let name = step
                .strip_prefix('@')
                .filter(|name| symbol(name))
                .ok_or_else(|| invalid(format!("expected a relation path, not {path}")))?;
            if !self.relations.contains(&model.fullname, name) {
                return Err(invalid(if model.virtual_relations.contains_key(name) {
                    format!("{step} is a virtual relation, use a declared relation")
                } else {
                    format!("unknown relation {}.{step}", model.fullname)
                }));
            }
            let edge = self
                .relations
                .lookup(&model.fullname, name)
                .map_err(|error| invalid(error.to_string()))?;
            if edge.many && (single || index + 1 < steps.len()) {
                return Err(invalid(format!("{step} must reach one record")));
            }
            if edge.switches_store {
                return Err(Error::UnsupportedFeature(format!(
                    "{label}: {step} cannot switch database stores"
                )));
            }
            if let Some(key) = edge.custom_condition {
                return Err(Error::UnsupportedFeature(format!(
                    "{label}: {step} with {key}= is not available in a recursive relation"
                )));
            }
            let target = self.relation_target(&edge.target.table)?;
            let (from, to) = (edge.origin.keys(), edge.target.keys());
            if from.len() != to.len() {
                return Err(invalid(format!("{step}: relation key length mismatch")));
            }
            if from.iter().any(|key| !model.columns.contains_key(key))
                || to.iter().any(|key| !target.columns.contains_key(key))
            {
                return Err(Error::UnsupportedFeature(format!(
                    "{label}: {step} requires physical key columns"
                )));
            }
            hops.push(Hop {
                origin: model,
                target,
                keys: from
                    .iter()
                    .map(String::as_str)
                    .zip(to.iter().map(String::as_str))
                    .collect(),
                insensitive: edge.insensitive,
            });
            model = target;
        }
        Ok(hops)
    }

    fn walk<'a>(
        &'a self,
        owner: &'a TableModel,
        relation: &VirtualRelation,
    ) -> Result<Walk<'a>, Error> {
        let label = format!("{}.@{}", owner.fullname, relation.name);
        let path = relation.relation.as_deref().unwrap_or_default();
        let hops = self.hops(&label, owner, path, false)?;
        let rows = hops.last().map_or(owner, |hop| hop.target);
        let through = match relation.through.as_deref() {
            Some(path) => self.hops(&label, rows, path, true)?,
            None => Vec::new(),
        };
        let end = through.last().map_or(rows, |hop| hop.target);
        if end.fullname != owner.fullname {
            return Err(Error::Relation(format!(
                "{label}: a complete step must return to {}, not to {}",
                owner.fullname, end.fullname
            )));
        }
        if rows.physical_keys.is_empty() {
            return Err(Error::Relation(format!(
                "{label}: {} requires a primary key",
                rows.fullname
            )));
        }
        Ok(Walk {
            relation: hops,
            through,
            rows,
        })
    }

    /// Check the recursive relations of the root table without a query.
    pub(crate) fn check_recursive_relations(&self) -> Result<(), Error> {
        let model = &self.model;
        for relation in model.virtual_relations.values().filter(|r| r.recursive) {
            if self.relations.contains(&model.fullname, &relation.name) {
                return Err(Error::Relation(format!(
                    "Duplicate relation: {}.@{}",
                    model.fullname, relation.name
                )));
            }
            self.walk(model, relation)?;
        }
        Ok(())
    }
}

impl Walk<'_> {
    /// Join each hop to the preceding table. Return the alias of the last one.
    fn join(
        hops: &[Hop<'_>],
        prefix: &str,
        mut previous: String,
        joins: &mut Vec<Join>,
    ) -> Result<String, Error> {
        for hop in hops {
            let alias = format!("{prefix}{}", joins.len());
            joins.push(Join {
                table: hop.target.qualified_name()?,
                on: hop
                    .keys
                    .iter()
                    .map(|(from, to)| {
                        Ok(Equality {
                            left: column(&alias, hop.target, to)?,
                            right: column(&previous, hop.origin, from)?,
                            insensitive: hop.insensitive,
                        })
                    })
                    .collect::<Result<_, Error>>()?,
                alias: alias.clone(),
            });
            previous = alias;
        }
        Ok(previous)
    }

    fn row_keys(&self, alias: &str) -> Result<Vec<String>, Error> {
        self.rows
            .physical_keys
            .iter()
            .map(|key| column(alias, self.rows, key))
            .collect()
    }

    /// `owner` limits the seed to one owner row. Without it the CTE covers all the owners.
    fn closure(&self, owner: Option<&[String]>) -> Result<Closure, Error> {
        let (first, rest) = self
            .relation
            .split_first()
            .expect("a relation path has a step");
        let alias = "__asq_seed".to_owned();
        let filter = match owner {
            Some(values) => self
                .owners(&alias)?
                .into_iter()
                .zip(values)
                .map(|(left, right)| Equality {
                    left,
                    right: right.clone(),
                    insensitive: first.insensitive,
                })
                .collect(),
            None => Vec::new(),
        };
        let mut joins = Vec::new();
        let last = Self::join(rest, "__asq_s", alias.clone(), &mut joins)?;
        let seed = Member {
            table: first.target.qualified_name()?,
            alias,
            joins,
            filter,
            keys: self.row_keys(&last)?,
        };
        // Read the collected row again: its fields lead to the next record.
        let mut joins = vec![Join {
            table: self.rows.qualified_name()?,
            alias: ROW.into(),
            on: self
                .row_keys(ROW)?
                .into_iter()
                .zip(numbered("k", self.rows.physical_keys.len()))
                .map(|(left, key)| Equality {
                    left,
                    right: format!("\"{WALK}\".{key}"),
                    insensitive: false,
                })
                .collect(),
        }];
        let start = Self::join(&self.through, "__asq_t", ROW.into(), &mut joins)?;
        let last = Self::join(&self.relation, "__asq_s", start, &mut joins)?;
        Ok(Closure {
            seed,
            step: Member {
                table: String::new(),
                alias: WALK.into(),
                joins,
                filter: Vec::new(),
                keys: self.row_keys(&last)?,
            },
        })
    }

    /// The columns of the seed that identify the owner row.
    fn owners(&self, alias: &str) -> Result<Vec<String>, Error> {
        let first = &self.relation[0];
        first
            .keys
            .iter()
            .map(|(_, key)| column(alias, first.target, key))
            .collect()
    }
}

impl Member {
    fn render(&self, columns: &[String], table: &str, extra: Option<&str>) -> String {
        let mut sql = format!(
            "SELECT {} FROM {table} AS \"{}\"",
            columns.join(", "),
            self.alias
        );
        for join in &self.joins {
            let on = conjunction(&join.on);
            write!(
                sql,
                " INNER JOIN {} AS \"{}\" ON {on}",
                join.table, join.alias
            )
            .expect("write to a string");
        }
        let mut tests: Vec<_> = self.filter.iter().map(Equality::render).collect();
        tests.extend(extra.map(str::to_owned));
        if !tests.is_empty() {
            write!(sql, " WHERE {}", tests.join(" AND ")).expect("write to a string");
        }
        sql
    }
}

impl Closure {
    /// The rows of one owner. UNION removes a repeated row, so a cycle ends.
    fn nested(&self, dialect: Dialect) -> String {
        let keys = numbered("k", self.seed.keys.len());
        let list = keys.join(", ");
        // DuckDB compares several columns with a correlated subquery only as one row value.
        let output = if dialect == Dialect::DuckDb && keys.len() > 1 {
            format!("row({list})")
        } else {
            list.clone()
        };
        format!(
            "WITH RECURSIVE \"{WALK}\" ({list}) AS ({} UNION {}) SELECT {output} FROM \"{WALK}\"",
            self.seed.render(&self.seed.keys, &self.seed.table, None),
            self.step
                .render(&self.step.keys, &format!("\"{WALK}\""), None),
        )
    }

    /// The rows of all the owners, for SQL Server. The recursive member accepts
    /// only UNION ALL. The path of the visited keys stops a cycle. Hexadecimal
    /// keys cannot contain the separators.
    fn statement(&self, name: &str, owners: &[String], dialect: Dialect) -> String {
        let code = |keys: &[String]| {
            keys.iter()
                .map(|key| format!("CONVERT(varchar(max), CONVERT(varbinary(max), {key}), 2)"))
                .collect::<Vec<_>>()
                .join(", '.', ")
        };
        let owner_names = numbered("o", owners.len());
        let mut names = owner_names.clone();
        names.extend(numbered("k", self.seed.keys.len()));

        let mut seed = owners.to_vec();
        seed.extend(self.seed.keys.iter().cloned());
        let mut step: Vec<_> = owner_names
            .iter()
            .map(|owner| format!("\"{WALK}\".{owner}"))
            .collect();
        step.extend(self.step.keys.iter().cloned());
        // MySQL can materialize a correlated recursive seed once and reuse
        // the first owner's rows. Keep the owner key in every recursion step.
        if dialect == Dialect::Mysql {
            return format!(
                "{name} ({}) AS ({} UNION DISTINCT {})",
                names.join(", "),
                self.seed.render(&seed, &self.seed.table, None),
                self.step.render(&step, name, None)
            );
        }
        names.push("\"path\"".into());
        seed.push(format!(
            "CAST(CONCAT('/', {}, '/') AS varchar(max))",
            code(&self.seed.keys)
        ));
        let next = code(&self.step.keys);
        step.push(format!(
            "CAST(CONCAT(\"{WALK}\".\"path\", {next}, '/') AS varchar(max))"
        ));
        let unseen = format!("CHARINDEX(CONCAT('/', {next}, '/'), \"{WALK}\".\"path\")=0");
        format!(
            "{name} ({}) AS ({} UNION ALL {})",
            names.join(", "),
            self.seed.render(&seed, &self.seed.table, None),
            self.step.render(&step, name, Some(&unseen)),
        )
    }
}

impl<'a> SelectContext<'a> {
    /// The table of the collected rows and the predicate that selects them.
    /// Each row occurs once for an owner, for any number of paths.
    pub(super) fn recursive_condition(
        &mut self,
        relation: &VirtualRelation,
        owner: &'a TableModel,
        base: usize,
        active: &Active<'a>,
    ) -> Result<(String, String), Error> {
        let table = self.table;
        let dialect = table.dialect;
        let walk = table.walk(owner, relation)?;
        for hop in walk.through.iter().chain(&walk.relation) {
            table.require_columns(&hop.target.fullname)?;
            for (from, to) in &hop.keys {
                self.current.field(hop.origin, WALK.into(), from);
                self.current.field(hop.target, WALK.into(), to);
            }
        }
        let first = &walk.relation[0];
        let fields: Vec<_> = walk
            .rows
            .physical_keys
            .iter()
            .map(|key| format!("${key}"))
            .collect();
        let condition = if matches!(dialect, Dialect::Mssql | Dialect::Mysql) {
            let name = ident(&format!("{WALK}.{}.{}", owner.fullname, relation.name))?;
            let statement =
                walk.closure(None)?
                    .statement(&name, &walk.owners("__asq_seed")?, dialect);
            self.bindings.declare_recursion(name.clone(), statement);
            let qualified = |name: String| format!("\"{WALK}\".{name}");
            let mut tests: Vec<_> = numbered("k", fields.len())
                .into_iter()
                .zip(fields)
                .map(|(key, field)| Equality {
                    left: qualified(key),
                    right: field,
                    insensitive: false,
                })
                .collect();
            tests.extend(
                numbered("o", first.keys.len())
                    .into_iter()
                    .zip(&first.keys)
                    .map(|(key, (from, _))| Equality {
                        left: qualified(key),
                        right: format!("#THIS.{from}"),
                        insensitive: first.insensitive,
                    }),
            );
            format!(
                "EXISTS (SELECT 1 FROM {name} AS \"{WALK}\" WHERE {})",
                conjunction(&tests)
            )
        } else {
            let values = first
                .keys
                .iter()
                .map(|(from, _)| self.resolve_from(from, owner, base, active.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            // The CTE belongs to the scope of the owner. It is not Asqueel text.
            let slot = self
                .bindings
                .owner_slot("rows", walk.closure(Some(&values))?.nested(dialect))?;
            let list = fields.join(",");
            match (dialect, fields.len()) {
                (_, 1) => format!("{list} IN :{slot}"),
                (Dialect::DuckDb, _) => format!("row({list}) IN :{slot}"),
                _ => format!("({list}) IN :{slot}"),
            }
        };
        Ok((walk.rows.fullname.clone(), condition))
    }
}

impl crate::SelectPlan {
    /// Declare the pending CTEs at the start of the complete statement.
    /// The path ends each cycle, so the limit of 100 levels does not apply.
    pub(crate) fn declare_recursions(&mut self, dialect: Dialect) {
        let definitions = std::mem::take(&mut self.recursions);
        if definitions.is_empty() {
            return;
        }
        let list = definitions.into_values().collect::<Vec<_>>().join(", ");
        let start = if dialect == Dialect::Mysql {
            "WITH RECURSIVE"
        } else {
            "WITH"
        };
        self.sql = match self.sql.strip_prefix("WITH ") {
            Some(rest) => format!("{start} {list}, {rest}"),
            None => format!("{start} {list}\n{}", self.sql),
        };
        if dialect == Dialect::Mssql {
            self.sql.push_str("\nOPTION (MAXRECURSION 0)");
        }
    }
}
