//! ROLLUP, CUBE and GROUPING SETS as query parameters.
//!
//! The ordinary group_by pipeline resolves the dimensions. This module keeps
//! the sets. It renders the native clause, or an equivalent UNION ALL.
use super::{dialects, split_alias, terms};
use crate::sql_parameters::sql_tokens;
use crate::{Dialect, Error};
use indexmap::IndexSet;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// The PostgreSQL and SQL Server limit on the sets of one GROUP BY.
const MAX_SETS: usize = 4096;
/// Twelve CUBE elements produce exactly `MAX_SETS` sets.
const MAX_CUBE: usize = 12;
/// SQLite and MySQL execute one SELECT for each set.
const MAX_BRANCHES: usize = 64;
/// The GROUPING mask must stay positive in a 32-bit integer.
const MAX_FLAGS: usize = 31;

const ROWS: &str = r#""asq_rows""#;
const GROUPS: &str = r#""asq_groups""#;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"'(?:''|[^'])*'|"(?:""|[^"])*"|`(?:``|[^`])*`|--[^\r\n]*|/\*[\s\S]*?\*/|:\w+|\d+\.\d+|\w+|\S"#).unwrap()
});

fn comment(token: &str) -> bool {
    token.starts_with("--") || token.starts_with("/*")
}

/// SQL words and function names are not case sensitive. Literals and quoted names are.
fn spelling(token: &str) -> String {
    let opaque = token.starts_with(['\'', '"', '`', ':', '$']) || token.ends_with('\'');
    if opaque {
        token.to_owned()
    } else {
        token.to_ascii_uppercase()
    }
}

/// The tokens of one SQL text without comments, with their source ranges.
struct Tokens {
    spelled: Vec<String>,
    ranges: Vec<std::ops::Range<usize>>,
}

impl Tokens {
    fn new(sql: &str) -> Self {
        let (spelled, ranges) = sql_tokens(&TOKEN, sql)
            .filter(|token| !comment(token.as_str()))
            .map(|token| (spelling(token.as_str()), token.range()))
            .unzip();
        Self { spelled, ranges }
    }

    fn is(&self, index: usize, text: &str) -> bool {
        self.spelled.get(index).is_some_and(|token| token == text)
    }

    fn close(&self, open: usize) -> Result<usize, Error> {
        close(&self.spelled, open).ok_or_else(|| Error::Query("unbalanced parentheses".into()))
    }
}

/// The index of the parenthesis that closes the one at `open`.
fn close(spelled: &[String], open: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (index, token) in spelled.iter().enumerate().skip(open) {
        match token.as_str() {
            "(" => depth += 1,
            ")" => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => (),
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Rollup,
    Cube,
    Sets,
}

/// The dimensions of one query and the elements of its grouping construct.
pub(crate) struct GroupingPlan {
    form: Form,
    /// Distinct dimensions, in the order of first use.
    keys: Vec<String>,
    /// Indexes in `keys`. A composite element has more than one index.
    elements: Vec<Vec<usize>>,
}

/// Split a list and reject an omitted item.
fn list<'t>(option: &str, text: &'t str) -> Result<Vec<&'t str>, Error> {
    let empty = || Error::Query(format!("{option} contains an empty dimension"));
    if text.trim_end().ends_with(',') {
        return Err(empty());
    }
    let items = terms(text)?;
    if items.iter().any(|item| item.is_empty()) {
        return Err(empty());
    }
    Ok(items)
}

/// Flatten the parentheses of a composite element.
fn dimensions(option: &str, text: &str) -> Result<Vec<String>, Error> {
    let mut names = Vec::new();
    for item in list(option, text)? {
        let tokens = Tokens::new(item);
        let last = tokens.spelled.len() - 1;
        if tokens.is(0, "(") && close(&tokens.spelled, 0) == Some(last) {
            let inner = &item[tokens.ranges[0].end..tokens.ranges[last].start];
            names.extend(dimensions(option, inner)?);
            continue;
        }
        for (index, token) in tokens.spelled.iter().enumerate() {
            let field = index > 0 && matches!(tokens.spelled[index - 1].as_str(), "$" | "@" | ".");
            if !field && matches!(token.as_str(), "ROLLUP" | "CUBE" | "GROUPING") {
                return Err(Error::Query(format!(
                    "{option} accepts dimensions, not a nested grouping construct"
                )));
            }
        }
        if !(tokens.spelled.iter()).any(|token| matches!(token.as_str(), "$" | "@")) {
            return Err(Error::Query(format!(
                "{option} requires a $field, an @relation path or an expression on them: {item}"
            )));
        }
        names.push(item.to_owned());
    }
    Ok(names)
}

impl GroupingPlan {
    pub(crate) fn parse(option: &str, value: &Value) -> Result<Self, Error> {
        let form = match option {
            "rollup" => Form::Rollup,
            "cube" => Form::Cube,
            _ => Form::Sets,
        };
        let mut plan = Self {
            form,
            keys: Vec::new(),
            elements: Vec::new(),
        };
        let checked = |text: &str| {
            if sql_tokens(&TOKEN, text).any(|token| comment(token.as_str())) {
                return Err(Error::Query(format!("{option} does not accept comments")));
            }
            Ok(())
        };
        if form == Form::Sets {
            let invalid = || {
                Error::Query(
                    "grouping_sets requires a nonempty array of strings. \
                     Use an empty string for the grand total"
                        .into(),
                )
            };
            let sets = value.as_array().filter(|sets| !sets.is_empty());
            for set in sets.ok_or_else(invalid)? {
                let text = set.as_str().ok_or_else(invalid)?;
                checked(text)?;
                let names = if text.trim().is_empty() {
                    Vec::new()
                } else {
                    dimensions(option, text)?
                };
                plan.push(option, names)?;
            }
        } else {
            let text = value
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| Error::Query(format!("{option} requires a nonempty string")))?;
            checked(text)?;
            for item in list(option, text)? {
                let names = dimensions(option, item)?;
                if let Some(name) = names.iter().find(|name| plan.keys.contains(name)) {
                    return Err(repeated(option, name));
                }
                plan.push(option, names)?;
            }
        }
        if form == Form::Cube && plan.elements.len() > MAX_CUBE {
            return Err(Error::Query(format!(
                "cube accepts at most {MAX_CUBE} elements: N elements produce 2^N sets"
            )));
        }
        let sets = plan.elements.len() + usize::from(form == Form::Rollup);
        if form != Form::Cube && sets > MAX_SETS {
            return Err(Error::Query(format!(
                "{option} produces more than {MAX_SETS} grouping sets"
            )));
        }
        Ok(plan)
    }

    fn push(&mut self, option: &str, names: Vec<String>) -> Result<(), Error> {
        let mut element = Vec::new();
        for name in names {
            let index = match self.keys.iter().position(|key| *key == name) {
                Some(index) => index,
                None => {
                    self.keys.push(name.clone());
                    self.keys.len() - 1
                }
            };
            if element.contains(&index) {
                return Err(repeated(option, &name));
            }
            element.push(index);
        }
        self.elements.push(element);
        Ok(())
    }

    /// The dimensions as an ordinary group_by list.
    pub(crate) fn columns(&self) -> String {
        self.keys.join(", ")
    }

    /// The expanded sets. ROLLUP and CUBE start with the detail set.
    fn sets(&self) -> Vec<Vec<usize>> {
        let elements = &self.elements;
        match self.form {
            Form::Rollup => (0..=elements.len())
                .rev()
                .map(|size| elements[..size].concat())
                .collect(),
            Form::Cube => {
                let mut choices: Vec<Vec<usize>> = (0..1_usize << elements.len())
                    .map(|mask| {
                        (0..elements.len())
                            .filter(|index| mask & (1_usize << *index) != 0)
                            .collect()
                    })
                    .collect();
                choices.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
                choices
                    .iter()
                    .map(|choice| {
                        let chosen = choice.iter().map(|index| elements[*index].as_slice());
                        chosen.collect::<Vec<_>>().concat()
                    })
                    .collect()
            }
            Form::Sets => elements.clone(),
        }
    }

    pub(super) fn expand_total(&self, dialect: Dialect) -> bool {
        dialect == Dialect::Mssql
            && (self.form != Form::Sets || self.elements.iter().any(Vec::is_empty))
    }

    /// The compact SQL form, from the rendered dimensions.
    pub(super) fn native(&self, rendered: &[String]) -> Result<String, Error> {
        if rendered.len() != self.keys.len() {
            return Err(Error::Query(
                "A grouping dimension must produce one SQL expression".into(),
            ));
        }
        let elements: Vec<_> = self
            .elements
            .iter()
            .map(|element| {
                let names: Vec<_> = element.iter().map(|i| rendered[*i].as_str()).collect();
                if self.form != Form::Sets && names.len() == 1 {
                    names[0].to_owned()
                } else {
                    format!("({})", names.join(", "))
                }
            })
            .collect();
        let name = match self.form {
            Form::Rollup => "ROLLUP",
            Form::Cube => "CUBE",
            Form::Sets => "GROUPING SETS",
        };
        Ok(format!("{name} ({})", elements.join(", ")))
    }

    /// One SELECT for each set, on filtered and joined rows read only once.
    pub(super) fn rewrite(
        &self,
        report: &Report<'_>,
        source: impl FnOnce(&str) -> Result<String, Error>,
    ) -> Result<String, Error> {
        let keys: Vec<_> = (report.keys.iter())
            .map(|key| Tokens::new(key).spelled)
            .collect();
        // Two paths can resolve to one SQL expression. Use the first index.
        let same: Vec<usize> = keys
            .iter()
            .enumerate()
            .map(|(index, key)| keys.iter().position(|k| k == key).unwrap_or(index))
            .collect();
        let sets: Vec<Vec<usize>> = self
            .sets()
            .into_iter()
            .map(|set| {
                let unique: IndexSet<usize> = set.into_iter().map(|key| same[key]).collect();
                unique.into_iter().collect()
            })
            .collect();
        if report.dialect != Dialect::Mssql && sets.len() > MAX_BRANCHES {
            return Err(Error::UnsupportedFeature(format!(
                "This dialect rewrites each grouping set as a SELECT. \
                 The limit is {MAX_BRANCHES} sets"
            )));
        }
        let fields = report
            .projection
            .iter()
            .map(|column| split_alias(column))
            .collect::<Result<Vec<_>, _>>()?;
        let mut values: Vec<String> = fields.iter().map(|(sql, _)| (*sql).to_owned()).collect();
        let order = report.order(&fields, &mut values)?;

        let mut by_length: Vec<usize> = (0..keys.len()).filter(|i| same[*i] == *i).collect();
        by_length.sort_by_key(|index| std::cmp::Reverse(keys[*index].len()));
        // MySQL has no result row for the grand total of an empty input.
        // A separate SELECT supplies that row for every input.
        let native = report.dialect == Dialect::Mysql
            && self.form == Form::Rollup
            && self.elements.iter().all(|element| element.len() == 1)
            && by_length.len() == keys.len()
            && !(values.iter().chain(&report.having))
                .any(|sql| Tokens::new(sql).spelled.iter().any(|t| t == "SELECT"));
        let branches: Vec<Mode> = if report.dialect == Dialect::Mssql {
            // SQL Server omits the total on an empty input. Preserve the native
            // grouping for nonempty input and supply just the missing total.
            let names: Vec<_> = same.iter().copied().map(key_name).collect();
            let mut modes = Vec::new();
            if !keys.is_empty() {
                modes.push(Mode::Server(self.native(&names)?));
            }
            for set in &sets {
                if set.is_empty() {
                    modes.push(Mode::Set(Vec::new()));
                }
            }
            modes
        } else if native {
            vec![Mode::Rollup, Mode::Set(Vec::new())]
        } else {
            sets.into_iter().map(Mode::Set).collect()
        };
        let mut scope = Scope {
            prefix: report.prefix,
            keys,
            by_length,
            aliases: (fields.iter())
                .filter_map(|(_, alias)| alias.map(|name| name.trim_matches('"')))
                .collect(),
            references: IndexSet::new(),
            aggregated: false,
        };
        let mut selects = Vec::new();
        for mode in &branches {
            let having = report.having.as_deref();
            let guarded;
            let guarded_total = report.dialect == Dialect::Mssql && !scope.keys.is_empty();
            let having = if guarded_total {
                let guard = if matches!(mode, Mode::Server(_)) {
                    "COUNT_BIG(*) > 0"
                } else {
                    "COUNT_BIG(*) = 0"
                };
                guarded = having.map_or_else(|| guard.to_owned(), |h| format!("{guard} AND ({h})"));
                Some(guarded.as_str())
            } else {
                having
            };
            selects.push(scope.select(mode, &values, fields.len(), having, guarded_total)?);
        }

        let mut columns: Vec<String> = (scope.keys.iter().enumerate())
            .filter(|(index, _)| same[*index] == *index)
            .map(|(index, _)| format!("{} AS \"k{index}\"", report.keys[index]))
            .collect();
        for (index, reference) in scope.references.iter().enumerate() {
            columns.push(format!("{reference} AS \"r{index}\""));
        }
        if columns.is_empty() {
            columns.push(r#"1 AS "r0""#.into());
        }
        let mut rows = source(&columns.join(",\n"))?;
        let hint = if report.dialect == Dialect::Mysql {
            // LIMIT prevents a merge of the CTE into each branch.
            rows.push_str(&format!("\nLIMIT {}", u64::MAX));
            ""
        } else {
            "MATERIALIZED "
        };
        let outer: Vec<String> = (fields.iter().enumerate())
            .map(|(index, (_, alias))| match alias {
                Some(alias) => format!("{GROUPS}.\"c{}\" AS {alias}", index + 1),
                None => format!("{GROUPS}.\"c{}\"", index + 1),
            })
            .collect();
        // A nested WITH is invalid in SQL Server. Insert the rendered
        // source only at a structural boundary, never inside user SQL.
        let from = if report.dialect == Dialect::Mssql {
            format!("({rows}) AS {ROWS}")
        } else {
            ROWS.to_owned()
        };
        let with = if report.dialect == Dialect::Mssql {
            String::new()
        } else {
            format!("WITH {ROWS} AS {hint}({rows})\n")
        };
        let joined = selects
            .into_iter()
            .map(|(projection, suffix)| format!("SELECT {projection}\nFROM {from}{suffix}"))
            .collect::<Vec<_>>()
            .join("\nUNION ALL\n");
        let mut sql = format!(
            "SELECT {}\n FROM ({with}{joined}) AS {GROUPS}",
            outer.join(",\n")
        );
        if !order.is_empty() {
            sql.push_str(&format!("\nORDER BY {order}"));
        }
        Ok(sql)
    }
}

fn repeated(option: &str, name: &str) -> Error {
    Error::Query(format!("{option} repeats the dimension {name}"))
}

/// SQLite has no grouping construct. MySQL has only WITH ROLLUP.
pub(super) fn rewrites(dialect: Dialect) -> bool {
    matches!(dialect, Dialect::Sqlite | Dialect::Mysql)
}

/// SQL Server names the bit mask of two or more dimensions GROUPING_ID.
pub(super) fn grouping_id(sql: &str) -> Result<String, Error> {
    let tokens = Tokens::new(sql);
    let mut out = String::new();
    let mut end = 0;
    for index in 0..tokens.spelled.len() {
        if !tokens.is(index, "GROUPING") || !tokens.is(index + 1, "(") {
            continue;
        }
        let last = tokens.close(index + 1)?;
        let args = &sql[tokens.ranges[index + 1].end..tokens.ranges[last].start];
        if terms(args)?.len() > 1 {
            out.push_str(&sql[end..tokens.ranges[index].start]);
            out.push_str("GROUPING_ID");
            end = tokens.ranges[index].end;
        }
    }
    out.push_str(&sql[end..]);
    Ok(out)
}

/// The rendered clauses of a query that needs a rewrite.
pub(super) struct Report<'r> {
    pub dialect: Dialect,
    /// The table aliases of this SELECT are this prefix and a number.
    pub prefix: &'r str,
    pub keys: Vec<String>,
    pub projection: Vec<String>,
    pub having: Option<String>,
    pub order: String,
    pub distinct: bool,
}

impl Report<'_> {
    /// Translate each sort key to a column of the combined rows. Add a hidden
    /// column to `values` for an expression that the query does not project.
    fn order(
        &self,
        fields: &[(&str, Option<&str>)],
        values: &mut Vec<String>,
    ) -> Result<String, Error> {
        if self.order.is_empty() {
            return Ok(String::new());
        }
        let mut result = Vec::new();
        for term in terms(&self.order)? {
            let parts = dialects::SORT
                .captures(term)
                .ok_or_else(|| Error::Query(format!("Invalid sort expression: {term}")))?;
            let expr = parts[1].trim();
            let suffix = &term[parts[1].len()..];
            let index = if expr.bytes().all(|c| c.is_ascii_digit()) {
                expr.parse::<usize>()
                    .ok()
                    .filter(|position| (1..=fields.len()).contains(position))
                    .ok_or_else(|| Error::Query(format!("Invalid sort position {expr}")))?
                    - 1
            } else {
                let spelled = Tokens::new(expr).spelled;
                let alias = fields.iter().position(|(_, alias)| {
                    alias.is_some_and(|name| {
                        name.trim_matches('"')
                            .eq_ignore_ascii_case(expr.trim_matches('"'))
                    })
                });
                let projected = alias.or_else(|| {
                    values
                        .iter()
                        .position(|v| Tokens::new(v).spelled == spelled)
                });
                match projected {
                    Some(index) => index,
                    None if self.distinct => {
                        return Err(Error::UnsupportedFeature(
                            "ORDER BY expressions must be projected with DISTINCT".into(),
                        ))
                    }
                    None => {
                        values.push(expr.to_owned());
                        values.len() - 1
                    }
                }
            };
            result.push(format!("{GROUPS}.\"c{}\"{suffix}", index + 1));
        }
        Ok(dialects::order(result.join(", "), self.dialect, &[], false)?.0)
    }
}

/// The dimensions that one SELECT groups.
enum Mode {
    Server(String),
    Set(Vec<usize>),
    /// The MySQL WITH ROLLUP on every dimension.
    Rollup,
}

struct Scope<'r> {
    prefix: &'r str,
    keys: Vec<Vec<String>>,
    /// Distinct dimensions, longest first.
    by_length: Vec<usize>,
    aliases: Vec<&'r str>,
    /// Columns that aggregate arguments read from the source rows.
    references: IndexSet<String>,
    /// True after an aggregate outside a subquery.
    aggregated: bool,
}

fn key_name(key: usize) -> String {
    format!("{ROWS}.\"k{key}\"")
}

impl Scope<'_> {
    fn select(
        &mut self,
        mode: &Mode,
        values: &[String],
        projected: usize,
        having: Option<&str>,
        guarded_total: bool,
    ) -> Result<(String, String), Error> {
        self.aggregated = false;
        let mut columns = Vec::new();
        for (index, value) in values.iter().enumerate() {
            columns.push(self.expression(value, mode, index >= projected)?);
        }
        let total = matches!(mode, Mode::Set(set) if set.is_empty());
        if total && !self.aggregated && !guarded_total {
            // An aggregate is necessary to get one row for the grand total.
            columns[0] = format!("CASE WHEN COUNT(*) >= 0 THEN {} END", columns[0]);
        }
        let columns: Vec<_> = (columns.iter().enumerate())
            .map(|(index, sql)| format!("{sql} AS \"c{}\"", index + 1))
            .collect();
        let mut sql = String::new();
        let mut having = having
            .map(|text| self.expression(text, mode, true))
            .transpose()?;
        match mode {
            Mode::Server(group) => sql.push_str(&format!("\nGROUP BY {group}")),
            Mode::Set(set) if set.is_empty() => (),
            Mode::Set(set) => {
                let names: Vec<_> = set.iter().copied().map(key_name).collect();
                sql.push_str(&format!("\nGROUP BY {}", names.join(", ")));
            }
            Mode::Rollup => {
                let names: Vec<_> = (0..self.keys.len()).map(key_name).collect();
                sql.push_str(&format!("\nGROUP BY {} WITH ROLLUP", names.join(", ")));
                // The first dimension is omitted only in the grand total.
                let detail = format!("GROUPING({}) = 0", names[0]);
                having = Some(match having {
                    Some(text) => format!("{detail} AND ({text})"),
                    None => detail,
                });
            }
        }
        if let Some(text) = having {
            sql.push_str(&format!("\nHAVING {text}"));
        }
        Ok((columns.join(", "), sql))
    }

    /// Replace the dimensions, GROUPING and the aggregate operands of one expression.
    fn expression(&mut self, sql: &str, mode: &Mode, aliases: bool) -> Result<String, Error> {
        let tokens = Tokens::new(sql);
        let mut out = String::new();
        let mut end = 0;
        let mut index = 0;
        // One entry for each open parenthesis: true for a subquery.
        let mut selects = Vec::new();
        while index < tokens.spelled.len() {
            let nested = selects.contains(&true);
            let word = tokens.spelled[index].as_str();
            let called = tokens.is(index + 1, "(");
            let qualified = index > 0 && tokens.is(index - 1, ".");
            let replaced = if let Some((key, next)) = self.key_at(&tokens.spelled, index) {
                let value = match mode {
                    Mode::Set(set) if !set.contains(&key) => "NULL".to_owned(),
                    _ => key_name(key),
                };
                Some((next, value))
            } else if word == "GROUPING" && called {
                let last = tokens.close(index + 1)?;
                let args = &sql[tokens.ranges[index + 1].end..tokens.ranges[last].start];
                Some((last + 1, self.flags(args, mode)?))
            } else if called && !qualified && aggregate(&tokens, index)? {
                let mut last = tokens.close(index + 1)?;
                if tokens.is(last + 1, "FILTER") && tokens.is(last + 2, "(") {
                    last = tokens.close(last + 2)?;
                }
                let text = &sql[tokens.ranges[index].start..tokens.ranges[last].end];
                let value = self.sources(text);
                if !nested {
                    self.aggregated = true;
                } else if value != text {
                    return Err(Error::UnsupportedFeature(
                        "This dialect cannot use an outer column in an aggregate of a \
                         subquery with grouping sets"
                            .into(),
                    ));
                }
                Some((last + 1, value))
            } else if self.reference(&tokens.spelled, index) {
                return Err(Error::Query(format!(
                    "{} is neither grouped nor aggregated",
                    tokens.spelled[index..index + 3].concat()
                )));
            } else if word == "OVER" && called && !nested {
                return Err(Error::UnsupportedFeature(
                    "This dialect does not support window functions with grouping sets. \
                     Use query() on the report"
                        .into(),
                ));
            } else {
                let name = word.trim_matches('"');
                let cast = index > 0 && tokens.is(index - 1, "AS");
                if aliases
                    && !(nested || called || qualified || cast)
                    && !tokens.is(index + 1, ".")
                    && self.aliases.iter().any(|a| a.eq_ignore_ascii_case(name))
                {
                    return Err(Error::UnsupportedFeature(format!(
                        "Repeat the expression of {name}: HAVING and sort expressions \
                         cannot use a result alias with grouping sets"
                    )));
                }
                None
            };
            if let Some((next, value)) = replaced {
                out.push_str(&sql[end..tokens.ranges[index].start]);
                out.push_str(&value);
                end = tokens.ranges[next - 1].end;
                index = next;
                continue;
            }
            match word {
                "(" => selects.push(tokens.is(index + 1, "SELECT") || tokens.is(index + 1, "WITH")),
                ")" => {
                    selects.pop();
                }
                _ => (),
            }
            index += 1;
        }
        out.push_str(&sql[end..]);
        Ok(out)
    }

    /// The dimension that starts at `start`, and the index after it.
    fn key_at(&self, spelled: &[String], start: usize) -> Option<(usize, usize)> {
        self.by_length.iter().copied().find_map(|key| {
            let tokens = self.keys[key].as_slice();
            let next = start + tokens.len();
            let bounded = (start == 0 || matches!(spelled[start - 1].as_str(), "(" | ","))
                && (next == spelled.len()
                    || spelled
                        .get(next)
                        .is_some_and(|token| matches!(token.as_str(), ")" | ",")));
            let found = spelled.get(start..next)? == tokens;
            (found && (bounded || atomic(tokens))).then_some((key, next))
        })
    }

    /// The bit mask of GROUPING. The first argument has the highest bit.
    fn flags(&self, args: &str, mode: &Mode) -> Result<String, Error> {
        let args = terms(args)?;
        if args.len() > MAX_FLAGS {
            return Err(Error::Query(format!(
                "GROUPING accepts at most {MAX_FLAGS} dimensions"
            )));
        }
        let mut bits = 0_u32;
        let mut names = Vec::new();
        for arg in args {
            let spelled = Tokens::new(arg).spelled;
            let key = (self.by_length.iter().copied())
                .find(|key| self.keys[*key] == spelled)
                .ok_or_else(|| {
                    Error::Query(format!("GROUPING requires a dimension of the query: {arg}"))
                })?;
            let omitted = matches!(mode, Mode::Set(set) if !set.contains(&key));
            bits = (bits << 1) | u32::from(omitted);
            names.push(key_name(key));
        }
        Ok(match mode {
            Mode::Set(_) => bits.to_string(),
            Mode::Server(_) if names.len() > 1 => format!("GROUPING_ID({})", names.join(", ")),
            Mode::Server(_) | Mode::Rollup => format!("GROUPING({})", names.join(", ")),
        })
    }

    /// True for a column of this SELECT, such as `"t0"."id"`.
    fn reference(&self, spelled: &[String], index: usize) -> bool {
        let scoped = spelled[index]
            .strip_prefix('"')
            .and_then(|name| name.strip_suffix('"'))
            .and_then(|name| name.strip_prefix(self.prefix))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
        scoped
            && spelled.get(index + 1).is_some_and(|token| token == ".")
            && (spelled.get(index + 2)).is_some_and(|token| token.starts_with('"'))
    }

    /// Read the columns of an aggregate from the common source rows.
    fn sources(&mut self, sql: &str) -> String {
        let tokens = Tokens::new(sql);
        let mut out = String::new();
        let mut end = 0;
        for index in 0..tokens.spelled.len() {
            if !self.reference(&tokens.spelled, index) {
                continue;
            }
            let name = tokens.spelled[index..index + 3].concat();
            let (slot, _) = self.references.insert_full(name);
            out.push_str(&sql[end..tokens.ranges[index].start]);
            out.push_str(&format!("{ROWS}.\"r{slot}\""));
            end = tokens.ranges[index + 2].end;
        }
        out.push_str(&sql[end..]);
        out
    }
}

/// True when adjacent operators cannot change the meaning of the expression.
fn atomic(tokens: &[String]) -> bool {
    let last = tokens.len().saturating_sub(1);
    if last == 0 || (last == 2 && tokens[1] == "." && tokens[0].starts_with('"')) {
        return true;
    }
    if tokens[0] == "CASE" {
        let mut depth = 0_usize;
        let first_end = tokens.iter().position(|token| {
            match token.as_str() {
                "CASE" => depth += 1,
                "END" => depth -= 1,
                _ => (),
            }
            depth == 0
        });
        return first_end == Some(last);
    }
    let open = usize::from(tokens[0] != "(");
    tokens[open] == "(" && close(tokens, open) == Some(last)
}

/// The SQLite and MySQL aggregates. SQLite MIN and MAX with two or more
/// arguments are scalar functions.
fn aggregate(tokens: &Tokens, index: usize) -> Result<bool, Error> {
    Ok(match tokens.spelled[index].as_str() {
        "MIN" | "MAX" => {
            let last = tokens.close(index + 1)?;
            let mut depth = 0_usize;
            !tokens.spelled[index + 2..last].iter().any(|token| {
                match token.as_str() {
                    "(" => depth += 1,
                    ")" => depth -= 1,
                    _ => (),
                }
                depth == 0 && token == ","
            })
        }
        name => matches!(
            name,
            "COUNT"
                | "COUNT_BIG"
                | "SUM"
                | "AVG"
                | "TOTAL"
                | "GROUP_CONCAT"
                | "STRING_AGG"
                | "MEDIAN"
                | "STD"
                | "STDDEV"
                | "STDDEV_POP"
                | "STDDEV_SAMP"
                | "VARIANCE"
                | "VAR_POP"
                | "VAR_SAMP"
                | "BIT_AND"
                | "BIT_OR"
                | "BIT_XOR"
                | "JSON_GROUP_ARRAY"
                | "JSON_GROUP_OBJECT"
                | "JSONB_GROUP_ARRAY"
                | "JSONB_GROUP_OBJECT"
                | "JSON_ARRAYAGG"
                | "JSON_OBJECTAGG"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sets(option: &str, value: Value) -> Vec<Vec<usize>> {
        GroupingPlan::parse(option, &value).unwrap().sets()
    }

    #[test]
    fn expand_in_hierarchy_order() {
        assert_eq!(
            sets("rollup", json!("$a,$b,$c")),
            [vec![0, 1, 2], vec![0, 1], vec![0], vec![]]
        );
        assert_eq!(
            sets("cube", json!("$a,$b,$c")),
            [
                vec![0, 1, 2],
                vec![0, 1],
                vec![0, 2],
                vec![1, 2],
                vec![0],
                vec![1],
                vec![2],
                vec![]
            ]
        );
        assert_eq!(
            sets("rollup", json!("($a,$b),$c")),
            [vec![0, 1, 2], vec![0, 1], vec![]]
        );
        assert_eq!(
            sets("grouping_sets", json!(["$a", "", "$b,$a", "$a", ""])),
            [vec![0], vec![], vec![1, 0], vec![0], vec![]]
        );
    }

    #[test]
    fn functions_keep_their_commas() {
        let plan = GroupingPlan::parse("rollup", &json!("COALESCE($a, 0), $b")).unwrap();
        assert_eq!(plan.keys, ["COALESCE($a, 0)", "$b"]);
    }

    #[test]
    fn sql_server_masks_use_grouping_id() {
        assert_eq!(
            grouping_id("GROUPING(a) + GROUPING(a, f(b, c))").unwrap(),
            "GROUPING(a) + GROUPING_ID(a, f(b, c))"
        );
        assert_eq!(grouping_id("'GROUPING(a,b)'").unwrap(), "'GROUPING(a,b)'");
    }

    #[test]
    fn a_dimension_is_replaced_only_as_a_complete_operand() {
        let key = |sql: &str| Tokens::new(sql).spelled;
        assert!(atomic(&key(r#""t0"."a""#)));
        assert!(atomic(&key("f(a, b)")));
        assert!(atomic(&key("CASE WHEN a THEN CASE WHEN b THEN 1 END END")));
        assert!(!atomic(&key("a + b")));
        assert!(!atomic(&key("f(a) + f(b)")));
    }
}
