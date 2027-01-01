//! `#REGEXP_MATCH`, `#REGEXP_REPLACE` and `#REGEXP_EXTRACT`.
//!
//! The parser supplies the argument nodes. This module validates them and
//! renders one native expression for each dialect.
use crate::{
    asql_grammar::{fragment, parts, Kind, Node},
    Dialect, Error,
};
use regex::Regex;
use std::{borrow::Cow, fmt::Write, ops::Range, sync::LazyLock};

type Edit = (Range<usize>, String);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Function {
    Match,
    Replace,
    Extract,
}

/// One lowered argument. `literal` is the text of a plain string literal.
pub(super) struct Operand {
    pub sql: String,
    pub literal: Option<String>,
}

impl Function {
    pub(super) fn named(name: &str) -> Option<Self> {
        match name {
            "#REGEXP_MATCH" => Some(Self::Match),
            "#REGEXP_REPLACE" => Some(Self::Replace),
            "#REGEXP_EXTRACT" => Some(Self::Extract),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Match => "#REGEXP_MATCH",
            Self::Replace => "#REGEXP_REPLACE",
            Self::Extract => "#REGEXP_EXTRACT",
        }
    }

    /// Split the call into its operands and the case-insensitive flag.
    pub(super) fn operands<'n>(
        self,
        s: &str,
        group: &'n Node,
    ) -> Result<(Vec<&'n [Node]>, bool), Error> {
        let mut operands: Vec<_> = parts(&group.children)
            .map(|nodes| without_comments(s, nodes))
            .collect();
        let (required, signature) = match self {
            Self::Replace => (3, "a text, a pattern, a replacement"),
            Self::Match | Self::Extract => (2, "a text, a pattern"),
        };
        if !(required..=required + 1).contains(&operands.len())
            || operands.iter().any(|nodes| nodes.is_empty())
        {
            return Err(Error::Query(format!(
                "{} requires {signature} and an optional 'i' flag",
                self.name()
            )));
        }
        let flag = operands.drain(required..).next();
        if let Some(flag) = flag {
            let text = fragment(s, flag);
            if text != "'i'" {
                return Err(Error::UnsupportedFeature(format!(
                    "{}: unsupported flag {text}. Use the literal 'i' or omit the flag",
                    self.name()
                )));
            }
        }
        Ok((operands, flag.is_some()))
    }

    pub(super) fn render(
        self,
        values: &[Operand],
        insensitive: bool,
        dialect: Dialect,
    ) -> Result<String, Error> {
        let [subject, pattern, rest @ ..] = values else {
            unreachable!("operands() validates the argument count");
        };
        let (x, p) = (&subject.sql, &pattern.sql);
        let replacement = rest.first();
        let flag = if insensitive { "i" } else { "c" };
        let global = if insensitive { "gi" } else { "g" };
        Ok(match dialect {
            Dialect::Postgres => {
                let x = format!("CAST({x} AS text)");
                let p = format!("CAST({p} AS text)");
                let operator = if insensitive { "~*" } else { "~" };
                let found = format!("({x} {operator} {p})");
                match self {
                    Self::Match => format!("({found} = TRUE)"),
                    // The outer group makes element 1 the whole match, also
                    // when the pattern has its own groups. The first test
                    // validates the pattern without that group.
                    Self::Extract => format!(
                        "CASE WHEN {found} THEN (regexp_match({x}, '(' || {p} || ')', '{flag}'))[1] END"
                    ),
                    Self::Replace => {
                        let r = escaped_backslashes(replacement.unwrap(), "text");
                        format!("regexp_replace({x}, {p}, {r}, '{global}')")
                    }
                }
            }
            Dialect::DuckDb => {
                let x = format!("CAST({x} AS VARCHAR)");
                let p = format!("CAST({p} AS VARCHAR)");
                let found = format!("regexp_matches({x}, {p}, '{flag}')");
                match self {
                    Self::Match => format!("({found} = TRUE)"),
                    // regexp_extract returns '' for no match and for an empty
                    // match. The first test separates the two cases.
                    Self::Extract => {
                        format!("CASE WHEN {found} THEN regexp_extract({x}, {p}, 0, '{flag}') END")
                    }
                    Self::Replace => {
                        let r = escaped_backslashes(replacement.unwrap(), "VARCHAR");
                        format!("regexp_replace({x}, {p}, {r}, '{global}')")
                    }
                }
            }
            Dialect::Mysql => {
                let found = format!("REGEXP_LIKE({x}, {p}, '{flag}')");
                match self {
                    Self::Match => format!("({found} = 1)"),
                    Self::Extract => format!(
                        "CASE WHEN {found} THEN COALESCE(REGEXP_SUBSTR({x}, {p}, 1, 1, '{flag}'), '') END"
                    ),
                    Self::Replace => {
                        let r = mysql_replacement(replacement.unwrap());
                        // MySQL skips the zero-width match on an empty subject.
                        let literal = &replacement.unwrap().sql;
                        format!("CASE WHEN OCTET_LENGTH({x}) = 0 AND {found} THEN {literal} ELSE REGEXP_REPLACE({x}, {p}, {r}, 1, 0, '{flag}') END")
                    }
                }
            }
            Dialect::Sqlite => {
                let suffix = if insensitive { "_ci" } else { "" };
                let x = format!("CAST({x} AS TEXT)");
                let p = format!("CAST({p} AS TEXT)");
                match self {
                    Self::Match => format!("(asqueel_regexp_match{suffix}({x}, {p}) = 1)"),
                    Self::Extract => format!("asqueel_regexp_extract{suffix}({x}, {p})"),
                    Self::Replace => format!(
                        "asqueel_regexp_replace{suffix}({x}, {p}, CAST({} AS TEXT))",
                        replacement.unwrap().sql
                    ),
                }
            }
            Dialect::Mssql => self.sql_server(subject, pattern, replacement, flag)?,
        })
    }

    /// SQL Server has no Boolean value and gives no result type to an untyped
    /// NULL. The CASE keeps NULL and refuses values that the server truncates.
    fn sql_server(
        self,
        subject: &Operand,
        pattern: &Operand,
        replacement: Option<&Operand>,
        flag: &str,
    ) -> Result<String, Error> {
        let x = unicode(subject);
        let p = bounded(pattern);
        let mut nulls = format!("({x}) IS NULL OR ({p}) IS NULL");
        let mut refused = Vec::new();
        for value in std::iter::once(pattern).chain(replacement) {
            if value.literal.is_none() {
                refused.push((
                    format!("DATALENGTH(CAST({} AS nvarchar(max))) > 8000", value.sql),
                    "Regular expression argument exceeds 4000 characters",
                    bounded(value),
                ));
            }
        }
        if let Some(value) = replacement {
            let r = bounded(value);
            nulls.push_str(&format!(" OR ({r}) IS NULL"));
            match &value.literal {
                Some(text) if text.contains(['\\', '&']) => {
                    return Err(Error::UnsupportedFeature(format!(
                        "{}: SQL Server does not support a backslash or an ampersand in the replacement",
                        self.name()
                    )))
                }
                Some(_) => (),
                None => refused.push((
                    format!("CHARINDEX(N'\\', {r}) > 0 OR CHARINDEX(N'&', {r}) > 0"),
                    "Regular expression replacement contains a backslash or an ampersand",
                    r,
                )),
            }
        }
        let mut sql = format!("CASE WHEN {nulls} THEN NULL");
        for (condition, message, value) in refused {
            // The conversion fails only for a row that satisfies the condition.
            let failure = format!("CAST(CONCAT(N'{message} ', {value}) AS int)");
            let failure = match self {
                Self::Match => failure,
                Self::Replace | Self::Extract => format!("CAST({failure} AS nvarchar(4000))"),
            };
            sql.push_str(&format!(" WHEN {condition} THEN {failure}"));
        }
        Ok(match self {
            Self::Match => {
                format!("({sql} WHEN REGEXP_LIKE({x}, {p}, '{flag}') THEN 1 ELSE 0 END = 1)")
            }
            // REGEXP_COUNT, unlike REGEXP_LIKE, has no compatibility level.
            Self::Extract => format!(
                "{sql} WHEN REGEXP_COUNT({x}, {p}, 1, '{flag}') > 0 THEN COALESCE(REGEXP_SUBSTR({x}, {p}, 1, 1, '{flag}'), N'') END"
            ),
            Self::Replace => format!(
                "{sql} ELSE REGEXP_REPLACE({x}, {p}, {}, 1, 0, '{flag}') END",
                bounded(replacement.unwrap())
            ),
        })
    }
}

fn unicode(value: &Operand) -> String {
    match value.literal {
        Some(_) => format!("N{}", value.sql),
        None => value.sql.clone(),
    }
}

fn bounded(value: &Operand) -> String {
    match value.literal {
        Some(_) => unicode(value),
        None => format!("CAST({} AS nvarchar(4000))", value.sql),
    }
}

/// PostgreSQL and DuckDB read a backslash in the replacement as an escape.
fn escaped_backslashes(value: &Operand, text_type: &str) -> String {
    match &value.literal {
        Some(text) if text.contains('\\') => quoted(&text.replace('\\', r"\\")),
        Some(_) => value.sql.clone(),
        None => format!(
            "replace(CAST({} AS {text_type}), chr(92), chr(92) || chr(92))",
            value.sql
        ),
    }
}

/// MySQL also reads `$` in the replacement as a group reference. LEFT gives
/// one backslash with and without NO_BACKSLASH_ESCAPES.
fn mysql_replacement(value: &Operand) -> String {
    if value
        .literal
        .as_ref()
        .is_some_and(|text| !text.contains(['\\', '$']))
    {
        return value.sql.clone();
    }
    let slash = format!("LEFT({}, 1)", token(r"'\\'"));
    let dollar = token("'$'");
    format!(
        "REPLACE(REPLACE(CAST({} AS CHAR CHARACTER SET utf8mb4), {slash}, CONCAT({slash}, {slash})), {dollar}, CONCAT({slash}, {dollar}))",
        value.sql
    )
}

fn without_comments<'n>(s: &str, mut nodes: &'n [Node]) -> &'n [Node] {
    let comment = |n: &Node| n.text(s).starts_with("--") || n.text(s).starts_with("/*");
    while let [first, rest @ ..] = nodes {
        if !comment(first) {
            break;
        }
        nodes = rest;
    }
    while let [rest @ .., last] = nodes {
        if !comment(last) {
            break;
        }
        nodes = rest;
    }
    nodes
}

pub(super) fn literal(s: &str, nodes: &[Node]) -> Option<String> {
    let [node] = nodes else { return None };
    let text = node.text(s);
    (node.kind == Kind::Quoted && text.starts_with('\''))
        .then(|| text[1..text.len() - 1].replace("''", "'"))
}

/// Add an edit for each string literal that no other edit replaces.
pub(super) fn protect(s: &str, nodes: &[Node], lowered: Vec<Edit>) -> Vec<Edit> {
    fn collect(s: &str, nodes: &[Node], lowered: &[Edit], out: &mut Vec<Edit>) {
        for n in nodes {
            if lowered
                .iter()
                .any(|(r, _)| r.start <= n.span.start && n.span.end <= r.end)
            {
                continue;
            }
            let text = n.text(s);
            if matches!(n.kind, Kind::Group | Kind::List) {
                collect(s, &n.children, lowered, out);
            } else if text.starts_with('\'')
                || text.starts_with("E'")
                || text.starts_with("e'")
                || (text.len() > 1 && text.starts_with('$') && text.ends_with('$'))
            {
                out.push((n.span.clone(), token(text)));
            }
        }
    }
    let mut edits = Vec::new();
    collect(s, nodes, &lowered, &mut edits);
    edits.extend(lowered);
    edits.sort_by_key(|(r, _)| r.start);
    edits
}

fn quoted(text: &str) -> String {
    token(&format!("'{}'", text.replace('\'', "''")))
}

/// Legacy template expansion reads `$name`, `@path` and `:name` inside string
/// literals. A regular expression uses the same characters. Hide the literal
/// until the SELECT is complete. NUL cannot occur in an authored expression,
/// and the token contains its own text, so child scopes need no registry.
fn token(literal: &str) -> String {
    let mut out = String::from("'\0");
    for byte in literal.bytes() {
        write!(out, "{byte:02x}").expect("write to String");
    }
    out.push_str("\0'");
    out
}

pub(super) fn restore(sql: &str) -> Cow<'_, str> {
    static HIDDEN_LITERAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"'\x00([0-9a-f]+)\x00'").unwrap());
    if !sql.contains('\0') {
        return Cow::Borrowed(sql);
    }
    HIDDEN_LITERAL.replace_all(sql, |m: &regex::Captures<'_>| {
        let bytes = (0..m[1].len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&m[1][i..i + 2], 16).expect("hexadecimal token"))
            .collect();
        String::from_utf8(bytes).expect("token of a UTF-8 literal")
    })
}

/// Restore the literals in the SQL and in the resolved clauses of a root plan.
pub(super) fn restore_plan(plan: &mut crate::SelectPlan) {
    fn visit(value: &mut serde_json::Value) {
        use serde_json::Value;
        match value {
            Value::String(text) => {
                if let Cow::Owned(restored) = restore(text) {
                    *text = restored;
                }
            }
            Value::Array(items) => items.iter_mut().for_each(visit),
            Value::Object(map) => map.values_mut().for_each(visit),
            _ => (),
        }
    }
    if let Cow::Owned(restored) = restore(&plan.sql) {
        plan.sql = restored;
    }
    if let Some(clauses) = &mut plan.clauses {
        visit(clauses);
    }
}

#[test]
fn literal_tokens_round_trip() {
    for literal in ["''", "'^$'", "'it''s @a.b :c $$ è'", r"E'\n'", "$q$'$q$"] {
        let hidden = token(literal);
        assert!(!hidden.contains(['$', '@', ':']));
        assert_eq!(restore(&format!("f({hidden})")), format!("f({literal})"));
    }
    assert_eq!(restore("\0from\0 '\0x"), "\0from\0 '\0x");
}
