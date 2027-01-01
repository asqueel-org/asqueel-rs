//! Check window functions on the resolved SELECT, before it leaves the compiler.
//! The text already contains formulas and joins, so the clause of each window
//! is final. This pass never rewrites SQL. An expression that no backend
//! accepts is a Query error. A form that only this backend refuses is an
//! UnsupportedFeature error.
use crate::{sql_parameters::sql_tokens, Dialect, Error};
use regex::Regex;
use std::{collections::HashSet, ops::Range, sync::LazyLock};

const LITERALS: &str = r#"'(?:''|[^'])*'|"(?:""|[^"])*"|--[^\r\n]*|/\*.*?\*/"#;
const CODE: &str = r"[:@]\w+|\w+|\S";
static STANDARD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("(?s){LITERALS}|{CODE}")).unwrap());
static MYSQL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?s){LITERALS}|\x60(?:\x60\x60|[^\x60])*\x60|#[^\r\n]*|{CODE}"
    ))
    .unwrap()
});
static SQLITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?s){LITERALS}|\x60(?:\x60\x60|[^\x60])*\x60|\[[^\]]*\]|{CODE}"
    ))
    .unwrap()
});
static MSSQL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"(?s){LITERALS}|\[(?:\]\]|[^\]])*\]|{CODE}")).unwrap());

/// Functions that are not aggregates and always need OVER.
const NATIVE: &[&str] = &[
    "ROW_NUMBER",
    "RANK",
    "DENSE_RANK",
    "PERCENT_RANK",
    "CUME_DIST",
    "NTILE",
    "LAG",
    "LEAD",
    "FIRST_VALUE",
    "LAST_VALUE",
    "NTH_VALUE",
];
/// Functions with a result that does not depend on the frame.
const FRAMELESS: &[&str] = &[
    "ROW_NUMBER",
    "RANK",
    "DENSE_RANK",
    "PERCENT_RANK",
    "CUME_DIST",
    "NTILE",
    "LAG",
    "LEAD",
];
/// Names that are aggregates on each backend that has them. Other functions
/// can be scalar, so a window in their arguments stays valid.
const AGGREGATES: &[&str] = &[
    "SUM",
    "COUNT",
    "COUNT_BIG",
    "AVG",
    "MIN",
    "MAX",
    "GROUP_CONCAT",
    "STRING_AGG",
    "ARRAY_AGG",
    "JSON_AGG",
    "JSONB_AGG",
    "JSON_OBJECT_AGG",
    "JSONB_OBJECT_AGG",
    "JSON_ARRAYAGG",
    "JSON_OBJECTAGG",
    "JSON_GROUP_ARRAY",
    "JSON_GROUP_OBJECT",
    "BOOL_AND",
    "BOOL_OR",
    "BIT_AND",
    "BIT_OR",
    "BIT_XOR",
    "STDDEV",
    "STDDEV_POP",
    "STDDEV_SAMP",
    "VARIANCE",
    "VAR_POP",
    "VAR_SAMP",
];

#[derive(Clone, Copy, PartialEq)]
enum Lexeme {
    Word,
    /// A quoted identifier.
    Name,
    Text,
    Number,
    Symbol,
}

struct Token<'s> {
    kind: Lexeme,
    text: &'s str,
}

/// The part of a SELECT that contains an expression.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Projection,
    Order,
    Clause(&'static str),
    Nested,
}

/// Token positions of `function(...) [suffixes] OVER target`.
struct Call {
    open: usize,
    filter: Option<usize>,
    group: Option<usize>,
    nulls: Option<usize>,
    from: Option<usize>,
    target: usize,
}

struct Frame {
    whole_partition: bool,
    unit: &'static str,
    offsets: Vec<Range<usize>>,
    exclude: bool,
}

/// The contents of `OVER (...)`.
struct Specification {
    /// The definition extends a declared window and can inherit its order.
    based: bool,
    terms: Vec<Range<usize>>,
    nulls: Option<&'static str>,
    frame: Option<Frame>,
}

/// `visible` supplies the input column names that an unqualified identifier
/// can refer to. None means that joined sources can supply other names.
pub(super) fn validate(
    sql: &str,
    dialect: Dialect,
    visible: impl FnOnce() -> Option<HashSet<String>>,
) -> Result<(), Error> {
    static OVER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bOVER\b").unwrap());
    if !OVER.is_match(sql) {
        return Ok(());
    }
    let sql = crate::sql_parameters::flatten_comments(sql, dialect)?;
    let scan = Scan::new(&sql, dialect);
    scan.statement(0, scan.tokens.len())?;
    match visible() {
        Some(columns) => scan.window_aliases(&columns),
        None => Ok(()),
    }
}

fn invalid_frame(reason: &str) -> Error {
    Error::Query(format!("invalid window frame: {reason}"))
}

struct Scan<'s> {
    tokens: Vec<Token<'s>>,
    /// The closing position for each opening parenthesis.
    close: Vec<usize>,
    dialect: Dialect,
}

impl<'s> Scan<'s> {
    fn new(sql: &'s str, dialect: Dialect) -> Self {
        let pattern: &'static Regex = match dialect {
            Dialect::Postgres | Dialect::DuckDb => &STANDARD,
            Dialect::Mysql => &MYSQL,
            Dialect::Sqlite => &SQLITE,
            Dialect::Mssql => &MSSQL,
        };
        let mut tokens = Vec::new();
        for token in sql_tokens(pattern, sql) {
            let text = token.as_str();
            if text.starts_with("--")
                || text.starts_with("/*")
                || (dialect == Dialect::Mysql && text.starts_with('#'))
            {
                continue;
            }
            let long = text.len() > 1;
            let kind = match text.chars().next().unwrap_or_default() {
                '\'' => Lexeme::Text,
                '"' | '`' | '[' if long => Lexeme::Name,
                '$' if long => Lexeme::Text,
                // sql_tokens returns an E'...' literal as one token.
                _ if long && text.ends_with('\'') => Lexeme::Text,
                c if c.is_ascii_digit() => Lexeme::Number,
                c if c.is_alphanumeric() || c == '_' => Lexeme::Word,
                _ => Lexeme::Symbol,
            };
            tokens.push(Token { kind, text });
        }
        let mut close = vec![tokens.len(); tokens.len()];
        let mut stack = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            match (token.kind, token.text) {
                (Lexeme::Symbol, "(") => stack.push(i),
                (Lexeme::Symbol, ")") => {
                    if let Some(open) = stack.pop() {
                        close[open] = i;
                    }
                }
                _ => (),
            }
        }
        Self {
            tokens,
            close,
            dialect,
        }
    }

    fn is(&self, i: usize, word: &str) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|t| t.kind == Lexeme::Word && t.text.eq_ignore_ascii_case(word))
    }
    fn any(&self, i: usize, words: &[&str]) -> bool {
        words.iter().any(|word| self.is(i, word))
    }
    fn symbol(&self, i: usize, text: &str) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|t| t.kind == Lexeme::Symbol && t.text == text)
    }
    fn named(&self, i: usize) -> bool {
        self.tokens
            .get(i)
            .is_some_and(|t| matches!(t.kind, Lexeme::Word | Lexeme::Name))
    }
    /// An identifier without its quotes.
    fn name(&self, i: usize) -> &'s str {
        let token = &self.tokens[i];
        if token.kind == Lexeme::Name {
            &token.text[1..token.text.len() - 1]
        } else {
            token.text
        }
    }
    fn after_dot(&self, i: usize) -> bool {
        i > 0 && self.symbol(i - 1, ".")
    }
    /// The next position at the same parenthesis level.
    fn next(&self, i: usize) -> usize {
        if self.symbol(i, "(") {
            self.close[i] + 1
        } else {
            i + 1
        }
    }
    /// Positions of one parenthesis level, without nested contents.
    fn level(&self, range: Range<usize>) -> impl Iterator<Item = usize> + '_ {
        let mut i = range.start;
        std::iter::from_fn(move || {
            let current = i;
            (current < range.end).then(|| {
                i = self.next(current);
                current
            })
        })
    }
    fn is_query(&self, open: usize) -> bool {
        self.any(open + 1, &["SELECT", "WITH", "VALUES"])
    }

    fn unsupported(&self, feature: impl std::fmt::Display) -> Error {
        let backend = match self.dialect {
            Dialect::Postgres => "PostgreSQL",
            Dialect::Sqlite => "SQLite",
            Dialect::DuckDb => "DuckDB",
            Dialect::Mysql => "MySQL",
            Dialect::Mssql => "SQL Server",
        };
        Error::UnsupportedFeature(format!("{backend} does not support {feature}"))
    }

    /// The place that starts at a clause keyword of the current SELECT.
    fn clause(&self, i: usize, start: usize, place: Place) -> Place {
        let previous = |word| i > start && self.is(i - 1, word);
        if self.tokens[i].kind != Lexeme::Word || self.after_dot(i) || previous("AS") {
            return place;
        }
        if self.is(i, "SELECT") {
            Place::Projection
        } else if self.is(i, "FROM") && place == Place::Projection && !previous("DISTINCT") {
            // IS DISTINCT FROM is an operator.
            Place::Clause("JOIN")
        } else if self.is(i, "WHERE") {
            Place::Clause("WHERE")
        } else if self.is(i, "GROUP") && self.is(i + 1, "BY") {
            Place::Clause("GROUP BY")
        } else if self.is(i, "HAVING") {
            Place::Clause("HAVING")
        } else if (self.is(i, "ORDER") && self.is(i + 1, "BY"))
            || (self.is(i, "QUALIFY") && self.dialect == Dialect::DuckDb)
        {
            Place::Order
        } else {
            place
        }
    }

    /// `WINDOW name AS (...)` can occur in a raw nested SELECT. Return the
    /// name and the opening parenthesis of each definition.
    fn definitions(&self, i: usize, end: usize) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        if !self.is(i, "WINDOW") || self.after_dot(i) {
            return found;
        }
        let mut name = i + 1;
        while name + 2 < end
            && self.named(name)
            && self.is(name + 1, "AS")
            && self.symbol(name + 2, "(")
        {
            found.push((name, name + 2));
            let after = self.close[name + 2] + 1;
            if !self.symbol(after, ",") {
                break;
            }
            name = after + 1;
        }
        found
    }

    /// Check one SELECT. A nested SELECT starts again with its own clauses.
    fn statement(&self, start: usize, end: usize) -> Result<(), Error> {
        let names: HashSet<String> = self
            .level(start..end)
            .flat_map(|i| self.definitions(i, end))
            .map(|(name, _)| self.name(name).to_lowercase())
            .collect();
        let mut place = Place::Order;
        let mut i = start;
        while i < end {
            place = self.clause(i, start, place);
            let definitions = self.definitions(i, end);
            if let Some((_, last)) = definitions.last() {
                for (_, open) in &definitions {
                    let spec = self.specification(*open, &names)?;
                    self.supported_specification(None, &spec)?;
                }
                i = self.close[*last] + 1;
                continue;
            }
            i = self.item(i, end, place, &names)?;
        }
        Ok(())
    }

    fn expression(
        &self,
        range: Range<usize>,
        place: Place,
        names: &HashSet<String>,
    ) -> Result<(), Error> {
        let mut i = range.start;
        while i < range.end {
            i = self.item(i, range.end, place, names)?;
        }
        Ok(())
    }

    fn item(
        &self,
        i: usize,
        end: usize,
        place: Place,
        names: &HashSet<String>,
    ) -> Result<usize, Error> {
        if !self.symbol(i, "(") {
            return Ok(i + 1);
        }
        let close = self.close[i];
        if self.is_query(i) {
            self.statement(i + 1, close)?;
            return Ok(close + 1);
        }
        if let Some(call) = self.window_call(i, end) {
            return self.window(&call, place, names);
        }
        let inner = if matches!(place, Place::Projection | Place::Order) && self.aggregates(i) {
            Place::Nested
        } else {
            place
        };
        self.expression(i + 1..close, inner, names)?;
        Ok(close + 1)
    }

    /// True for the arguments or the FILTER of an ordinary aggregate.
    fn aggregates(&self, open: usize) -> bool {
        if open == 0 || !self.named(open - 1) {
            return false;
        }
        if self.is(open - 1, "FILTER") && self.is(open + 1, "WHERE") {
            return true;
        }
        let name = self.name(open - 1).to_ascii_uppercase();
        // MIN and MAX with two or more arguments are scalar on SQLite.
        let scalar = self.dialect == Dialect::Sqlite
            && matches!(name.as_str(), "MIN" | "MAX")
            && self
                .level(open + 1..self.close[open])
                .any(|i| self.symbol(i, ","));
        AGGREGATES.contains(&name.as_str()) && !scalar
    }

    fn window_call(&self, open: usize, end: usize) -> Option<Call> {
        if open == 0 || !self.named(open - 1) {
            return None;
        }
        let mut call = Call {
            open,
            filter: None,
            group: None,
            nulls: None,
            from: None,
            target: 0,
        };
        let mut i = self.close[open] + 1;
        while i + 1 < end {
            if self.is(i, "FILTER") && self.symbol(i + 1, "(") {
                call.filter = Some(i + 1);
                i = self.close[i + 1] + 1;
            } else if self.is(i, "WITHIN") && self.is(i + 1, "GROUP") && self.symbol(i + 2, "(") {
                call.group = Some(i + 2);
                i = self.close[i + 2] + 1;
            } else if self.any(i, &["IGNORE", "RESPECT"]) && self.is(i + 1, "NULLS") {
                call.nulls = Some(i);
                i += 2;
            } else if self.is(i, "FROM") && self.any(i + 1, &["FIRST", "LAST"]) {
                call.from = Some(i);
                i += 2;
            } else {
                // OVER can also be an output name.
                let target = self.symbol(i + 1, "(")
                    || (self.named(i + 1) && !self.any(i + 1, &["FROM", "AS"]));
                call.target = i + 1;
                return (self.is(i, "OVER") && target).then_some(call);
            }
        }
        None
    }

    fn declared(&self, name: usize, names: &HashSet<String>) -> Result<(), Error> {
        let name = self.name(name);
        if names.contains(&name.to_lowercase()) {
            return Ok(());
        }
        Err(Error::Query(format!(
            "window {name} is not declared; write its definition in OVER (...)"
        )))
    }

    /// Report an invalid expression before an unsupported feature.
    fn window(&self, call: &Call, place: Place, names: &HashSet<String>) -> Result<usize, Error> {
        match place {
            Place::Projection | Place::Order => (),
            Place::Clause(clause) => {
                return Err(Error::Query(format!(
                    "window functions are not allowed in {clause}; project the value and use it in an outer query"
                )));
            }
            Place::Nested => {
                return Err(Error::Query(
                    "window functions cannot be nested in a window or an aggregate; project the inner value and use it in an outer query".into(),
                ));
            }
        }
        for open in [Some(call.open), call.filter, call.group]
            .into_iter()
            .flatten()
        {
            self.expression(open + 1..self.close[open], Place::Nested, names)?;
        }
        let function = self.name(call.open - 1).to_ascii_uppercase();
        if !self.symbol(call.target, "(") {
            self.declared(call.target, names)?;
            self.supported_function(&function, call)?;
            return Ok(call.target + 1);
        }
        let spec = self.specification(call.target, names)?;
        self.supported_function(&function, call)?;
        self.supported_specification(Some(&function), &spec)?;
        Ok(self.close[call.target] + 1)
    }

    fn specification(&self, open: usize, names: &HashSet<String>) -> Result<Specification, Error> {
        let (start, end) = (open + 1, self.close[open]);
        self.expression(start..end, Place::Nested, names)?;
        let mut spec = Specification {
            based: false,
            terms: Vec::new(),
            nulls: None,
            frame: None,
        };
        let mut order = None;
        let mut limit = end;
        let mut i = start;
        if i < end
            && self.named(i)
            && !self.any(i, &["PARTITION", "ORDER"])
            && !self.starts_frame(i, start)
        {
            self.declared(i, names)?;
            spec.based = true;
            i += 1;
        }
        for i in self.level(i..end) {
            if self.is(i, "ORDER") && self.is(i + 1, "BY") && !self.after_dot(i) {
                order = Some(i + 2);
            } else if self.starts_frame(i, start) {
                spec.frame = Some(self.frame(i, end)?);
                limit = i;
                break;
            }
        }
        if let Some(first) = order {
            let mut term = first;
            for i in self.level(first..limit) {
                if self.symbol(i, ",") {
                    spec.terms.push(term..i);
                    term = i + 1;
                } else if i > term && self.is(i, "NULLS") && !self.after_dot(i) {
                    if self.is(i + 1, "FIRST") {
                        spec.nulls = Some("NULLS FIRST");
                    } else if self.is(i + 1, "LAST") {
                        spec.nulls = Some("NULLS LAST");
                    }
                }
            }
            spec.terms.push(term..limit);
        }
        if let Some(frame) = &spec.frame {
            if frame.unit == "RANGE"
                && !frame.offsets.is_empty()
                && !spec.based
                && spec.terms.len() != 1
            {
                return Err(invalid_frame(
                    "RANGE with an offset requires exactly one ORDER BY expression",
                ));
            }
        }
        Ok(spec)
    }

    /// ROWS, RANGE and GROUPS are also valid column names. A frame starts
    /// only after a complete expression or at the start of the definition.
    fn starts_frame(&self, i: usize, start: usize) -> bool {
        const OPERAND_NEXT: &[&str] = &[
            "BY", "CASE", "WHEN", "THEN", "ELSE", "AND", "OR", "NOT", "BETWEEN", "LIKE", "IS",
            "IN", "DIV", "MOD",
        ];
        if !self.any(i, &["ROWS", "RANGE", "GROUPS"]) {
            return false;
        }
        if i == start {
            return true;
        }
        let previous = &self.tokens[i - 1];
        match previous.kind {
            Lexeme::Word => !self.any(i - 1, OPERAND_NEXT),
            Lexeme::Name | Lexeme::Text | Lexeme::Number => true,
            // A named parameter is one token that starts with a colon.
            Lexeme::Symbol => previous.text.len() > 1 || matches!(previous.text, ")" | "]"),
        }
    }

    fn frame(&self, i: usize, end: usize) -> Result<Frame, Error> {
        let unit = if self.is(i, "ROWS") {
            "ROWS"
        } else if self.is(i, "RANGE") {
            "RANGE"
        } else {
            "GROUPS"
        };
        let exclusion = self.level(i + 1..end).find(|j| self.is(*j, "EXCLUDE"));
        let stop = exclusion.unwrap_or(end);
        if let Some(j) = exclusion {
            let size = end - j;
            let valid = (size == 2 && self.any(j + 1, &["GROUP", "TIES"]))
                || (size == 3 && self.is(j + 1, "CURRENT") && self.is(j + 2, "ROW"))
                || (size == 3 && self.is(j + 1, "NO") && self.is(j + 2, "OTHERS"));
            if !valid {
                return Err(invalid_frame(
                    "EXCLUDE requires CURRENT ROW, GROUP, TIES or NO OTHERS",
                ));
            }
        }
        let first = i + 1;
        let (low, high) = if self.is(first, "BETWEEN") {
            let and = self
                .level(first + 1..stop)
                .find(|j| {
                    self.is(*j, "AND") && self.any(*j - 1, &["PRECEDING", "FOLLOWING", "ROW"])
                })
                .ok_or_else(|| invalid_frame("BETWEEN requires two bounds"))?;
            (first + 1..and, Some(and + 1..stop))
        } else {
            (first..stop, None)
        };
        let mut offsets = Vec::new();
        let low = self.bound(low, unit, &mut offsets)?;
        // A single bound ends at CURRENT ROW.
        let high = match high {
            Some(range) => self.bound(range, unit, &mut offsets)?,
            None => 2,
        };
        if low == 4 || high == 0 || low > high {
            return Err(invalid_frame("the start bound follows the end bound"));
        }
        Ok(Frame {
            whole_partition: low == 0 && high == 4,
            unit,
            offsets,
            exclude: exclusion.is_some(),
        })
    }

    /// Return the rank of a bound, from UNBOUNDED PRECEDING to UNBOUNDED FOLLOWING.
    fn bound(
        &self,
        range: Range<usize>,
        unit: &str,
        offsets: &mut Vec<Range<usize>>,
    ) -> Result<u8, Error> {
        let size = range.len();
        let malformed = || {
            invalid_frame("a bound requires CURRENT ROW, UNBOUNDED or an offset with a direction")
        };
        if size < 2 {
            return Err(malformed());
        }
        let last = range.end - 1;
        if size == 2 && self.is(range.start, "CURRENT") && self.is(last, "ROW") {
            return Ok(2);
        }
        let following = self.is(last, "FOLLOWING");
        if !following && !self.is(last, "PRECEDING") {
            return Err(malformed());
        }
        if size == 2 && self.is(range.start, "UNBOUNDED") {
            return Ok(if following { 4 } else { 0 });
        }
        if size == 3 && self.symbol(range.start, "-") {
            return Err(invalid_frame("an offset cannot be negative"));
        }
        if unit != "RANGE" && self.is(range.start, "INTERVAL") {
            return Err(invalid_frame("INTERVAL offsets require RANGE"));
        }
        offsets.push(range.start..last);
        Ok(if following { 3 } else { 1 })
    }

    fn supported_function(&self, function: &str, call: &Call) -> Result<(), Error> {
        use Dialect::{DuckDb, Mssql, Mysql, Postgres, Sqlite};
        let native = NATIVE.contains(&function);
        if matches!(
            (self.dialect, function),
            (Mssql, "NTH_VALUE" | "STRING_AGG") | (Mysql, "GROUP_CONCAT")
        ) {
            return Err(self.unsupported(format_args!("{function} as a window function")));
        }
        if self.is(call.open + 1, "DISTINCT") && self.dialect != DuckDb {
            return Err(self.unsupported("DISTINCT in a window aggregate"));
        }
        if self.dialect == Postgres
            && self
                .level(call.open + 1..self.close[call.open])
                .any(|i| self.is(i, "ORDER") && self.is(i + 1, "BY"))
        {
            return Err(self.unsupported("ORDER BY in the arguments of a window aggregate"));
        }
        if call.group.is_some() && matches!(self.dialect, Postgres | Mysql) {
            return Err(self.unsupported("WITHIN GROUP with OVER"));
        }
        if call.filter.is_some() {
            if matches!(self.dialect, Mysql | Mssql) {
                return Err(self.unsupported("FILTER with OVER"));
            }
            if native && matches!(self.dialect, Postgres | Sqlite) {
                return Err(self.unsupported(format_args!("FILTER on {function}")));
            }
        }
        if let Some(i) = call.nulls {
            let ignore = self.is(i, "IGNORE");
            if matches!(self.dialect, Sqlite | DuckDb) || (ignore && self.dialect == Mysql) {
                let mode = if ignore { "IGNORE" } else { "RESPECT" };
                return Err(self.unsupported(format_args!("{mode} NULLS in a window function")));
            }
        }
        if let Some(i) = call.from {
            let last = self.is(i + 1, "LAST");
            if last || self.dialect != Mysql {
                let edge = if last { "LAST" } else { "FIRST" };
                return Err(self.unsupported(format_args!("FROM {edge} in a window function")));
            }
        }
        Ok(())
    }

    fn supported_specification(
        &self,
        function: Option<&str>,
        spec: &Specification,
    ) -> Result<(), Error> {
        use Dialect::{Mssql, Mysql, Postgres, Sqlite};
        let limited = matches!(self.dialect, Mysql | Mssql);
        let ordered = spec.based || !spec.terms.is_empty();
        if let Some(nulls) = spec.nulls.filter(|_| limited) {
            return Err(self.unsupported(format_args!("{nulls} in a window ORDER BY")));
        }
        if let Some(frame) = &spec.frame {
            if frame.exclude && limited {
                return Err(self.unsupported("EXCLUDE in a window frame"));
            }
            if frame.unit == "GROUPS" {
                if limited {
                    return Err(self.unsupported("GROUPS window frames"));
                }
                if self.dialect == Postgres && !ordered {
                    return Err(self.unsupported("GROUPS without ORDER BY in OVER"));
                }
            }
            if frame.unit == "RANGE" && !frame.offsets.is_empty() && self.dialect == Mssql {
                return Err(self.unsupported("RANGE window frames with an offset"));
            }
            for offset in &frame.offsets {
                if !self.is(offset.start, "INTERVAL") {
                    continue;
                }
                let value = self.tokens[offset.start + 1..offset.end]
                    .first()
                    .map(|t| t.kind);
                if self.dialect == Sqlite {
                    return Err(self.unsupported("INTERVAL in a window frame"));
                }
                if self.dialect == Mysql && offset.len() == 2 && value == Some(Lexeme::Text) {
                    return Err(self.unsupported("INTERVAL without a separate unit"));
                }
                if self.dialect == Postgres && value == Some(Lexeme::Number) {
                    return Err(self.unsupported("INTERVAL with an unquoted value"));
                }
            }
        }
        if self.dialect != Mssql {
            return Ok(());
        }
        let constant = |term: &Range<usize>| {
            let directed = term.len() == 2 && self.any(term.start + 1, &["ASC", "DESC"]);
            (term.len() == 1 || directed) && self.tokens[term.start].kind == Lexeme::Number
        };
        if spec.terms.iter().any(constant) {
            return Err(self.unsupported("an integer constant in a window ORDER BY"));
        }
        if let Some(function) = function {
            if NATIVE.contains(&function) && !ordered {
                return Err(self.unsupported(format_args!("{function} without ORDER BY in OVER")));
            }
            if FRAMELESS.contains(&function) && spec.frame.is_some() {
                return Err(self.unsupported(format_args!("a window frame on {function}")));
            }
        }
        if spec.frame.as_ref().is_some_and(|f| !f.whole_partition) && !ordered {
            return Err(self.unsupported("a window frame without ORDER BY in OVER"));
        }
        Ok(())
    }

    /// Find a window call in one parenthesis pair, but not in a nested SELECT.
    fn contains_window(&self, open: usize, end: usize) -> bool {
        if self.is_query(open) {
            return false;
        }
        self.window_call(open, end).is_some()
            || self
                .level(open + 1..self.close[open])
                .any(|i| self.symbol(i, "(") && self.contains_window(i, self.close[open]))
    }

    /// Reject the output name of a window in the WHERE, GROUP BY or HAVING
    /// of the same SELECT. An input column with the same name has priority.
    fn window_aliases(&self, visible: &HashSet<String>) -> Result<(), Error> {
        const OPERATORS: &[&str] = &["AND", "OR", "NOT", "WHERE", "HAVING", "BY"];
        let end = self.tokens.len();
        let mut names = HashSet::new();
        let mut place = Place::Order;
        let mut window = false;
        let mut depth = 0_usize;
        let mut i = 0;
        while i < end {
            if depth == 0 {
                place = self.clause(i, 0, place);
            }
            match place {
                Place::Projection => {
                    if self.is(i, "SELECT") && !self.after_dot(i) {
                        // Each member of a set operation has its own names.
                        names.clear();
                        window = false;
                    } else if self.symbol(i, "(") {
                        window |= self.contains_window(i, end);
                    } else if self.symbol(i, ",") {
                        window = false;
                    } else if window && self.is(i, "AS") && self.named(i + 1) {
                        names.insert(self.name(i + 1).to_lowercase());
                    }
                    i = self.next(i);
                    continue;
                }
                Place::Clause(clause) if clause != "JOIN" => {
                    if self.symbol(i, "(") {
                        // Function arguments can contain units such as DAY.
                        let call = i > 0 && self.named(i - 1) && !self.any(i - 1, OPERATORS);
                        if call || self.is_query(i) {
                            i = self.next(i);
                            continue;
                        }
                        depth += 1;
                    } else if self.symbol(i, ")") {
                        depth = depth.saturating_sub(1);
                    } else if i > 0 && self.named(i) {
                        let previous = &self.tokens[i - 1];
                        let operand = self.any(i - 1, OPERATORS)
                            || (previous.kind == Lexeme::Symbol
                                && previous.text.len() == 1
                                && !matches!(previous.text, "." | ")" | "]"));
                        let qualified = self.symbol(i + 1, ".") || self.symbol(i + 1, "(");
                        let literal = self
                            .tokens
                            .get(i + 1)
                            .is_some_and(|t| t.kind == Lexeme::Text);
                        let name = self.name(i).to_lowercase();
                        if operand
                            && !qualified
                            && !literal
                            && names.contains(&name)
                            && !visible.contains(&name)
                        {
                            return Err(Error::Query(format!(
                                "window result {name} is not available in {clause}; use it in an outer query"
                            )));
                        }
                    }
                }
                _ => {
                    // Nested SELECTs have their own clauses.
                    i = self.next(i);
                    continue;
                }
            }
            i += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Dialect; 5] = [
        Dialect::Postgres,
        Dialect::Sqlite,
        Dialect::Mysql,
        Dialect::DuckDb,
        Dialect::Mssql,
    ];
    fn check(sql: &str, dialect: Dialect) -> Result<(), Error> {
        validate(sql, dialect, || Some(HashSet::from(["id".to_owned()])))
    }

    #[test]
    fn opaque_text_never_contains_windows() {
        for sql in [
            "SELECT 'SUM(x) OVER w' FROM t",
            r#"SELECT "SUM(x) OVER w" FROM t"#,
            "SELECT 1 /* SUM(x) OVER w */ FROM t WHERE 'a OVER (' = 'b'",
            "SELECT 1 -- RANK() OVER w\nFROM t",
            "SELECT SUM(x) AS over FROM t",
            "SELECT SUM(x) over FROM t",
        ] {
            for dialect in ALL {
                assert_eq!(check(sql, dialect), Ok(()), "{sql}");
            }
        }
        for (sql, dialect) in [
            ("SELECT $q$SUM(x) OVER w$q$ FROM t", Dialect::Postgres),
            (r"SELECT E'it\'s SUM(x) OVER w' FROM t", Dialect::Postgres),
            (
                "SELECT /* a /* b */ x OVER w */ 1 FROM t",
                Dialect::Postgres,
            ),
            (
                "SELECT `SUM(x) OVER w` FROM t # RANK() OVER w",
                Dialect::Mysql,
            ),
            ("SELECT [SUM(x) OVER w] FROM t", Dialect::Mssql),
            ("SELECT [SUM(x) OVER w] FROM t", Dialect::Sqlite),
        ] {
            assert_eq!(check(sql, dialect), Ok(()), "{sql}");
        }
    }

    #[test]
    fn each_select_has_its_own_clauses() {
        for sql in [
            "SELECT id FROM (SELECT id,RANK() OVER (ORDER BY id) AS n FROM t) AS s WHERE n<=2",
            "SELECT id FROM t WHERE id IN (SELECT RANK() OVER (ORDER BY id) FROM t)",
            "SELECT id FROM t ORDER BY RANK() OVER (ORDER BY id)",
            "SELECT SUM((SELECT MAX(n) FROM (SELECT RANK() OVER (ORDER BY id) AS n FROM t) AS s)) OVER (ORDER BY id) FROM t",
            "SELECT cid,RANK() OVER (ORDER BY SUM(x) DESC) FROM t GROUP BY cid",
            "SELECT RANK() OVER (ORDER BY id) IS NOT DISTINCT FROM LAG(id) OVER (ORDER BY id) FROM t",
            "SELECT (SELECT SUM(x) OVER w FROM t WINDOW w AS (PARTITION BY id)) FROM t",
        ] {
            for dialect in ALL {
                assert_eq!(check(sql, dialect), Ok(()), "{sql}");
            }
        }
        for (sql, clause) in [
            (
                "SELECT id FROM t WHERE RANK() OVER (ORDER BY id)=1",
                "WHERE",
            ),
            (
                "SELECT id FROM t GROUP BY RANK() OVER (ORDER BY id)",
                "GROUP BY",
            ),
            (
                "SELECT id FROM t GROUP BY id HAVING RANK() OVER (ORDER BY id)=1",
                "HAVING",
            ),
            (
                "SELECT id FROM t JOIN s ON (RANK() OVER (ORDER BY id)=1)",
                "JOIN",
            ),
        ] {
            let error = check(sql, Dialect::Sqlite).unwrap_err();
            assert!(
                matches!(&error, Error::Query(m) if m.contains(&format!("in {clause};"))),
                "{error}"
            );
        }
    }

    #[test]
    fn only_direct_nesting_is_invalid() {
        let inner = "RANK() OVER (ORDER BY id)";
        for expression in [
            format!("SUM({inner}) OVER ()"),
            format!("SUM(COALESCE({inner},0)) OVER ()"),
            format!("COUNT(*) OVER (PARTITION BY {inner})"),
            format!("COUNT(*) OVER (ORDER BY {inner})"),
            format!("SUM({inner})"),
            format!("COUNT(*) FILTER (WHERE {inner}=1)"),
            format!("COUNT(*) FILTER (WHERE {inner}=1) OVER ()"),
        ] {
            for dialect in ALL {
                let result = check(&format!("SELECT {expression} FROM t"), dialect);
                assert!(
                    matches!(&result, Err(Error::Query(m)) if m.contains("cannot be nested")),
                    "{expression}: {result:?}"
                );
            }
        }
        let scalar = format!("SELECT MAX({inner},0),COALESCE({inner},0) FROM t");
        assert_eq!(check(&scalar, Dialect::Sqlite), Ok(()));
        assert!(check(&scalar, Dialect::Postgres).is_err());
    }

    #[test]
    fn result_names_belong_to_the_outer_query() {
        let base = "SELECT id,(RANK() OVER (ORDER BY id)) AS \"n\",x AS y FROM t";
        for tail in [
            "WHERE n=1",
            "WHERE (id>0 AND (n)<3)",
            "GROUP BY n",
            "HAVING \"n\">1",
        ] {
            assert!(check(&format!("{base} {tail}"), Dialect::Postgres).is_err());
        }
        for tail in [
            "WHERE y=1",
            "WHERE t.n=1",
            "WHERE f(n,1)=1",
            "WHERE d>INTERVAL 1 n",
            "WHERE id IN (SELECT n FROM s)",
            "JOIN (SELECT n FROM s WHERE n=1) AS u ON u.id=t.id",
            "ORDER BY n",
        ] {
            assert_eq!(check(&format!("{base} {tail}"), Dialect::Mysql), Ok(()));
        }
        // The input column has the same name.
        let sql = "SELECT RANK() OVER (ORDER BY id) AS id FROM t WHERE id=1";
        assert_eq!(check(sql, Dialect::Postgres), Ok(()));
        assert_eq!(
            validate(&format!("{base} WHERE n=1"), Dialect::Postgres, || None),
            Ok(())
        );
    }

    #[test]
    fn frame_words_can_name_columns() {
        for spec in [
            "ORDER BY rows",
            "ORDER BY t.range ROWS UNBOUNDED PRECEDING",
            "PARTITION BY groups ORDER BY range DESC ROWS 1 PRECEDING",
            "ORDER BY id ROWS :n PRECEDING",
            "ORDER BY CASE WHEN range>1 THEN rows ELSE groups END",
            "ORDER BY (id) ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING",
        ] {
            let sql = format!("SELECT SUM(x) OVER ({spec}) FROM t");
            for dialect in ALL {
                assert_eq!(check(&sql, dialect), Ok(()), "{spec}");
            }
        }
    }

    #[test]
    fn malformed_frames() {
        for frame in [
            "ROWS UNBOUNDED FOLLOWING",
            "ROWS 1 FOLLOWING",
            "ROWS BETWEEN CURRENT ROW AND 1 PRECEDING",
            "ROWS BETWEEN 1 FOLLOWING AND CURRENT ROW",
            "ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED PRECEDING",
            "ROWS BETWEEN 1 PRECEDING",
            "ROWS -1 PRECEDING",
            "ROWS INTERVAL '1' DAY PRECEDING",
            "ROWS CURRENT ROW EXCLUDE NOTHING",
            "RANGE",
        ] {
            let sql = format!("SELECT SUM(x) OVER (ORDER BY id {frame}) FROM t");
            for dialect in ALL {
                let result = check(&sql, dialect);
                assert!(
                    matches!(&result, Err(Error::Query(m)) if m.starts_with("invalid window frame")),
                    "{frame}: {result:?}"
                );
            }
        }
    }
}
