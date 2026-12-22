//! Python _sql_parameters: named bindings outside SQL literals, identifiers and comments.
use crate::Dialect;
use regex::Regex;
use std::{cell::RefCell, ops::Range, sync::LazyLock};

impl crate::SelectPlan {
    // adapters.base.prepare_arguments removes one marker after model-aware compilation.
    pub(crate) fn prepare_arguments(
        mut self,
        dialect: Dialect,
        environment: Option<&crate::QueryEnvironment>,
    ) -> Result<crate::CompiledQuery, crate::Error> {
        if let Some(env) = environment {
            let env = env.snapshot();
            if let Some(store) = env.get("storename").filter(|v| crate::policies::truthy(v)) {
                self.params
                    .entry("env_storename".into())
                    .or_insert_with(|| store.clone());
            }
        }
        let template = if !matches!(dialect, Dialect::DuckDb | Dialect::Postgres)
            && !collection_matches(&self.sql, dialect).is_empty()
        {
            Some((dialect, std::sync::Arc::new(self.clone())))
        } else {
            None
        };
        for value in self.params.values_mut() {
            if let Some(text) = value.as_str() {
                if text.starts_with(r"\$") || text.starts_with(r"\@") {
                    *value = text[1..].into();
                }
            }
        }
        // Python compile_plan keeps the plan values to report missing placeholders.
        let plan_params: std::collections::BTreeSet<String> = self.params.keys().cloned().collect();
        self.sql = self.sql.replace(r"\:", "\x01");
        // Python prepare_sql: GenroPy defaults missing bindings to None.
        let used: std::collections::BTreeSet<String> = parameter_matches(&self.sql, dialect, None)
            .map(|m| self.sql[m.start + 1..m.end].to_owned())
            .collect();
        for name in &used {
            self.params.entry(name.clone()).or_default();
        }
        let collections: std::collections::BTreeSet<String> = if used.is_empty() {
            Default::default()
        } else {
            collection_matches(&self.sql, dialect)
                .into_iter()
                .map(|(m, _, _)| self.sql[m.start + 1..m.end].to_owned())
                .collect()
        };
        for name in &collections {
            if !self.params[name].is_array() && !self.params[name].is_null() {
                return Err(crate::Error::Query(format!(
                    "Expected a collection for {name}"
                )));
            }
        }
        // Python _public_parameters: without environment and compiler names.
        let placeholders: std::collections::BTreeSet<String> = used
            .iter()
            .filter(|name| {
                !name
                    .strip_prefix("env_")
                    .is_some_and(|key| self.environment_keys.contains(key))
                    && !self.local_parameters.contains(name)
            })
            .cloned()
            .collect();
        let mut targets = std::collections::BTreeMap::new();
        let (value_parameters, collection_parameters, missing_parameters, input_parameters) =
            if let Some(scoped) = self.scoped.take() {
                let mut lists = vec![];
                for (name, slots) in scoped.targets {
                    if scoped.fixed.contains(&name) {
                        continue;
                    }
                    if slots.iter().all(|n| collections.contains(n)) {
                        lists.push(name.clone());
                    } else if slots
                        .iter()
                        .any(|n| collections.contains(n) || self.params[n].is_array())
                    {
                        continue;
                    }
                    targets.insert(name, slots);
                }
                (
                    targets.keys().cloned().collect(),
                    lists,
                    scoped.missing.into_iter().collect(),
                    std::mem::take(&mut self.input_parameters),
                )
            } else {
                let values = placeholders
                    .iter()
                    .filter(|name| {
                        collections.contains(*name) || !self.params[name.as_str()].is_array()
                    })
                    .cloned()
                    .collect();
                let missing = placeholders
                    .iter()
                    .filter(|name| !plan_params.contains(*name))
                    .cloned()
                    .collect();
                let inputs = placeholders
                    .iter()
                    .chain(&self.input_parameters)
                    .cloned()
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect();
                (values, collections.into_iter().collect(), missing, inputs)
            };
        self.adapt_lists(dialect);
        self.sql = match dialect {
            Dialect::Sqlite => sqlite_sql(&self.sql),
            Dialect::Postgres => postgres_sql(&self.sql),
            Dialect::DuckDb | Dialect::Mssql | Dialect::Mysql => self.sql,
        }
        .replace('\x01', ":");
        Ok(crate::CompiledQuery {
            dependencies: self.dependencies,
            warnings: self.warnings,
            for_update: self.for_update,
            lock_table: self.lock_table,
            lock_column: self.lock_column,
            evaluate_bag_columns: self.evaluate_bag_columns,
            live: environment
                .filter(|_| !self.environment_keys.is_empty())
                .map(|e| crate::environment::LiveBindings {
                    keys: self.environment_keys,
                    replay: None,
                    environment: e.clone(),
                }),
            sql: self.sql,
            params: self.params.into_iter().collect(),
            input_parameters,
            value_parameters,
            collection_parameters,
            parameter_targets: targets,
            expansion: template,
            missing_parameters,
        })
    }

    fn adapt_lists(&mut self, dialect: Dialect) {
        if dialect == Dialect::DuckDb {
            for (binding, _, _) in collection_matches(&self.sql, dialect).into_iter().rev() {
                let set = format!("(SELECT unnest({}))", &self.sql[binding.clone()]);
                self.sql.replace_range(binding, &set);
            }
            return;
        }
        if dialect == Dialect::Postgres {
            for (binding, operator, offset) in
                collection_matches(&self.sql, dialect).into_iter().rev()
            {
                if !operator.op.eq_ignore_ascii_case("IN") {
                    continue;
                }
                let comparison = if operator.negative { "<> ALL" } else { "= ANY" };
                let start = offset + operator.range.start;
                let placeholder = &self.sql[binding.clone()];
                let replacement = format!("{comparison}({placeholder})");
                self.sql.replace_range(start..binding.end, &replacement);
            }
            return;
        }
        let mut serial = 0;
        let mut replacements = std::collections::BTreeMap::new();
        let lists: Vec<_> = self
            .params
            .iter()
            .filter(|(_, v)| v.is_array())
            .map(|(k, _)| k.clone())
            .collect();
        for key in lists {
            let size = self.params[&key].as_array().unwrap().len();
            let names = loop {
                serial += 1;
                let names: Vec<_> = (0..size).map(|i| format!("__asq_l{serial}_{i}")).collect();
                if !names.iter().any(|name| self.params.contains_key(name)) {
                    break names;
                }
            };
            let serde_json::Value::Array(values) = self.params.shift_remove(&key).unwrap() else {
                unreachable!()
            };
            self.params.extend(names.iter().cloned().zip(values));
            let replacement = if names.is_empty() {
                "(SELECT NULL WHERE 1=0)".into()
            } else {
                format!("(:{})", names.join(",:"))
            };
            replacements.insert(key, replacement);
        }
        if !replacements.is_empty() {
            self.sql = substitute_parameters(
                &self.sql,
                |s| {
                    replacements
                        .get(&s[1..])
                        .cloned()
                        .unwrap_or_else(|| s.to_owned())
                },
                dialect,
            )
        }
    }
}

fn infix(prefix: &str) -> bool {
    let left = prefix.trim_end();
    !left.is_empty()
        && !left.ends_with(['.', ':', '$', '@', ',', '(', '='])
        && !matches!(
            left.rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str(),
            "SELECT"
                | "AS"
                | "FROM"
                | "WHERE"
                | "AND"
                | "OR"
                | "BY"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "JOIN"
                | "ON"
                | "DISTINCT"
        )
}

fn postgres_sql(sql: &str) -> String {
    static OP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bREGEXP\b").unwrap());
    if !OP.is_match(sql) {
        return sql.to_owned();
    }
    let mut out = String::new();
    let mut cursor = 0;
    for code in crate::asql_grammar::code_ranges(sql, false) {
        for m in OP.find_iter(&sql[code.clone()]) {
            let start = code.start + m.start();
            let end = code.start + m.end();
            if infix(&sql[..start]) && !sql[end..].starts_with('$') {
                out.push_str(&sql[cursor..start]);
                out.push_str("~*");
                cursor = end;
            }
        }
    }
    out.push_str(&sql[cursor..]);
    out
}

// Do not distribute IS TRUE over the last term of a larger SQL operand.
// SQLite evaluates those predicates directly with its native precedence.
fn standalone_operand(prefix: &str) -> bool {
    let left = prefix.trim_end();
    left.is_empty()
        || left.ends_with(['(', ','])
        || matches!(
            left.rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase()
                .as_str(),
            "SELECT"
                | "DISTINCT"
                | "WHERE"
                | "AND"
                | "OR"
                | "NOT"
                | "ON"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "HAVING"
                | "BY"
        )
}

fn sqlite_sql(sql: &str) -> String {
    // Match whole quoted references before inspecting their IS [NOT] TRUE
    // suffix. Never feed an already rewritten expression into a second pass.
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        let name = r#""(?:""|[^"])*"|\x60(?:\x60\x60|[^\x60])*\x60|\[[^\]]*\]|\w+"#;
        Regex::new(&format!(
            r#"(?is)'(?:''|[^'])*'|--[^\r\n]*|/\*.*?\*/|[:@$]\w+|(?P<expr>(?:{name})(?:\.(?:{name}))*) +IS +(?P<neg>NOT +)?(?P<bit>TRUE|FALSE)\b|(?P<op>\bILIKE\b|~\*)|{name}"#
        )).unwrap()
    });
    TOKEN
        .replace_all(sql, |c: &regex::Captures<'_>| {
            let m = c.get(0).unwrap();
            if let Some(expr) = c.name("expr") {
                let expr = expr.as_str();
                if !expr.eq_ignore_ascii_case("END") && standalone_operand(&sql[..m.start()]) {
                    let bit = i32::from(c["bit"].eq_ignore_ascii_case("TRUE"));
                    return if c.name("neg").is_some() {
                        format!("({expr} IS NULL OR {expr} !={bit})")
                    } else {
                        format!("({expr} IS NOT NULL AND {expr} ={bit})")
                    };
                }
            } else if c.name("op").is_some() && infix(&sql[..m.start()]) {
                return if m.as_str() == "~*" {
                    " REGEXP ".into()
                } else {
                    m.as_str()[1..].into()
                };
            }
            m.as_str().to_owned()
        })
        .into_owned()
}

// Python _sql_parameters: dialect-specific quoted identifiers and comments.
const COMMON: &str = r#"'(?:''|[^'])*(?:'|$)|"(?:""|[^"])*(?:"|$)|--[^\r\n]*|(?P<block>/\*)|\\:"#;
const PARAMETER: &str = r"|:(?P<parameter>\w+)";
pub(crate) use crate::sql_lexer::{dollar_end, escape_end, sql_tokens};
use crate::sql_lexer::{DOLLAR_TAG, ESCAPE_BODY};

static POSTGRES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?P<escape>{ESCAPE_BODY}(?:'|$))|(?P<dollar>{DOLLAR_TAG})|{COMMON}{PARAMETER}"#
    ))
    .unwrap()
});
static SQLITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"`(?:``|[^`])*(?:`|$)|\[[^\]]*(?:\]|$)|{COMMON}{PARAMETER}"
    ))
    .unwrap()
});
static MYSQL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"\x60(?:\x60\x60|[^\x60])*(?:\x60|$)|#[^\r\n]*|{COMMON}{PARAMETER}"
    ))
    .unwrap()
});
static MSSQL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"\[(?:\]\]|[^\]])*(?:\]|$)|{COMMON}{PARAMETER}")).unwrap()
});
static COMMENT_EDGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*|\*/").unwrap());

/// The expression grammar accepts a single block-comment token. Neutralize
/// only the inner delimiters of actual nested comments before clause splitting.
/// Keep byte offsets and line breaks intact for retained expressions.
pub(crate) fn flatten_comments(
    sql: &str,
    dialect: Dialect,
) -> Result<std::borrow::Cow<'_, str>, crate::Error> {
    let mut result = std::borrow::Cow::Borrowed(sql);
    if matches!(dialect, Dialect::Sqlite | Dialect::Mysql)
        || sql.match_indices("/*").nth(1).is_none()
    {
        return Ok(result);
    }
    let mut inner = NestedComments::default();
    parameter_regions(sql, dialect, None, false, Some(&mut inner)).for_each(drop);
    if inner.unclosed {
        return Err(crate::Error::Expression("unterminated SQL comment".into()));
    }
    for edge in inner.edges {
        result.to_mut().replace_range(edge, "  ");
    }
    Ok(result)
}

#[derive(Default)]
struct NestedComments {
    edges: Vec<Range<usize>>,
    unclosed: bool,
}

/// Python parameter_matches: yield only real `:name` matches, preserving
/// offsets in the original SQL. Each item is the span of `:name`.
pub(crate) fn parameter_matches<'s>(
    sql: &'s str,
    dialect: Dialect,
    comments: Option<&'s RefCell<Vec<(usize, usize)>>>,
) -> impl Iterator<Item = Range<usize>> + 's {
    parameter_regions(sql, dialect, comments, false, None)
}

/// Model-aware WHERE substitution also visits legacy string templates.
/// Retain the lexer boundaries so casts, identifiers, comments, escapes
/// and PostgreSQL dollar-quoted literals stay opaque.
pub(crate) fn field_parameter_regions(
    sql: &str,
    dialect: Dialect,
) -> impl Iterator<Item = Range<usize>> + '_ {
    parameter_regions(sql, dialect, None, true, None)
}

fn parameter_regions<'s>(
    sql: &'s str,
    dialect: Dialect,
    comments: Option<&'s RefCell<Vec<(usize, usize)>>>,
    include_strings: bool,
    mut inner: Option<&'s mut NestedComments>,
) -> impl Iterator<Item = Range<usize>> + 's {
    // Comment collection still needs the lexer even on parameter-free text.
    let skip = inner.is_none() && comments.is_none() && !sql.contains(':');
    let pattern = match dialect {
        Dialect::Sqlite => &*SQLITE,
        Dialect::Postgres | Dialect::DuckDb => &*POSTGRES,
        Dialect::Mysql => &*MYSQL,
        Dialect::Mssql => &*MSSQL,
    };
    let nested = !matches!(dialect, Dialect::Sqlite | Dialect::Mysql);
    let mut position = 0;
    std::iter::from_fn(move || loop {
        if skip {
            return None;
        }
        let captures = pattern.captures_at(sql, position)?;
        let m = captures.get(0).unwrap();
        position = m.end();
        if captures.name("parameter").is_some() {
            // The (?<!:) lookbehind of _PARAMETER.
            if !sql[..m.start()].ends_with(':') {
                return Some(m.range());
            }
            continue;
        }
        if captures.name("dollar").is_some() || captures.name("escape").is_some() {
            // The (?<![\w$]) lookbehind of _POSTGRES: no match starts here.
            if sql[..m.start()].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$')) {
                position = m.start() + sql[m.start()..].chars().next().map_or(1, char::len_utf8);
                continue;
            }
        }
        if include_strings && (m.as_str().starts_with('\'') || captures.name("escape").is_some()) {
            return Some(m.range());
        }
        if captures.name("dollar").is_some() {
            position = sql[position..]
                .find(m.as_str())
                .map_or(sql.len(), |end| position + end + m.len());
        } else if captures.name("block").is_some() {
            // PostgreSQL nests block comments; SQLite closes at the first */.
            let mut depth = 1;
            while depth > 0 {
                let Some(edge) = COMMENT_EDGE.find_at(sql, position) else {
                    if let Some(inner) = inner.as_deref_mut() {
                        inner.unclosed = true;
                    }
                    position = sql.len();
                    break;
                };
                position = edge.end();
                if edge.as_str() == "*/" {
                    depth -= 1;
                } else if nested {
                    depth += 1;
                }
                if depth > 0 {
                    if let Some(inner) = inner.as_deref_mut() {
                        inner.edges.push(edge.range());
                    }
                }
            }
        }
        if let Some(comments) = comments {
            if captures.name("block").is_some() || m.as_str().starts_with("--") {
                comments.borrow_mut().push((m.start(), position));
            }
        }
    })
}

/// Python substitute_parameters: replace real bindings with a callback and
/// leave all other text untouched. The callback receives the `:name` text.
pub(crate) fn substitute_parameters(
    sql: &str,
    mut replace: impl FnMut(&str) -> String,
    dialect: Dialect,
) -> String {
    let mut parts = String::new();
    let mut position = 0;
    for m in parameter_matches(sql, dialect, None) {
        parts.push_str(&sql[position..m.start]);
        parts.push_str(&replace(&sql[m.clone()]));
        position = m.end;
    }
    parts.push_str(&sql[position..]);
    parts
}

/// Python substitute_parameters_and_text: as substitute_parameters, also
/// passing every non-binding span through replace_text.
#[allow(
    dead_code,
    reason = "used by the translation of adapters.base.prepare_sql"
)]
pub(crate) fn substitute_parameters_and_text(
    sql: &str,
    mut replace: impl FnMut(&str) -> String,
    mut replace_text: impl FnMut(&str) -> String,
    dialect: Dialect,
) -> String {
    let mut parts = String::new();
    let mut position = 0;
    for m in parameter_matches(sql, dialect, None) {
        parts.push_str(&replace_text(&sql[position..m.start]));
        parts.push_str(&replace(&sql[m.clone()]));
        position = m.end;
    }
    parts.push_str(&replace_text(&sql[position..]));
    parts
}

#[allow(
    dead_code,
    reason = "used by the translation of adapters.base.prepare_sql"
)]
static COLLECTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:(?P<negative>NOT)\s+)?(?P<op>IN|(?:ANY|ALL)\s*\()\s*\z").unwrap()
});

/// The `_COLLECTION` match before a binding, with offsets in the span.
#[allow(
    dead_code,
    reason = "used by the translation of adapters.base.prepare_sql"
)]
pub(crate) struct CollectionOperator {
    pub negative: bool,
    pub op: String,
    pub range: Range<usize>,
}

/// Python collection_matches: match operators immediately before real
/// bindings, treating comments as whitespace. Yields the binding span, the
/// operator and the offset of the span start.
#[allow(
    dead_code,
    reason = "used by the translation of adapters.base.prepare_sql"
)]
pub(crate) fn collection_matches(
    sql: &str,
    dialect: Dialect,
) -> Vec<(Range<usize>, CollectionOperator, usize)> {
    let comments = RefCell::new(Vec::new());
    let mut result = Vec::new();
    let mut previous = 0;
    for binding in parameter_matches(sql, dialect, Some(&comments)) {
        let mut span = sql[previous..binding.start].to_owned();
        let mut edges = comments.borrow_mut();
        if !edges.is_empty() {
            for &(start, end) in edges.iter() {
                span.replace_range(start - previous..end - previous, &" ".repeat(end - start));
            }
            edges.clear();
        }
        drop(edges);
        if let Some(operator) = collection_operator(&span) {
            if operator.op.eq_ignore_ascii_case("IN") || dialect == Dialect::Postgres {
                result.push((binding.clone(), operator, previous));
            }
        }
        previous = binding.end;
    }
    result
}

// The (?<![\w$]) lookbehind of _COLLECTION: retry after a failed start.
#[allow(
    dead_code,
    reason = "used by the translation of adapters.base.prepare_sql"
)]
fn collection_operator(span: &str) -> Option<CollectionOperator> {
    let mut position = 0;
    while let Some(c) = COLLECTION.captures_at(span, position) {
        let m = c.get(0).unwrap();
        if !span[..m.start()].ends_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
        {
            return Some(CollectionOperator {
                negative: c.name("negative").is_some(),
                op: c["op"].to_owned(),
                range: m.range(),
            });
        }
        position = m.start() + span[m.start()..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

impl crate::CompiledQuery {
    /// Override public parameters for one execution. No query tree is rebuilt.
    /// The original statement and all per-branch defaults remain unchanged.
    pub fn rebind(
        &self,
        values: &std::collections::BTreeMap<String, serde_json::Value>,
    ) -> Result<Self, crate::Error> {
        self.require_parameters(&values.keys().map(String::as_str).collect::<Vec<_>>())?;
        let mut updates = std::collections::BTreeMap::new();
        let mut resize = false;
        for (name, value) in values {
            if !self.value_parameters.contains(name) {
                return Err(crate::Error::Query(format!(
                    "Not a rebindable scalar parameter: {name}"
                )));
            }
            if self.collection_parameters.contains(name) != value.is_array() {
                return Err(crate::Error::Query(format!(
                    "Expected {} parameter: {name}",
                    if value.is_array() {
                        "scalar"
                    } else {
                        "collection"
                    }
                )));
            }
            resize |= value.is_array();
            for key in self
                .parameter_targets
                .get(name)
                .map_or(std::slice::from_ref(name), Vec::as_slice)
            {
                updates.insert(key.clone(), value.clone());
            }
        }
        let mut bound =
            if let Some((dialect, template)) = self.expansion.as_ref().filter(|_| resize) {
                let mut plan = (**template).clone();
                plan.params.extend(updates);
                if let Some(scoped) = plan.scoped.as_mut() {
                    scoped.missing.clear();
                }
                let mut result = plan.prepare_arguments(*dialect, None)?;
                result.live = self.live.clone();
                result
            } else {
                let mut result = self.clone();
                if let Some((_, template)) = result.expansion.as_mut() {
                    std::sync::Arc::make_mut(template)
                        .params
                        .extend(updates.clone());
                }
                result.params.extend(updates);
                result
            };
        if let Some(replay) = bound.live.as_mut().and_then(|live| live.replay.as_mut()) {
            replay.overrides.extend(values.clone());
        }
        bound.missing_parameters.clear();
        Ok(bound)
    }
}
