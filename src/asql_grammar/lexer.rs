use super::{terminal, Error, Range};
use regex::Regex;
use std::sync::LazyLock;

static LEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r##"(?s)--[^\r\n]*|/\*.*?\*/|'(?:[^']|'')*'|"(?:[^"]|"")*"|`(?:[^`]|``)*`|@@|@>|<@|::|\d+\.\d+|\w+|[^\s]"##).unwrap()
});

// Macro names are syntax only in unquoted code. Legacy template expansion
// also substitutes dollar symbols in string literals. Quoted SQL identifiers
// and comments never contain template syntax.
pub(crate) fn code_ranges(
    s: &str,
    include_literals: bool,
) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    crate::sql_parameters::sql_tokens(&LEX, s)
        .filter(move |m| {
            m.as_str().starts_with(['"', '`'])
                || (m.as_str().starts_with('$') && m.as_str().len() > 1)
                || (!include_literals
                    && (m.as_str().starts_with('\'')
                        || m.as_str().starts_with("E'")
                        || m.as_str().starts_with("e'")))
                || m.as_str().starts_with("--")
                || m.as_str().starts_with("/*")
        })
        .map(|m| m.range())
        .chain(std::iter::once(s.len()..s.len()))
        .map(move |r| {
            let code = start..r.start;
            start = r.end;
            code
        })
}

struct Encoder<'a> {
    sql: &'a str,
    output: String,
    spans: Vec<Range<usize>>,
    ends: Vec<usize>,
    stack: Vec<(&'a str, usize)>,
    previous: &'a str,
    // The last token can end the operand of a slice.
    sliceable: bool,
}

/// Terminal codes of `[index]` or `[start:stop]`, up to the closing bracket.
/// Any other content keeps its native meaning.
fn slice_codes(tokens: &[crate::sql_lexer::SqlToken<'_>]) -> Option<Vec<&'static str>> {
    let mut codes = vec!["["];
    let mut separator = false;
    // An integer is possible at the start and after the colon only.
    let mut integer = true;
    for (i, token) in tokens.iter().enumerate().skip(1) {
        let word = token.as_str();
        let last = *codes.last().unwrap();
        let code = match word {
            "-" if integer && last != "-" => "-",
            ":" if !separator && last != "-" => {
                separator = true;
                integer = true;
                ":"
            }
            "]" if i > 1 && last != "-" => {
                codes.push("]");
                return Some(codes);
            }
            _ if integer && word.bytes().all(|c| c.is_ascii_digit()) => {
                integer = false;
                "DIGITS"
            }
            _ => return None,
        };
        codes.push(code);
    }
    None
}

/// `@(...)` supplies all its rows to an aggregate that follows immediately.
/// Any other operator reads a field of one selected row.
fn feeds_aggregate(tokens: &[crate::sql_lexer::SqlToken<'_>]) -> bool {
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        match token.as_str() {
            "(" => depth += 1,
            ")" if depth > 1 => depth -= 1,
            ")" => {
                let at = |n: usize| tokens.get(i + n).map_or("", |t| t.as_str());
                return at(1) == "."
                    && matches!(at(2), "count" | "sum" | "avg" | "min" | "max" | "aggregate")
                    && at(3) == "(";
            }
            _ => (),
        }
    }
    false
}

/// The words after a comma that start another item of `.aggregate(...)`.
/// Any other word continues the sort terms of its `order_by=`.
pub(super) fn starts_item(word: &str, next: &str) -> bool {
    match next {
        "(" => matches!(
            word.to_ascii_lowercase().as_str(),
            "count" | "sum" | "avg" | "min" | "max" | "join" | "to_json" | "to_xml"
        ),
        "=" => matches!(word, "pivot" | "order_by"),
        _ => false,
    }
}

impl<'a> Encoder<'a> {
    fn put(&mut self, code: &str, span: Range<usize>) -> Result<(), Error> {
        let id = self.spans.len();
        self.output.push_str(
            terminal(code)
                .ok_or_else(|| Error::Query(format!("Unsupported expression token {code}")))?,
        );
        self.spans.push(span.clone());
        self.ends.push(id);
        self.previous = &self.sql[span];
        self.sliceable = matches!(code, "WORD" | "FIELD_NAME" | "QUERY_NAME" | ")")
            || self.previous == ")"
            || (self.previous.len() > 1 && self.previous.ends_with(['\'', '$']));
        Ok(())
    }
    fn open(&mut self, mode: &'a str, span: Range<usize>) -> Result<(), Error> {
        if self.stack.len() > 160 {
            return Err(Error::Query("Expression nesting too deep".into()));
        }
        self.stack.push((mode, self.spans.len()));
        self.put(&self.sql[span.clone()], span)
    }
}
type Encoded = (String, Vec<Range<usize>>, Vec<usize>);
pub(super) fn encode(s: &str, role: &str) -> Result<Encoded, Error> {
    let mut enc = Encoder {
        sql: s,
        output: String::new(),
        spans: vec![],
        ends: vec![],
        stack: vec![],
        previous: "",
        sliceable: false,
    };
    enc.put(&format!("{role}:"), 0..0)?;
    let tokens = crate::sql_parameters::sql_tokens(&LEX, s).collect::<Vec<_>>();
    let mut i = 0;
    let mut next_mode = None;
    let mut relation = false;
    let mut after_selector = false;
    while i < tokens.len() {
        let token = tokens[i];
        let word = token.as_str();
        // The SQL lexer yields strings, identifiers and comments as whole
        // tokens. A standalone separator cannot belong to a read clause.
        if word == ";" {
            return Err(Error::Query(format!("statement separator in {role}")));
        }
        let range = token.range();
        let at = |n: usize| tokens.get(i + n).map_or("", |t| t.as_str());
        let next = at(1);
        // A column can have the name of an option, as in `$limit=1`.
        let field = |n: usize| i >= n && matches!(tokens[i - n].as_str(), "$" | ".");
        let mode = enc.stack.last().map_or(role, |f| f.0);
        let prev = enc.previous;
        // An environment fallback can be a qualified table name.
        if mode == "#ENV" && next == "." && crate::symbol(word) && crate::symbol(at(2)) {
            enc.put("ENV_KEY", token.start()..tokens[i + 2].end())?;
            i += 3;
            continue;
        }
        let mut code = "SQL_TOKEN";
        if word == "#"
            && next
                .chars()
                .next()
                .is_some_and(|c| c == '_' || c.is_alphabetic())
        {
            let end = tokens[i + 1].end();
            let macro_name = &s[token.start()..end];
            let (base, channel) = [
                "#TSQUERY",
                "#VECQUERY",
                "#TSRANK",
                "#VECRANK",
                "#TSHEADLINE",
            ]
            .into_iter()
            .find_map(|k| {
                macro_name
                    .strip_prefix(k)
                    .and_then(|tail| tail.strip_prefix('_'))
                    .map(|c| (k, Some(c)))
            })
            .unwrap_or((macro_name, None));
            if macro_name == "#THIS" && at(2) == "." {
                enc.put("#THIS.", token.start()..tokens[i + 2].end())?;
                i += 3;
                continue;
            }
            if macro_name == "#ENV" && at(2) == "(" {
                enc.open("#ENV", token.start()..tokens[i + 2].end())?;
                i += 3;
                continue;
            }
            if terminal(base).is_some() {
                enc.put(base, token.start()..token.start() + base.len())?;
                if let Some(channel) = channel {
                    let split = end - channel.len();
                    enc.put("_", split - 1..split)?;
                    enc.put("WORD", split..end)?;
                }
                if at(2) == "(" {
                    next_mode = Some(base);
                }
            } else {
                enc.put("#", range)?;
                enc.put("QUERY_NAME", tokens[i + 1].range())?;
            }
            i += 2;
            continue;
        }
        match word {
            "(" | "[" => {
                if word == "[" && prev.eq_ignore_ascii_case("AS") {
                    let close = tokens[i + 1..]
                        .iter()
                        .position(|t| t.as_str() == "]")
                        .ok_or_else(|| {
                            Error::Query(
                                "wrong level: missing :) (missing closing parenthesis)".into(),
                            )
                        })?
                        + i
                        + 1;
                    enc.put("QUOTED_NAME", token.start()..tokens[close].end())?;
                    i = close + 1;
                    continue;
                }
                if word == "[" && enc.sliceable && i > 0 && tokens[i - 1].end() == token.start() {
                    if let Some(codes) = slice_codes(&tokens[i..]) {
                        let begin = enc.spans.len();
                        for (code, part) in codes.iter().zip(&tokens[i..]) {
                            enc.put(code, part.range())?;
                        }
                        enc.ends[begin] = enc.spans.len() - 1;
                        // Another slice can follow this one.
                        enc.sliceable = true;
                        i += codes.len();
                        continue;
                    }
                }
                let context = next_mode.take().unwrap_or(if word == "[" {
                    if mode == "pivot" {
                        "domain"
                    } else if mode == "#TSRANK" {
                        "weights"
                    } else {
                        "native_list"
                    }
                } else {
                    "sql"
                });
                if context == "native_list" {
                    enc.stack.push((context, enc.spans.len()));
                    enc.put("SQL_TOKEN", range)?;
                } else {
                    enc.open(context, range)?;
                }
                i += 1;
                continue;
            }
            ")" | "]" => {
                let Some((closed, begin)) = enc.stack.pop() else {
                    return Err(Error::Query("list index out of range".into()));
                };
                if (word == "]") != (&s[enc.spans[begin].clone()] == "[") {
                    return Err(Error::Query(
                        "wrong level: missing :) (missing closing parenthesis)".into(),
                    ));
                }
                enc.ends[begin] = enc.spans.len();
                after_selector = matches!(closed, "@" | "@min" | "@max");
                // The aggregate consumes a collection, as after a plain path.
                if closed == "rows" {
                    relation = true;
                }
                code = if closed == "native_list" {
                    "SQL_TOKEN"
                } else {
                    word
                };
            }
            "," if mode == "native_list" => code = "SQL_TOKEN",
            "," if mode == "ordering" => {
                if starts_item(next, at(2)) {
                    enc.stack.last_mut().unwrap().0 = "aggregate";
                    code = ",";
                } else {
                    code = "TERM_COMMA";
                }
            }
            "," => {
                code = if matches!(mode, "@min" | "@max")
                    || (matches!(mode, "@" | "rows")
                        && enc.stack.last().is_some_and(|f| {
                            enc.spans[f.1 + 1..]
                                .iter()
                                .any(|r| &s[r.clone()] == "order_by")
                        })
                        && at(2) != "=")
                {
                    "TERM_COMMA"
                } else {
                    ","
                };
            }
            "$" if !next.is_empty() => code = "$",
            ":" if mode == "domain"
                || next.starts_with(|c: char| c.is_alphabetic() || c == '_') =>
            {
                code = ":"
            }
            "@" if prev == "." && matches!(next, "min" | "max") && at(2) == "(" => {
                let selector = &s[token.start()..tokens[i + 1].end()];
                enc.put(selector, token.start()..tokens[i + 1].end())?;
                next_mode = Some(selector);
                relation = false;
                i += 2;
                continue;
            }
            "@" => {
                after_selector = false;
                code = "@";
                if next == "(" {
                    if prev == "." && feeds_aggregate(&tokens[i + 1..]) {
                        code = "ROWS";
                        next_mode = Some("rows");
                    } else {
                        next_mode = Some("@");
                    }
                    relation = false;
                } else {
                    relation = true;
                }
            }
            "." if relation || after_selector || prev == ")" && next == "aggregate" => {
                if next == "order_by" && at(2) == "(" {
                    return Err(Error::Relation(
                        ".order_by() is not a relation operation. Use .aggregate(..., order_by=...)"
                            .into(),
                    ));
                }
                let combined = &s[token.start()
                    ..tokens
                        .get(i + 1)
                        .ok_or_else(|| Error::Expression(s.into()))?
                        .end()];
                if at(2) == "(" && terminal(combined).is_some() {
                    enc.put(combined, token.start()..tokens[i + 1].end())?;
                    next_mode = Some(next);
                    relation = false;
                    i += 2;
                    continue;
                }
                code = ".";
                if !after_selector && next != "@" && at(2) == "(" {
                    if terminal(next).is_none() {
                        return Err(Error::UnsupportedFeature(format!(
                            ".{next}() is not a relation operation: many_{next} is not available in this release"
                        )));
                    }
                    next_mode = Some(next);
                }
            }
            // The colon of a native interval is SQL. It is not a parameter marker.
            _ if prev == ":"
                && mode == "native_list"
                && word.starts_with(|c: char| c.is_ascii_digit()) => {}
            _ if matches!(prev, "$" | "@" | "#THIS.") || prev == ":" && mode != "domain" => {
                code = "WORD"
            }
            _ if prev == "." && after_selector => {
                code = "WORD";
                after_selector = false;
                relation = false;
            }
            _ if prev == "." && relation => {
                code = if next == "(" { word } else { "FIELD_NAME" };
                relation = false;
            }
            _ if mode == "#ENV" => code = "ENV_KEY",
            _ if mode == "domain" => {
                code = if word == "-" {
                    "-"
                } else if word.bytes().all(|c| c.is_ascii_digit()) {
                    "DIGITS"
                } else {
                    "LABEL"
                }
            }
            _ if mode == "weights" => {
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
                if !(digits(word)
                    || word
                        .split_once('.')
                        .is_some_and(|(a, b)| digits(a) && digits(b)))
                {
                    return Err(Error::Query("Expected numeric full-text weights".into()));
                }
                code = "NUMBER"
            }
            _ if mode == "#TSRANK" => {
                if !word.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(Error::Query(
                        "Expected an integer full-text normalization".into(),
                    ));
                }
                code = "DIGITS"
            }
            _ if mode == "pivot" && word.eq_ignore_ascii_case("EXTRACT") => {
                code = "EXTRACT";
                next_mode = Some("part");
            }
            _ if mode == "part" => {
                enc.put(&word.to_ascii_uppercase(), range).map_err(|_| {
                    Error::Relation("Invalid pivot dimension, domain or measures".into())
                })?;
                i += 1;
                continue;
            }
            _ if mode == "aggregate" && next == "(" && word != "=" => {
                next_mode = Some(match word.to_ascii_lowercase().as_str() {
                    // A measure takes value expressions, not scalar_call operands.
                    // DISTINCT here belongs to native SQL within the expression.
                    // AS stays a terminal, so that the parser can reject it.
                    "avg" | "sum" | "min" | "max" => "measure",
                    "to_xml" => "to_xml",
                    "to_json" => "to_json",
                    _ => word,
                });
                if word.eq_ignore_ascii_case("join") {
                    return Err(Error::Relation(
                        "join() is not an aggregate. Use sum(expression, separator)".into(),
                    ));
                }
                if terminal(&word.to_ascii_lowercase()).is_none() {
                    return Err(Error::UnsupportedFeature(format!(
                        "aggregate: {word}() is not available in this release"
                    )));
                }
                enc.put(&word.to_ascii_lowercase(), range)?;
                i += 1;
                continue;
            }
            "pivot" if mode == "aggregate" => {
                code = "pivot";
                next_mode = Some("pivot");
            }
            "order_by" if mode == "aggregate" && next == "=" => {
                enc.stack.last_mut().unwrap().0 = "ordering";
                code = "order_by";
            }
            "condition" | "order_by" | "limit" if matches!(mode, "@" | "rows") && next == "=" => {
                code = word
            }
            "=" if (matches!(mode, "@" | "rows" | "aggregate")
                && matches!(prev, "condition" | "order_by" | "limit" | "pivot")
                || mode == "ordering" && prev == "order_by")
                && !field(2) =>
            {
                code = "="
            }
            "1" if mode == "@"
                && prev == "="
                && i >= 2
                && tokens[i - 2].as_str() == "limit"
                && !field(3) =>
            {
                code = "1"
            }
            _ if mode == "rows"
                && prev == "="
                && i >= 2
                && tokens[i - 2].as_str() == "limit"
                && !field(3)
                && word.bytes().all(|c| c.is_ascii_digit()) =>
            {
                code = "DIGITS"
            }
            _ if word.starts_with(['\'', '"'])
                && !enc.stack.is_empty()
                && matches!(
                    mode,
                    "ordering" | "#TEMPLATE" | "#TSHEADLINE" | "@" | "rows"
                )
                // The right side of a comparison is a SQL literal.
                && (prev == "("
                    || prev == "," && mode != "ordering"
                    || prev == "="
                        && i >= 2
                        && matches!(tokens[i - 2].as_str(), "condition" | "order_by")
                        && !field(3))
                && matches!(next, "," | ")") =>
            {
                code = if word.starts_with('"') {
                    "QUOTED_NAME"
                } else {
                    "STRING"
                }
            }
            _ if mode == "#PERIOD"
                || mode == "#IN_RANGE"
                || mode == "#BAG"
                || mode == "#BAGCOLS" =>
            {
                code = "WORD"
            }
            _ if word.eq_ignore_ascii_case("AS")
                && matches!(
                    mode,
                    "columns"
                        | "to_json"
                        | "to_xml"
                        | "aggregate"
                        | "measure"
                        | "sum"
                        | "avg"
                        | "min"
                        | "max"
                        | "#TEMPLATE"
                ) =>
            {
                code = "AS"
            }
            _ if prev.eq_ignore_ascii_case("AS") && mode != "sql" => {
                code = if word.starts_with('"') {
                    "QUOTED_NAME"
                } else if crate::word(word) {
                    "WORD"
                } else {
                    return Err(Error::Query(format!("Invalid result alias {word}")));
                }
            }
            "*" if matches!(mode, "columns" | "to_json" | "to_xml")
                && matches!(prev, "" | "(" | ",")
                && matches!(next, "" | "," | ")") =>
            {
                code = "*"
            }
            _ if matches!(
                mode,
                "order_by" | "ordering" | "@min" | "@max" | "@" | "rows"
            ) && matches!(
                word.to_ascii_uppercase().as_str(),
                "ASC" | "DESC" | "NULLS" | "FIRST" | "LAST"
            ) =>
            {
                enc.put(&word.to_ascii_uppercase(), range)?;
                i += 1;
                continue;
            }
            _ if word.eq_ignore_ascii_case("DISTINCT")
                && prev == "("
                && matches!(mode, "sum" | "avg" | "max" | "min" | "count") =>
            {
                code = "DISTINCT"
            }
            "'" | "\"" | "`" => return Err(Error::Query("substring not found".into())),
            _ => (),
        }
        enc.put(code, range)?;
        i += 1;
    }
    if let Some(("aggregate" | "ordering" | "exists", open)) = enc.stack.first() {
        let path = s[..enc.spans[open - 1].start]
            .rsplit(',')
            .next()
            .unwrap()
            .trim();
        return Err(Error::Relation(format!(
            "{path}: missing closing parenthesis"
        )));
    }
    if enc.stack.iter().any(|(mode, _)| *mode == "#TEMPLATE") {
        return Err(Error::Query(
            "#TEMPLATE: missing closing parenthesis".into(),
        ));
    }
    if !enc.stack.is_empty() {
        return Err(Error::Query(
            "wrong level: missing :) (missing closing parenthesis)".into(),
        ));
    }
    Ok((enc.output, enc.spans, enc.ends))
}
