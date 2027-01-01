//! Python _legacy_sql: SQL text algorithms ported from GenroPy.
use super::projection_names::{compact_names, MeasureName};
use crate::casefold::casefold;
use crate::Error;
use indexmap::IndexMap;
use regex::Regex;
use std::{collections::BTreeSet, sync::LazyLock};

pub(super) static COLFINDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\W|^)\$(\w+)").unwrap());
static SIMPLE_ALIAS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z_0-9]*$").unwrap());
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\$(\w+)$").unwrap());

pub(super) static RELFINDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([^A-Za-z0-9_]|^)(@[\p{L}\p{N}_][\p{L}\p{N}_.@:]+)").unwrap());
static CONDITIONAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\$\{([^}]*)\}").unwrap());
static CONDITIONAL_SYMBOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$([_a-zA-Z@][_a-zA-Z0-9.@]*)").unwrap());
// string.Template: $$, $name, ${name}, or an invalid $.
static TEMPLATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$(?:\$|([A-Za-z_][A-Za-z_0-9]*)|\{([A-Za-z_][A-Za-z_0-9]*)\}|())").unwrap()
});

/// One SELECT's relationDict and colPars, never stored on the model.
#[derive(Default)]
pub(super) struct FieldReferences {
    pub(super) paths: IndexMap<String, String>,
    pub(super) resolved: IndexMap<String, String>,
    reserved: Vec<BTreeSet<String>>,
    raw: bool,
}

impl FieldReferences {
    pub(super) fn new(reserved: Vec<BTreeSet<String>>) -> Self {
        Self {
            reserved,
            ..Self::default()
        }
    }

    pub(super) fn raw(mut self, raw: bool) -> Self {
        self.raw = raw;
        self
    }

    /// Keep template syntax in single-quoted strings. Skip identifiers and
    /// comments in both passes so a result name cannot create references.
    pub(super) fn discover(&mut self, sql: &str) -> String {
        if sql.contains('"') || (self.raw && has_opaque_sql(sql)) {
            return map_code(sql, |code| Ok(self.discover_code(code)))
                .expect("infallible discovery");
        }
        self.discover_code(sql)
    }
    fn discover_code(&mut self, sql: &str) -> String {
        for m in COLFINDER.captures_iter(sql) {
            let name = &m[2];
            if !self.paths.contains_key(name) {
                self.paths.insert(name.to_owned(), name.to_owned());
            }
        }
        let mut sql = sql.to_owned();
        let names: Vec<String> = RELFINDER
            .captures_iter(&sql)
            .map(|m| m[2].to_owned())
            .collect();
        for name in names {
            let mut alias = col_to_as(&name);
            // Flattening can produce the same internal token for a physical
            // field and a path, or for two paths with different segment breaks.
            while self.paths.get(&alias).is_some_and(|path| *path != name)
                || self.reserved.iter().any(|group| group.contains(&alias))
            {
                alias.insert(0, '_');
            }
            self.paths.insert(alias.clone(), name.clone());
            sql = sql.replacen(&name, &format!("${alias}"), 1);
        }
        sql
    }

    /// Legacy colPars loop, including references added during resolution.
    pub(super) fn resolve(
        &mut self,
        mut get_field_alias: impl FnMut(&str) -> Result<String, Error>,
    ) -> Result<(), Error> {
        let keys: Vec<(String, String)> = self
            .paths
            .iter()
            .map(|(key, path)| (key.clone(), path.clone()))
            .collect();
        for (key, path) in keys {
            if !self.resolved.contains_key(&key) {
                let value = get_field_alias(&path)?;
                self.resolved.insert(key, value);
            }
        }
        // Python repeats the loop for paths that get_field_alias adds. The
        // borrow of self.paths keeps the resolver from adding any here.
        Ok(())
    }

    pub(super) fn substitute(&self, sql: &str, safe: bool) -> Result<String, Error> {
        if sql.contains('"') || (self.raw && has_opaque_sql(sql)) {
            return map_code(sql, |code| template_replace(code, &self.resolved, safe));
        }
        template_replace(sql, &self.resolved, safe)
    }
}

fn has_opaque_sql(sql: &str) -> bool {
    sql.contains(['"', '`'])
        || sql.contains("--")
        || sql.contains("/*")
        || sql.matches('$').nth(1).is_some()
}

fn map_code(
    sql: &str,
    mut transform: impl FnMut(&str) -> Result<String, Error>,
) -> Result<String, Error> {
    let mut out = String::with_capacity(sql.len());
    let mut end = 0;
    for range in crate::asql_grammar::code_ranges(sql, true) {
        out.push_str(&sql[end..range.start]);
        end = range.end;
        out.push_str(&transform(&sql[range])?);
    }
    Ok(out)
}

/// Legacy templateReplace for its plain dict of resolved SQL strings.
///
/// Retain its empty-map shortcut, conditional ${...} blocks, $$ convention
/// and safe-substitution for columns versus strict substitution for clauses.
pub(super) fn template_replace(
    sql: &str,
    symbols: &IndexMap<String, String>,
    safe: bool,
) -> Result<String, Error> {
    if !sql.contains('$') || symbols.is_empty() {
        return Ok(sql.into());
    }
    let text = if sql.contains("${") {
        CONDITIONAL.replace_all(sql, |m: &regex::Captures<'_>| {
            let content = &m[1];
            if CONDITIONAL_SYMBOL
                .captures(content)
                .and_then(|symbol| symbols.get(&symbol[1]))
                .is_some_and(|value| !value.is_empty())
            {
                content.to_owned()
            } else {
                String::new()
            }
        })
    } else {
        std::borrow::Cow::Borrowed(sql)
    };
    let mut output = String::new();
    let mut pos = 0;
    for m in TEMPLATE.captures_iter(&text) {
        let whole = m.get(0).unwrap();
        output.push_str(&text[pos..whole.start()]);
        if let Some(name) = m.get(1).or_else(|| m.get(2)) {
            if let Some(value) = symbols.get(name.as_str()) {
                output.push_str(value);
            } else if safe {
                output.push_str(whole.as_str());
            } else {
                return Err(Error::Query(format!("'{}'", name.as_str())));
            }
        } else if m.get(3).is_some() && !safe {
            let prefix = &text[..whole.start()];
            // string.Template._invalid counts Unicode characters and splitlines boundaries.
            static BREAK: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"\r\n|[\n\r\x0b\x0c\x1c-\x1e\x{85}\x{2028}\x{2029}]").unwrap()
            });
            let (line, start) = BREAK
                .find_iter(prefix)
                .fold((1, 0), |(n, _), m| (n + 1, m.end()));
            let col = prefix[start..].chars().count() + 1;
            return Err(Error::Query(format!(
                "Invalid placeholder in string: line {line}, col {col}"
            )));
        } else {
            // $$ is an escaped dollar sign; safe mode keeps an invalid $.
            output.push('$');
        }
        pos = whole.end();
    }
    output.push_str(&text[pos..]);
    Ok(output)
}

/// GenroPy colToAs: the same spelling for a flattened reference/alias.
pub(super) fn col_to_as(column: &str) -> String {
    let name = column.replace(|c: char| !c.is_alphanumeric() && c != '_', "_");
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{name}")
    } else {
        name
    }
}

/// Assign public names after discovery, before expanding any SQL tokens.
pub(super) fn projection_columns(
    columns: &str,
    quote_alias: impl Fn(&str) -> Result<String, Error>,
    names: &IndexMap<String, MeasureName>,
    raw_sql: bool,
) -> Result<Vec<String>, Error> {
    let public_name = |key: &str| -> Result<Option<String>, Error> {
        match names.get(key) {
            Some(MeasureName::RequiresAlias) => Err(Error::Query(
                "A relation aggregate with a computed argument requires an explicit AS alias"
                    .into(),
            )),
            Some(MeasureName::Name(name)) => Ok(Some(name.clone())),
            None => Ok(None),
        }
    };
    let mut entries: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let mut reserved = BTreeSet::new();
    let mut generated = BTreeSet::new();
    let mut long_names = BTreeSet::new();
    let mut unique: IndexMap<&str, ()> = IndexMap::new();
    for column in split_sql(columns, ",")? {
        let column = column.trim();
        if !column.is_empty() {
            unique.insert(column, ());
        }
    }
    for column in unique.into_keys() {
        let parts = split_sql(column, " AS ")?;
        if parts.len() > 1 {
            let written = parts[1..].join(" AS ").trim().to_owned();
            let alias = quote_alias(&written)?;
            let name = match written.strip_prefix('"') {
                Some(_) => written[1..written.len() - 1].replace("\"\"", "\""),
                None => written.clone(),
            };
            reserved.insert(casefold(&name));
            // WORD includes digit-leading and Unicode names. Quote them
            // before result metadata and Bag conversions read the alias.
            let simple = SIMPLE_ALIAS.is_match(&written);
            let column = if (simple && written != written.to_lowercase())
                || (raw_sql && !simple && crate::word(&written))
            {
                format!("{} AS {alias}", parts[0].trim())
            } else {
                column.to_owned()
            };
            entries.push((column, Some(alias), None));
            continue;
        }
        let field = FIELD.captures(column).map(|m| m[1].to_owned());
        let mut public = match &field {
            Some(field) => public_name(field)?,
            None => None,
        };
        let name;
        let mut generated_name = public.is_some();
        if let Some(value) = public.take() {
            name = value;
        } else if let Some(field) = &field {
            name = field.clone();
        } else {
            let text = if names.is_empty() {
                column.to_owned()
            } else {
                let mut failure = None;
                let text = COLFINDER
                    .replace_all(column, |m: &regex::Captures<'_>| match public_name(&m[2]) {
                        Ok(Some(public)) => format!("{}{public}", &m[1]),
                        Ok(None) => format!("{}${}", &m[1], &m[2]),
                        Err(error) => {
                            failure = Some(error);
                            String::new()
                        }
                    })
                    .into_owned();
                if let Some(error) = failure {
                    return Err(error);
                }
                text
            };
            name = col_to_as(&super::regexp::restore(&text));
            generated_name = text != column;
        }
        if generated_name || name.len() > 63 {
            if !generated.insert(casefold(&name)) {
                return Err(Error::Query(format!(
                    "Duplicate generated column '{name}'. Use an explicit AS alias"
                )));
            }
            if name.len() > 63 {
                long_names.insert(name.clone());
            }
        } else {
            reserved.insert(casefold(&name));
        }
        entries.push((column.to_owned(), None, Some(name)));
    }
    if let Some(conflict) = generated.intersection(&reserved).min() {
        return Err(Error::Query(format!(
            "Duplicate generated column '{conflict}'. Use an explicit AS alias"
        )));
    }
    let shortened = if long_names.is_empty() {
        Default::default()
    } else {
        compact_names(&long_names, &reserved.union(&generated).cloned().collect())?
    };
    let mut result: IndexMap<String, String> = IndexMap::new();
    for (column, alias, name) in entries {
        let (column, alias) = match (alias, name) {
            (Some(alias), _) => (column, alias),
            (None, Some(name)) => {
                let alias = quote_alias(shortened.get(&name).unwrap_or(&name))?;
                (format!("{column} AS {alias}"), alias)
            }
            (None, None) => unreachable!("every entry has a written alias or a name"),
        };
        result.insert(alias, column);
    }
    Ok(result.into_values().collect())
}

pub(super) fn split_sql<'a>(sql: &'a str, separator: &str) -> Result<Vec<&'a str>, Error> {
    if sql.is_empty() {
        return Ok(vec![""]);
    }
    let mut result = Vec::new();
    let mut closing = Vec::new();
    let mut start = 0;
    let mut pos = 0;
    while pos < sql.len() {
        let rest = &sql[pos..];
        if let Some(end) = crate::sql_parameters::dollar_end(sql, pos)
            .or_else(|| crate::sql_parameters::escape_end(sql, pos))
        {
            pos = end;
            continue;
        }
        // Commas, delimiters and AS in SQL comments belong to the comment.
        if rest.starts_with("--") {
            pos += rest.find(['\n', '\r']).unwrap_or(rest.len());
            continue;
        }
        if let Some(comment) = rest.strip_prefix("/*") {
            pos += comment
                .find("*/")
                .ok_or_else(|| Error::Expression("unterminated SQL comment".into()))?
                + 4;
            continue;
        }
        if closing.is_empty() && rest.starts_with(separator) {
            result.push(&sql[start..pos]);
            pos += separator.len();
            start = pos;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        pos += ch.len_utf8();
        match ch {
            '"' | '\'' | '`' => {
                pos += sql[pos..]
                    .find(ch)
                    .ok_or_else(|| Error::Query("substring not found".into()))?
                    + 1
            }
            '(' => closing.push(')'),
            '[' => closing.push(']'),
            ')' | ']' => match closing.pop() {
                Some(c) if c == ch => (),
                Some(c) => return Err(Error::Query(format!("wrong level: missing :{c}"))),
                None => return Err(Error::Query("list index out of range".into())),
            },
            _ => (),
        }
    }
    if let Some(c) = closing.pop() {
        return Err(Error::Query(format!("wrong level: missing :{c}")));
    }
    if start < sql.len() {
        result.push(&sql[start..]);
    }
    Ok(result)
}

pub(super) fn terms(sql: &str) -> Result<Vec<&str>, Error> {
    Ok(split_sql(sql, ",")?.into_iter().map(str::trim).collect())
}

pub(super) fn split_alias(term: &str) -> Result<(&str, Option<&str>), Error> {
    let parts = split_sql(term, " AS ")?;
    let first = parts.first().copied().unwrap_or("");
    Ok((
        first.trim(),
        (parts.len() > 1).then(|| term[first.len() + 4..].trim()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_templates_distinguish_strings_and_quoted_identifiers() {
        let mut refs = FieldReferences::default().raw(true);
        let sql = r#"'$id' AS "a ""$id"" @other.name", `$unknown`, /* $other */ $id"#;
        assert_eq!(refs.discover(sql), sql);
        assert_eq!(refs.paths.keys().collect::<Vec<_>>(), ["id"]);
        refs.resolved.insert("id".into(), "42".into());
        assert_eq!(
            refs.substitute(sql, false).unwrap(),
            r#"'42' AS "a ""$id"" @other.name", `$unknown`, /* $other */ 42"#
        );
    }
}
