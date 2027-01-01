//! Slices of text operands: `$name[0]`, `$name[-4:]`, `UPPER($name)[1:4]`.
//! The model or the SQL function gives the type of the operand. A text operand
//! becomes dialect SQL. Another operand keeps the native subscript.
use super::super::{legacy::col_to_as, projection_names::path_name, Kind as RowKind};
use super::super::{SelectContext, TableModel};
use crate::{
    asql_grammar::{parts, Kind, Node},
    Dialect, Error, Formula,
};
use regex::Regex;
use std::{ops::Range, sync::LazyLock};

/// Larger bounds have the same effect. SQLite adds a negative start to its
/// string length limit, thus a larger magnitude would return no text.
const MAX: i64 = 1_000_000_000;

/// Alias chains and virtual relations can be cyclic. The resolver reports the
/// cycle. The type is unknown after this number of steps.
const DEPTH: u8 = 32;

/// A group after one of these words is not a function argument list.
const KEYWORDS: &[&str] = &[
    "AND", "OR", "NOT", "WHEN", "THEN", "ELSE", "LIKE", "ILIKE", "BETWEEN", "IS", "DISTINCT",
    "CASE", "BY", "FROM", "ESCAPE", "REGEXP", "RLIKE", "GLOB", "TO", "WHERE", "SELECT", "ON",
    "HAVING", "USING", "COLLATE",
];
/// A group after one of these words belongs to a construct without a single
/// start in the token list.
const CONSTRUCTS: &[&str] = &[
    "OVER", "FILTER", "GROUP", "IN", "ANY", "ALL", "SOME", "EXISTS", "VALUES",
];
const TEXT_FUNCTIONS: &[&str] = &[
    "UPPER",
    "LOWER",
    "REPLACE",
    "CONCAT_WS",
    "LPAD",
    "RPAD",
    "INITCAP",
    "TO_CHAR",
    "GROUP_CONCAT",
    "LISTAGG",
    "TRANSLATE",
    "FORMAT",
    "REGEXP_REPLACE",
    "SPLIT_PART",
    "ARRAY_TO_STRING",
    "QUOTE_LITERAL",
    "QUOTE_IDENT",
    "MD5",
    "STRFTIME",
    "DATE_FORMAT",
    "SUBSTRING_INDEX",
    "UNACCENT",
    "STUFF",
    "REPLICATE",
    "SPACE",
    "PRINTF",
];
/// These functions also accept bytes or lists.
const POLYMORPHIC_FUNCTIONS: &[&str] = &[
    "SUBSTR",
    "SUBSTRING",
    "LEFT",
    "RIGHT",
    "TRIM",
    "LTRIM",
    "RTRIM",
    "BTRIM",
    "OVERLAY",
    "REVERSE",
    "REPEAT",
    "STRING_AGG",
    "CONCAT",
];
const LIST_FUNCTIONS: &[&str] = &[
    "ARRAY",
    "LIST",
    "STRING_TO_ARRAY",
    "STRING_SPLIT",
    "STR_SPLIT",
    "REGEXP_MATCH",
    "REGEXP_MATCHES",
    "REGEXP_SPLIT_TO_ARRAY",
    "REGEXP_EXTRACT_ALL",
    "TO_JSON",
    "TO_JSONB",
    "JSON_BUILD_ARRAY",
    "JSONB_BUILD_ARRAY",
    "MAP",
    "STRUCT_PACK",
];

static VOLATILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:random|rand|randomblob|newid|uuid|gen_random_uuid|uuid_generate_v\d|nextval|clock_timestamp)\s*\(").unwrap()
});

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Type {
    Text,
    Other,
    Unknown,
}

fn dtype(code: &str) -> Type {
    if matches!(code, "A" | "C" | "T") {
        Type::Text
    } else {
        Type::Other
    }
}

/// Node positions of one operand and of the slices that follow it.
pub(super) struct Operand {
    pub base: Range<usize>,
    pub end: usize,
}

enum Base {
    Operand(usize),
    /// The bracket follows a type name: `$tags::varchar(10)[3]`.
    TypeName,
    Construct,
}

fn unsupported(dialect: Dialect, clause: &str, text: &str, reason: &str) -> Error {
    let name = match dialect {
        Dialect::Postgres => "PostgreSQL",
        Dialect::Sqlite => "SQLite",
        Dialect::Mysql => "MySQL",
        Dialect::DuckDb => "DuckDB",
        Dialect::Mssql => "SQL Server",
    };
    Error::UnsupportedFeature(format!("{name} {clause}: {text}: {reason}"))
}

fn comment(text: &str) -> bool {
    text.starts_with("--") || text.starts_with("/*")
}

fn previous(s: &str, nodes: &[Node], index: usize) -> Option<usize> {
    (0..index).rev().find(|i| !comment(nodes[*i].text(s)))
}

fn upper(s: &str, node: &Node) -> String {
    node.text(s).to_ascii_uppercase()
}

fn type_position(s: &str, nodes: &[Node], mut index: usize) -> bool {
    while let Some(before) = previous(s, nodes, index) {
        match upper(s, &nodes[before]).as_str() {
            "::" | "AS" => return true,
            // The type name can have more than one word.
            "CHARACTER" | "CHAR" | "NATIONAL" | "BIT" => index = before,
            _ => return false,
        }
    }
    false
}

/// Find the first node of the operand that ends at `last`.
fn base(s: &str, nodes: &[Node], last: usize) -> Base {
    let node = &nodes[last];
    match node.kind {
        // The selector and the dot precede the result.
        Kind::ChoiceResult => Base::Operand(last - 2),
        Kind::Quoted
            if last > 0
                && nodes[last - 1].kind == Kind::Word
                && nodes[last - 1].span.end == node.span.start =>
        {
            Base::Operand(last - 1)
        }
        Kind::Group => {
            let Some(mut start) = previous(s, nodes, last) else {
                return Base::Operand(last);
            };
            let word = upper(s, &nodes[start]);
            if nodes[start].kind != Kind::Word && !word.starts_with(['"', '`'])
                || KEYWORDS.contains(&word.as_str())
            {
                return Base::Operand(last);
            }
            if CONSTRUCTS.contains(&word.as_str()) {
                return Base::Construct;
            }
            if type_position(s, nodes, start) {
                return Base::TypeName;
            }
            while let Some(owner) = previous(s, nodes, start)
                .filter(|dot| nodes[*dot].text(s) == ".")
                .and_then(|dot| previous(s, nodes, dot))
            {
                start = owner;
            }
            Base::Operand(start)
        }
        _ => Base::Operand(last),
    }
}

fn whole(s: &str, nodes: &[Node]) -> bool {
    !nodes.is_empty() && matches!(base(s, nodes, nodes.len() - 1), Base::Operand(0))
}

impl SelectContext<'_> {
    pub(super) fn slice_operands(
        &self,
        s: &str,
        nodes: &[Node],
        clause: &str,
    ) -> Result<Vec<Operand>, Error> {
        let mut result = Vec::new();
        let mut i = 0;
        while i < nodes.len() {
            if nodes[i].kind != Kind::Slice {
                i += 1;
                continue;
            }
            let first = i;
            while i < nodes.len() && nodes[i].kind == Kind::Slice {
                i += 1;
            }
            let text = || &s[nodes[first - 1].span.start..nodes[i - 1].span.end];
            match base(s, nodes, first - 1) {
                Base::Operand(start) => result.push(Operand {
                    base: start..first,
                    end: i,
                }),
                Base::TypeName => {
                    if nodes[first..i].iter().any(|n| n.text(s).contains(':')) {
                        return Err(unsupported(
                            self.table.dialect,
                            clause,
                            text(),
                            "put the cast in parentheses before a slice",
                        ));
                    }
                }
                Base::Construct => {
                    return Err(unsupported(
                        self.table.dialect,
                        clause,
                        text(),
                        "put the operand in parentheses before a slice",
                    ))
                }
            }
        }
        Ok(result)
    }

    /// Reject the brackets that cannot be a slice of a text operand. All
    /// other native subscripts, array types and quoted identifiers are valid.
    pub(super) fn check_brackets(
        &self,
        s: &str,
        nodes: &[Node],
        index: usize,
        model: &TableModel,
        formula: bool,
        clause: &str,
    ) -> Result<(), Error> {
        let list = &nodes[index];
        let content = list.args(s);
        let Some(mut last) = previous(s, nodes, index) else {
            return Ok(());
        };
        let adjacent = nodes[last].span.end == list.span.start;
        let bounds = !content.is_empty()
            && content
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_whitespace() || matches!(c, ':' | '-'));
        if nodes[last].kind == Kind::List || !adjacent && !bounds {
            return Ok(());
        }
        let fail = |last: usize, reason: &str| {
            Err(unsupported(
                self.table.dialect,
                clause,
                &s[nodes[last].span.start..list.span.end],
                reason,
            ))
        };
        while nodes[last].kind == Kind::Slice {
            last -= 1;
        }
        let start = match base(s, nodes, last) {
            Base::Operand(_) if nodes[last].kind == Kind::Word && type_position(s, nodes, last) => {
                None
            }
            Base::Operand(start) => Some(start),
            Base::TypeName => None,
            Base::Construct => return Ok(()),
        };
        let Some(start) = start else {
            if bounds && content.contains(':') {
                return fail(last, "put the cast in parentheses before a slice");
            }
            return Ok(());
        };
        if self.text_type(s, &nodes[start..=last], model, formula) != Type::Text {
            return Ok(());
        }
        fail(
            start,
            if bounds && content.matches(':').count() > 1 {
                "a slice of text has no step"
            } else if bounds && !adjacent {
                "write the slice immediately after its operand"
            } else {
                "a slice of text accepts only integer literals"
            },
        )
    }

    pub(super) fn text_type(
        &self,
        s: &str,
        mut nodes: &[Node],
        model: &TableModel,
        formula: bool,
    ) -> Type {
        let text = |n: &Node| n.text(s);
        while let [first, rest @ ..] = nodes {
            if !comment(text(first)) && !matches!(upper(s, first).as_str(), "DISTINCT" | "ALL") {
                break;
            }
            nodes = rest;
        }
        while let [rest @ .., last] = nodes {
            if !comment(text(last)) {
                break;
            }
            nodes = rest;
        }
        let Some(last) = nodes.last() else {
            return Type::Unknown;
        };

        // The lexer returns each character of an operator separately.
        let mut operands = Vec::new();
        let (mut start, mut i) = (0, 0);
        while i < nodes.len() {
            let width = match self.table.dialect {
                // `||` is a logical operator with the default SQL mode.
                Dialect::Mysql => 0,
                Dialect::Mssql => usize::from(text(&nodes[i]) == "+"),
                _ if text(&nodes[i]) == "|" && nodes.get(i + 1).is_some_and(|n| text(n) == "|") => {
                    2
                }
                _ => 0,
            };
            if width == 0 {
                i += 1;
            } else {
                operands.push(&nodes[start..i]);
                i += width;
                start = i;
            }
        }
        if !operands.is_empty() {
            operands.push(&nodes[start..]);
            let all = operands
                .iter()
                .all(|part| self.text_type(s, part, model, formula) == Type::Text);
            return if all { Type::Text } else { Type::Unknown };
        }

        if let Some(cast) = nodes.iter().position(|n| text(n) == "::") {
            let types = &nodes[cast + 1..];
            let plain = types.iter().all(|n| {
                text(n) == "::"
                    || matches!(n.kind, Kind::Group | Kind::List | Kind::Slice)
                    || n.kind == Kind::Word && !KEYWORDS.contains(&upper(s, n).as_str())
            });
            if !plain || !whole(s, &nodes[..cast]) {
                return Type::Unknown;
            }
            let target = types
                .iter()
                .rposition(|n| text(n) == "::")
                .map_or(types, |i| &types[i + 1..]);
            return self.type_name(s, target);
        }

        if last.kind == Kind::Slice {
            let end = nodes.iter().position(|n| n.kind == Kind::Slice).unwrap();
            let value = &nodes[..end];
            return if whole(s, value) && self.text_type(s, value, model, formula) == Type::Text {
                Type::Text
            } else {
                Type::Unknown
            };
        }
        if last.kind == Kind::List {
            let list = match nodes {
                [_] => true,
                [word, _] => upper(s, word) == "ARRAY",
                _ => false,
            };
            return if list { Type::Other } else { Type::Unknown };
        }
        if !whole(s, nodes) {
            return Type::Unknown;
        }

        let literal = last.text(s);
        match (last.kind, nodes) {
            (Kind::Reference | Kind::Related, [_]) => self.field_type(model, literal, DEPTH),
            (Kind::Template, [_]) => Type::Text,
            (Kind::Quoted, [_]) if literal.starts_with('\'') => Type::Text,
            (Kind::Quoted, [prefix, _]) if literal.starts_with('\'') && upper(s, prefix) == "N" => {
                Type::Text
            }
            (Kind::Word, [_]) if literal.ends_with('\'') => Type::Text,
            (Kind::Native, [_]) if literal.len() > 1 && literal.starts_with('$') => Type::Text,
            (Kind::Owner, [_]) if formula && last.owner_sql.is_none() => literal
                .strip_prefix("#THIS.")
                .map_or(Type::Unknown, |path| self.field_type(model, path, DEPTH)),
            (Kind::Group, [_]) => {
                if last.children.iter().any(|n| n.kind == Kind::Comma) {
                    Type::Unknown
                } else {
                    self.text_type(s, &last.children, model, formula)
                }
            }
            (Kind::Group, _) => self.function_type(s, nodes, model, formula),
            (Kind::Scalar, [_]) => self.scalar_type(s, last, model),
            (Kind::ChoiceResult, [choice, _, _]) => {
                let target = choice
                    .head(s)
                    .ok()
                    .and_then(|(path, _)| self.path_model(model, Some(path), DEPTH));
                match (target, last.children.as_slice()) {
                    (None, _) => Type::Unknown,
                    (Some(target), [n]) if n.kind == Kind::Word => {
                        self.field_type(target, n.text(s), DEPTH)
                    }
                    (Some(target), result) => self.text_type(s, result, target, false),
                }
            }
            _ => Type::Unknown,
        }
    }

    fn scalar_type(&self, s: &str, scalar: &Node, model: &TableModel) -> Type {
        let Ok((path, operation)) = scalar.head(s) else {
            return Type::Unknown;
        };
        if !matches!(operation, "min" | "max") {
            return Type::Other;
        }
        let operand = scalar
            .children
            .last()
            .and_then(|call| call.children.last())
            .and_then(|group| group.children.first());
        let (Some(operand), Some(target)) = (operand, self.path_model(model, Some(path), DEPTH))
        else {
            return Type::Unknown;
        };
        let value = match operand.children.as_slice() {
            [flag, rest @ ..] if flag.kind == Kind::Distinct => rest,
            nodes => nodes,
        };
        match value {
            // A bare name is a column of the target table.
            [n] if n.kind == Kind::Word && crate::symbol(n.text(s)) => {
                self.field_type(target, n.text(s), DEPTH)
            }
            nodes => self.text_type(s, nodes, target, false),
        }
    }

    fn function_type(&self, s: &str, nodes: &[Node], model: &TableModel, formula: bool) -> Type {
        // The last node has the arguments. A qualified function is unknown.
        let (Some(name), Some(group)) = (nodes.first(), nodes.last()) else {
            return Type::Unknown;
        };
        if nodes[1..].iter().any(|n| n.text(s) == ".") {
            return Type::Unknown;
        }
        let name = upper(s, name);
        let args: Vec<_> = parts(&group.children).collect();
        let types = |args: &[&[Node]]| -> Vec<Type> {
            args.iter()
                .filter(|a| !matches!(a, [n] if upper(s, n) == "NULL"))
                .map(|a| self.text_type(s, a, model, formula))
                .collect()
        };
        let common = |types: Vec<Type>| {
            if types.is_empty() || types.contains(&Type::Unknown) {
                Type::Unknown
            } else if types.iter().all(|t| *t == types[0]) {
                types[0]
            } else {
                Type::Unknown
            }
        };
        match name.as_str() {
            "CAST" | "TRY_CAST" => group
                .children
                .iter()
                .rposition(|n| upper(s, n) == "AS")
                .map_or(Type::Unknown, |i| {
                    self.type_name(s, &group.children[i + 1..])
                }),
            "CONVERT" | "TRY_CONVERT" if self.table.dialect == Dialect::Mssql => {
                self.type_name(s, args[0])
            }
            "COALESCE" | "IFNULL" | "ISNULL" | "NVL" | "GREATEST" | "LEAST" => common(types(&args)),
            "IF" | "IIF" => common(types(&args[1..])),
            "NULLIF" | "MIN" | "MAX" | "ANY_VALUE" => common(types(&args[..1])),
            name if TEXT_FUNCTIONS.contains(&name) => Type::Text,
            name if POLYMORPHIC_FUNCTIONS.contains(&name) => {
                let used = if name == "CONCAT" { args.len() } else { 1 };
                if types(&args[..used]).contains(&Type::Other) {
                    Type::Unknown
                } else {
                    Type::Text
                }
            }
            name if LIST_FUNCTIONS.contains(&name)
                || name.starts_with("ARRAY_")
                || name.starts_with("LIST_") =>
            {
                Type::Other
            }
            _ => Type::Unknown,
        }
    }

    fn type_name(&self, s: &str, nodes: &[Node]) -> Type {
        if nodes
            .iter()
            .any(|n| matches!(n.kind, Kind::List | Kind::Slice))
        {
            return Type::Other;
        }
        match nodes.first().map(|n| upper(s, n)).as_deref() {
            Some(
                "TEXT" | "VARCHAR" | "CHAR" | "CHARACTER" | "BPCHAR" | "NVARCHAR" | "NCHAR"
                | "NATIONAL" | "CLOB" | "CITEXT",
            ) => Type::Text,
            // The name STRING gives a numeric affinity in SQLite.
            Some("STRING") if self.table.dialect == Dialect::DuckDb => Type::Text,
            Some("JSON" | "JSONB" | "MAP" | "STRUCT") => Type::Other,
            _ => Type::Unknown,
        }
    }

    fn field_type(&self, model: &TableModel, path: &str, depth: u8) -> Type {
        let path = path.trim().trim_start_matches('$');
        let (steps, name) = path
            .rsplit_once('.')
            .map_or((None, path), |(steps, name)| (Some(steps), name.trim()));
        if let RowKind::Derived(derived) = self.kind {
            if std::ptr::eq(model, self.root) {
                if let Some(column) = derived.exposed(path) {
                    return column.dtype.as_deref().map_or(Type::Unknown, dtype);
                }
                if steps.is_none() {
                    return Type::Unknown;
                }
            }
        }
        let Some(model) = self.path_model(model, steps, depth) else {
            return Type::Unknown;
        };
        if let Some(code) = model
            .dtypes
            .get(name)
            .or_else(|| model.virtual_dtypes.get(name))
        {
            return dtype(code);
        }
        match model.formulas.get(name) {
            Some(Formula::Alias(target)) if depth > 0 => self.field_type(model, target, depth - 1),
            _ => Type::Unknown,
        }
    }

    /// Follow a relation path only to read declared types. The resolver still
    /// creates the joins and reports the invalid paths.
    pub(super) fn path_model<'m>(
        &'m self,
        mut model: &'m TableModel,
        path: Option<&str>,
        depth: u8,
    ) -> Option<&'m TableModel> {
        let mut steps = path
            .into_iter()
            .flat_map(|path| path.split('.'))
            .map(|step| step.trim().trim_start_matches('@'));
        if let RowKind::Derived(derived) = self.kind {
            if std::ptr::eq(model, self.root) {
                let relation = derived.relation(self.table, steps.next()?).ok()?;
                model = self.table.relation_target(&relation.target).ok()?;
            }
        }
        for step in steps {
            if self.table.relations.contains(&model.fullname, step) {
                let edge = self.table.relations.lookup(&model.fullname, step).ok()?;
                model = self.table.relation_target(&edge.target.table).ok()?;
                continue;
            }
            let relation = model.virtual_relations.get(step)?;
            if relation.query.is_some() || depth == 0 {
                return None;
            }
            model = match (&relation.table, &relation.relation) {
                (Some(table), _) => self.table.relation_target(table).ok()?,
                (None, Some(path)) => self.path_model(model, Some(path), depth - 1)?,
                (None, None) => return None,
            };
        }
        Some(model)
    }

    /// Render the slices over an operand that is already lowered.
    pub(super) fn slice_sql(
        &self,
        s: &str,
        value: &str,
        slices: &[Node],
        value_type: Type,
        clause: &str,
    ) -> Result<String, Error> {
        let dialect = self.table.dialect;
        let fail = |reason: &str| {
            let end = slices[slices.len() - 1].span.end;
            let text = format!("{value}{}", &s[slices[0].span.start..end]);
            Err(unsupported(dialect, clause, &text, reason))
        };
        match (value_type, dialect) {
            (Type::Text, _) => {
                let sql = render(dialect, value, slices, s)?;
                if VOLATILE.is_match(value) && sql.matches(value).count() > 1 {
                    return fail("this slice reads a volatile operand more than once");
                }
                Ok(sql)
            }
            // PostgreSQL rejects a subscript on text. The result cannot be a
            // silent one-based text slice.
            (_, Dialect::Postgres) | (Type::Other, Dialect::DuckDb) => {
                let mut sql = value.to_owned();
                for slice in slices {
                    // The escape prevents a named parameter after the colon.
                    sql.push_str(&slice.text(s).replace(':', r"\:"));
                }
                Ok(sql)
            }
            (Type::Other, _) => fail("this backend has no subscript for a value that is not text"),
            (Type::Unknown, _) => fail(
                "the type of the operand is not known. Use CAST to a text type, or a space before a native subscript",
            ),
        }
    }

    /// Name an unaliased projection from its source. The generated SQL would
    /// give a different name for each dialect.
    pub(super) fn slice_name(&self, s: &str, term: &[Node]) -> Result<Option<String>, Error> {
        fn sliced(nodes: &[Node]) -> bool {
            nodes.iter().any(|n| {
                n.kind == Kind::Slice
                    || matches!(n.kind, Kind::Group | Kind::List | Kind::Template)
                        && sliced(&n.children)
            })
        }
        if matches!(self.kind, RowKind::Child)
            || term.iter().any(|n| n.kind == Kind::Alias)
            || !sliced(term)
        {
            return Ok(None);
        }
        let name = match term {
            [field, slices @ ..]
                if field.kind == Kind::Reference
                    && slices.iter().all(|n| n.kind == Kind::Slice) =>
            {
                let mut name = path_name(field.text(s).trim_start_matches('$'));
                for slice in slices {
                    let bounds: String = slice
                        .text(s)
                        .trim_matches(['[', ']'])
                        .split_whitespace()
                        .collect();
                    name += &format!("_{}", bounds.replace('-', "m").replace(':', "_"));
                }
                name
            }
            _ => col_to_as(crate::asql_grammar::fragment(s, term)),
        };
        if name.len() > 63 {
            return Err(Error::Query(format!(
                "Generated column name '{name}' is too long. Use an explicit AS alias"
            )));
        }
        Ok(Some(name))
    }
}

/// Text operations with the same result in each dialect. Offsets are counts
/// of Unicode code points.
struct TextSql(Dialect);

impl TextSql {
    fn operand(&self, value: &str) -> String {
        match self.0 {
            // This collation counts a supplementary character as one.
            Dialect::Mssql => {
                format!("(CAST({value} AS nvarchar(max)) COLLATE Latin1_General_100_CI_AS_SC)")
            }
            _ => value.to_owned(),
        }
    }
    fn result(&self, value: String) -> String {
        match self.0 {
            Dialect::Mssql => format!("({value} COLLATE DATABASE_DEFAULT)"),
            _ => value,
        }
    }
    fn length(&self, v: &str) -> String {
        match self.0 {
            Dialect::Mysql => format!("CHAR_LENGTH({v})"),
            // LEN ignores trailing spaces.
            Dialect::Mssql => format!("(LEN({v} + N'.') - 1)"),
            _ => format!("length({v})"),
        }
    }
    /// The text from a one-based start.
    fn rest(&self, v: &str, start: &str) -> String {
        match self.0 {
            Dialect::Mysql => format!("SUBSTRING({v}, {start})"),
            Dialect::Mssql => format!("SUBSTRING({v}, {start}, 2147483647)"),
            _ => format!("substr({v}, {start})"),
        }
    }
    fn part(&self, v: &str, start: i64, count: i64) -> String {
        let start = start + 1;
        match self.0 {
            Dialect::Mysql | Dialect::Mssql => format!("SUBSTRING({v}, {start}, {count})"),
            _ => format!("substr({v}, {start}, {count})"),
        }
    }
    fn head(&self, v: &str, count: &str) -> String {
        match self.0 {
            Dialect::Mysql => format!("LEFT({v}, {count})"),
            Dialect::Mssql => format!("SUBSTRING({v}, 1, {count})"),
            Dialect::Sqlite => format!("substr({v}, 1, {count})"),
            Dialect::Postgres | Dialect::DuckDb => format!("left({v}, {count})"),
        }
    }
    /// The last code points. The count is positive.
    fn tail(&self, v: &str, count: i64) -> String {
        match self.0 {
            Dialect::Mysql | Dialect::Mssql => format!("RIGHT({v}, {count})"),
            Dialect::Sqlite => format!("substr({v}, -{count})"),
            Dialect::Postgres | Dialect::DuckDb => format!("right({v}, {count})"),
        }
    }
    /// The text without its last code points. The count is positive.
    fn drop_tail(&self, v: &str, count: i64) -> String {
        if matches!(self.0, Dialect::Postgres | Dialect::DuckDb) {
            return format!("left({v}, -{count})");
        }
        let length = self.length(v);
        self.head(
            v,
            &format!("CASE WHEN {length} > {count} THEN {length} - {count} ELSE 0 END"),
        )
    }

    /// An index out of range gives NULL, not an empty string.
    fn index(&self, v: &str, index: i64) -> String {
        let length = self.length(v);
        if index >= 0 {
            let value = self.part(v, index, 1);
            return format!("(CASE WHEN {length} > {index} THEN {value} END)");
        }
        let count = -index;
        let tail = self.tail(v, count);
        let value = if count == 1 {
            tail
        } else {
            self.head(&tail, "1")
        };
        format!("(CASE WHEN {length} >= {count} THEN {value} END)")
    }

    fn interval(&self, v: &str, start: i64, stop: Option<i64>) -> String {
        // An empty result keeps a NULL operand as NULL.
        let empty = || self.head(v, "0");
        match (start, stop) {
            (0.., None) => self.rest(v, &(start + 1).to_string()),
            (_, None) => self.tail(v, -start),
            (0.., Some(stop @ 0..)) if stop <= start => empty(),
            (0, Some(stop @ 0..)) => self.head(v, &stop.to_string()),
            (0.., Some(stop @ 0..)) => self.part(v, start, stop - start),
            (0, Some(stop)) => self.drop_tail(v, -stop),
            (0.., Some(stop)) => self.rest(&self.drop_tail(v, -stop), &(start + 1).to_string()),
            (_, Some(0)) => empty(),
            (_, Some(stop @ 1..)) => {
                let length = self.length(v);
                let count = -start;
                self.rest(
                    &self.head(v, &stop.to_string()),
                    &format!("CASE WHEN {length} > {count} THEN {length} - {count} + 1 ELSE 1 END"),
                )
            }
            (_, Some(stop)) if stop <= start => empty(),
            (_, Some(stop)) => self.tail(&self.drop_tail(v, -stop), stop - start),
        }
    }
}

fn bound(s: &str, node: &Node) -> i64 {
    let text: String = node.text(s).split_whitespace().collect();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(digits) => (-1, digits),
        None => (1, text.as_str()),
    };
    // The grammar accepts only digits. A parse error is an overflow.
    sign * digits.parse::<i64>().map_or(MAX, |n| n.min(MAX))
}

fn render(dialect: Dialect, value: &str, slices: &[Node], s: &str) -> Result<String, Error> {
    let sql = TextSql(dialect);
    let mut text = sql.operand(value);
    for slice in slices {
        let invalid = || Error::Expression(slice.text(s).into());
        let [list] = slice.children.as_slice() else {
            return Err(invalid());
        };
        let [bounds] = list.children.as_slice() else {
            return Err(invalid());
        };
        text = if bounds.kind == Kind::Integer {
            sql.index(&text, bound(s, bounds))
        } else {
            let (start, stop) = match bounds.children.as_slice() {
                [_] => (None, None),
                [start, _, stop] => (Some(start), Some(stop)),
                [start, _] if start.kind == Kind::Integer => (Some(start), None),
                [_, stop] => (None, Some(stop)),
                _ => return Err(invalid()),
            };
            sql.interval(
                &text,
                start.map_or(0, |n| bound(s, n)),
                stop.map(|n| bound(s, n)),
            )
        };
    }
    Ok(sql.result(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIALECTS: [Dialect; 5] = [
        Dialect::Postgres,
        Dialect::DuckDb,
        Dialect::Sqlite,
        Dialect::Mysql,
        Dialect::Mssql,
    ];

    fn sql(dialect: Dialect, slice: &str) -> String {
        let source = format!("$x{slice}");
        let clause = crate::asql_grammar::parse(&source, "where").unwrap();
        render(dialect, "x", &clause.children[1..], &source).unwrap()
    }

    #[test]
    fn dialect_functions() {
        for (slice, expected) in [
            (
                "[:3]",
                ["left(x, 3)", "left(x, 3)", "substr(x, 1, 3)", "LEFT(x, 3)"],
            ),
            (
                "[2:]",
                [
                    "substr(x, 3)",
                    "substr(x, 3)",
                    "substr(x, 3)",
                    "SUBSTRING(x, 3)",
                ],
            ),
            (
                "[-4:]",
                ["right(x, 4)", "right(x, 4)", "substr(x, -4)", "RIGHT(x, 4)"],
            ),
            (
                "[1:4]",
                [
                    "substr(x, 2, 3)",
                    "substr(x, 2, 3)",
                    "substr(x, 2, 3)",
                    "SUBSTRING(x, 2, 3)",
                ],
            ),
            (
                "[0]",
                [
                    "(CASE WHEN length(x) > 0 THEN substr(x, 1, 1) END)",
                    "(CASE WHEN length(x) > 0 THEN substr(x, 1, 1) END)",
                    "(CASE WHEN length(x) > 0 THEN substr(x, 1, 1) END)",
                    "(CASE WHEN CHAR_LENGTH(x) > 0 THEN SUBSTRING(x, 1, 1) END)",
                ],
            ),
        ] {
            for (dialect, expected) in DIALECTS.into_iter().zip(expected) {
                assert_eq!(sql(dialect, slice), expected, "{dialect:?} {slice}");
            }
        }
        assert_eq!(
            sql(Dialect::Mssql, "[:3]"),
            "(SUBSTRING((CAST(x AS nvarchar(max)) COLLATE Latin1_General_100_CI_AS_SC), 1, 3) COLLATE DATABASE_DEFAULT)"
        );
    }

    #[test]
    fn empty_and_large_bounds() {
        for slice in ["[3:3]", "[3:1]", "[-2:-2]", "[-2:-5]", "[-2:0]", "[:0]"] {
            assert_eq!(sql(Dialect::Postgres, slice), "left(x, 0)", "{slice}");
        }
        assert_eq!(sql(Dialect::Postgres, "[-0:]"), "substr(x, 1)");
        assert_eq!(
            sql(Dialect::Sqlite, "[-99999999999999999999:]"),
            "substr(x, -1000000000)"
        );
    }
}
