//! Asqueel Python _sql_parameters.parameter_matches, for the two native adapters.
use crate::Dialect;
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

impl crate::SelectPlan {
    // adapters.base.prepare_arguments removes one marker after model-aware compilation.
    pub(crate) fn prepare_arguments(
        mut self,
        dialect: Dialect,
        environment: Option<&crate::QueryEnvironment>,
    ) -> crate::CompiledQuery {
        if let Some(env) = environment {
            let env = env.snapshot();
            if let Some(store) = env.get("storename").filter(|v| crate::policies::truthy(v)) {
                self.params
                    .entry("env_storename".into())
                    .or_insert_with(|| store.clone());
            }
        }
        for value in self.params.values_mut() {
            if let Some(text) = value.as_str() {
                if text.starts_with(r"\$") || text.starts_with(r"\@") {
                    *value = text[1..].into();
                }
            }
        }
        self.sql = self.sql.replace(r"\:", "\x01");
        for m in parameter_matches(&self.sql, dialect) {
            self.params
                .entry(self.sql[m.start + 1..m.end].to_owned())
                .or_default();
        }
        self.adapt_lists(dialect);
        self.sql = match dialect {
            Dialect::Sqlite => sqlite_sql(&self.sql),
            Dialect::Postgres => self.sql.replace("REGEXP", "~*"),
        }
        .replace('\x01', ":");
        crate::CompiledQuery {
            live: environment
                .filter(|_| !self.environment_keys.is_empty())
                .map(|e| crate::environment::LiveBindings {
                    keys: self.environment_keys,
                    environment: e.clone(),
                }),
            sql: self.sql,
            params: self.params.into_iter().collect(),
        }
    }

    fn adapt_lists(&mut self, dialect: Dialect) {
        // Work on a snapshot, since generated names are added to the same argument map.
        let lists: Vec<_> = self
            .params
            .iter()
            .filter_map(|(k, v)| v.as_array().map(|a| (k.to_owned(), a.clone())))
            .collect();
        for (key, values) in lists {
            let matches: Vec<_> = parameter_matches(&self.sql, dialect).collect();
            match dialect {
                Dialect::Sqlite => {
                    self.params.shift_remove(&key);
                    let mut names = Vec::new();
                    for (i, v) in values.into_iter().enumerate() {
                        let name = format!("{key}{i}");
                        names.push(format!(":{name}"));
                        self.params.insert(name, v);
                    }
                    let replacement = format!("({}) ", names.join(","));
                    for m in matches.into_iter().rev() {
                        if self.sql[m.start + 1..m.end] == key {
                            self.sql.replace_range(m, &replacement);
                        }
                    }
                }
                Dialect::Postgres => {
                    let pattern = if values.is_empty() {
                        format!(
                            r#"(?i)(("?t\d+)(_t\d+)*"?."?\w+"?" +)(NOT +)*(IN) *:{}"#,
                            regex::escape(&key)
                        )
                    } else {
                        format!(r"(?i)( *IN) *:({})\b", regex::escape(&key))
                    };
                    let pattern = Regex::new(&pattern).expect("escaped binding name");
                    self.sql = pattern
                        .replace_all(&self.sql, |c: &regex::Captures<'_>| {
                            let token = c.get(0).unwrap();
                            let pos = token.end() - key.len() - 1;
                            if !matches.iter().any(|m| m.start == pos) {
                                return token.as_str().to_owned();
                            }
                            if values.is_empty() {
                                return if c.get(4).is_some() { "TRUE" } else { "FALSE" }.into();
                            }
                            self.params.shift_remove(&key);
                            let mut names = Vec::new();
                            for (i, v) in values.iter().enumerate() {
                                let name = format!("{}_{i}", &c[2]);
                                names.push(format!(":{name}"));
                                self.params.insert(name, v.clone());
                            }
                            format!("{}({})", &c[1], names.join(","))
                        })
                        .into_owned();
                }
            }
        }
    }
}

fn sqlite_sql(sql: &str) -> String {
    static ILIKE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r#"(?i)'(?:''|[^'])*'|"(?:""|[^"])*"|`(?:``|[^`])*`|\[[^\]]*\]|--[^\r\n]*|/\*[\s\S]*?\*/|(?P<operator>ILIKE)"#).unwrap()
    });
    static BOOLEAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(\(*)(["\w]["\w.]*) +IS +(NOT +)?(TRUE|FALSE)"#).unwrap()
    });
    let text = ILIKE
        .replace_all(sql, |c: &regex::Captures<'_>| {
            let m = c.get(0).unwrap();
            if c.name("operator").is_some()
                && !sql[..m.start()]
                    .ends_with(|ch: char| ch.is_alphanumeric() || "_:$@".contains(ch))
                && !sql[m.end()..].starts_with(|ch: char| ch.is_alphanumeric() || "_$".contains(ch))
            {
                &m.as_str()[1..]
            } else {
                m.as_str()
            }
            .to_owned()
        })
        .replace("~*", " REGEXP ");
    BOOLEAN
        .replace_all(&text, |c: &regex::Captures<'_>| {
            let (prefix, expr) = (&c[1], &c[2]);
            let bit = i32::from(c[4].eq_ignore_ascii_case("TRUE"));
            if c.get(3).is_some() {
                format!("{prefix}({expr} IS NULL OR {expr} !={bit})")
            } else {
                format!("{prefix}({expr} IS NOT NULL AND {expr} ={bit})")
            }
        })
        .into_owned()
}

const COMMON: &str = r#"'(?:''|[^'])*(?:'|$)|"(?:""|[^"])*(?:"|$)|--[^\r\n]*|(?P<block>/\*)|\\:"#;
const PARAMETER: &str = r"|:(?P<parameter>[\p{L}\p{N}_]+)";
static PG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
    r#"(?P<escape>[eE]'(?:\\[\s\S]|''|[^'\\])*(?:'|$))|(?P<dollar>\$(?:[\p{{L}}_][\p{{L}}\p{{N}}_]*)?\$)|{COMMON}{PARAMETER}"#
)).unwrap()
});
static SQLITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"`(?:``|[^`])*(?:`|$)|\[[^\]]*(?:\]|$)|{COMMON}{PARAMETER}"
    ))
    .unwrap()
});
static COMMENT_EDGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*|\*/").unwrap());

pub(crate) fn parameter_matches(
    sql: &str,
    dialect: Dialect,
) -> impl Iterator<Item = Range<usize>> + '_ {
    let pg = matches!(dialect, Dialect::Postgres);
    let pattern = if pg { &*PG } else { &*SQLITE };
    let mut pos = 0;
    std::iter::from_fn(move || loop {
        let captures = pattern.captures_at(sql, pos)?;
        let m = captures.get(0).unwrap();
        pos = m.end();
        if captures.name("parameter").is_some() {
            if !sql[..m.start()].ends_with(':') {
                return Some(m.range());
            }
        } else if captures.name("dollar").is_some() || captures.name("escape").is_some() {
            // Equivalent to the Python pattern's (?<![\w$]) lookbehind.
            if sql[..m.start()].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$')) {
                pos = m.start() + 1;
            } else if captures.name("dollar").is_some() {
                pos = sql[pos..]
                    .find(m.as_str())
                    .map_or(sql.len(), |n| pos + n + m.len());
            }
        } else if captures.name("block").is_some() {
            let mut depth = 1;
            while depth > 0 {
                let Some(edge) = COMMENT_EDGE.find_at(sql, pos) else {
                    pos = sql.len();
                    break;
                };
                pos = edge.end();
                if edge.as_str() == "*/" {
                    depth -= 1;
                } else if pg {
                    depth += 1;
                }
            }
        }
    })
}
