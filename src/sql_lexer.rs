//! SQL token boundaries shared by the compiler and the standalone inspector.
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

pub(crate) fn word(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c == '_' || c.is_alphanumeric())
}

pub(crate) const ESCAPE_BODY: &str = r"[eE]'(?:\\[\s\S]|''|[^'\\])*";
static ESCAPE_LITERAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^{ESCAPE_BODY}'")).unwrap());

/// E-prefixed SQL text has backslash escapes as well as doubled quotes.
/// A terminal e in a longer identifier is not a string prefix.
pub(crate) fn escape_end(sql: &str, start: usize) -> Option<usize> {
    let tail = &sql[start..];
    if !(tail.starts_with("E'") || tail.starts_with("e'"))
        || sql[..start].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'))
    {
        return None;
    }
    ESCAPE_LITERAL
        .find(tail)
        .map(|literal| start + literal.end())
}

pub(crate) const DOLLAR_TAG: &str = r"\$(?:[\w&&\D]\w*)?\$";
static OPEN_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("^{DOLLAR_TAG}")).unwrap());

/// A closed dollar-quoted SQL literal is opaque, including commas, quotes
/// and Asqueel punctuation. A field marker alone never starts a literal.
pub(crate) fn dollar_end(sql: &str, start: usize) -> Option<usize> {
    let tail = &sql[start..];
    if !tail.starts_with('$')
        || sql[..start].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'))
    {
        return None;
    }
    let tag = OPEN_TAG.find(tail)?.as_str();
    let end = tail[tag.len()..].find(tag)?;
    Some(start + 2 * tag.len() + end)
}

/// Keep offsets into the original UTF-8 input. Restart the lexical scan
/// after the closing tag so unmatched quotes in the body cannot consume
/// the next expression.
#[derive(Clone, Copy)]
pub(crate) struct SqlToken<'a> {
    start: usize,
    text: &'a str,
}
impl<'a> SqlToken<'a> {
    pub(crate) fn start(self) -> usize {
        self.start
    }
    pub(crate) fn end(self) -> usize {
        self.start + self.text.len()
    }
    pub(crate) fn range(self) -> Range<usize> {
        self.start()..self.end()
    }
    pub(crate) fn as_str(self) -> &'a str {
        self.text
    }
}

pub(crate) fn sql_tokens<'a>(
    pattern: &'static Regex,
    sql: &'a str,
) -> impl Iterator<Item = SqlToken<'a>> + 'a {
    let mut pos = 0;
    std::iter::from_fn(move || {
        let m = pattern.find_at(sql, pos)?;
        let start = m.start();
        pos = if m.as_str() == "$" {
            dollar_end(sql, start).unwrap_or(m.end())
        } else if matches!(m.as_str(), "E" | "e") {
            escape_end(sql, start).unwrap_or(m.end())
        } else {
            m.end()
        };
        Some(SqlToken {
            start,
            text: &sql[start..pos],
        })
    })
}
