//! Infer the dtype of an expression before its dialect SQL is rendered.
//!
//! `parse` reads the syntax only. It does not know the model. `Inference`
//! evaluates the tree with the dtype of each reference, the value of each
//! parameter and the dialect. An expression that is not proven has no dtype.
use super::temporal_types as temporal;
use crate::sql_lexer::{dollar_end, escape_end};
use crate::Dialect;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// The authority of the dtype in a result column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Typing {
    /// A declaration or the predicate classifier supplies the dtype.
    #[default]
    Known,
    /// The model has no dtype. The dtype is the default of the declaration.
    Assumed,
    /// This module supplies the dtype. It must not change the emitted SQL.
    Inferred,
}

const MAX_DEPTH: usize = 64;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)'(?:''|[^'])*'|"(?:""|[^"])*"|`(?:``|[^`])*`|--[^\r\n]*|/\*.*?\*/|\x00formula\d+\x00|\$\w+|:\w+|(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?|\w+|::|<=>|<->|<#>|<=|>=|<>|!=|==|\|\||->>|->|//|\S"#,
    )
    .unwrap()
});

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operator {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Concatenate,
    /// `<=>`: the pgvector distance. MySQL uses it as a comparison.
    Distance,
}

#[derive(Clone, Debug, PartialEq)]
enum Expression {
    /// Valid syntax with an unproven dtype.
    Opaque,
    CurrentDate,
    CurrentTimestamp,
    Interval,
    Null,
    Text,
    Integer(String),
    Decimal,
    Exponent,
    Boolean,
    Predicate,
    /// `$name`, without the marker.
    Reference(String),
    /// `:name`, without the marker.
    Parameter(String),
    /// A formula subquery or an owner field, by position.
    Slot(usize),
    Cast(String),
    Negative(Box<Expression>),
    Binary(Operator, Box<Expression>, Box<Expression>),
    Call(String, Vec<Expression>),
    /// The results of a CASE.
    Case(Vec<Expression>),
}

fn tokens(sql: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut pos = 0;
    while let Some(m) = TOKEN.find_at(sql, pos) {
        let start = m.start();
        let end = if m.as_str().starts_with('$') {
            dollar_end(sql, start)
        } else if matches!(m.as_str(), "E" | "e") {
            escape_end(sql, start)
        } else {
            None
        };
        pos = end.unwrap_or(m.end());
        let text = &sql[start..pos];
        if !text.starts_with("--") && !text.starts_with("/*") {
            result.push(text);
        }
    }
    result
}

fn is_word(token: &str) -> bool {
    token.starts_with(|c: char| c == '_' || c.is_alphabetic()) && !is_string(token)
}

/// Quoted text, including the E prefix and the dollar quotes.
fn is_string(token: &str) -> bool {
    token.starts_with('\'')
        || (token.len() > 2 && token.ends_with('\'') && token.starts_with(['E', 'e']))
        || (token.len() > 1 && token.starts_with('$') && token.ends_with('$'))
}

/// A clause keyword cannot start an operand.
fn is_reserved(token: &str) -> bool {
    [
        "AND", "AS", "BETWEEN", "BY", "ELSE", "END", "ESCAPE", "FILTER", "FROM", "GROUP", "HAVING",
        "ILIKE", "IN", "IS", "LIKE", "LIMIT", "ON", "OR", "ORDER", "OVER", "SELECT", "THEN",
        "WHEN", "WHERE", "WITH",
    ]
    .iter()
    .any(|word| token.eq_ignore_ascii_case(word))
}

struct Parser<'s> {
    tokens: Vec<&'s str>,
    pos: usize,
    depth: usize,
    dialect: Dialect,
}

/// Read a complete expression. The result is None for syntax out of scope.
fn parse(sql: &str, dialect: Dialect) -> Option<Expression> {
    let mut parser = Parser {
        tokens: tokens(sql),
        pos: 0,
        depth: 0,
        dialect,
    };
    let expression = parser.expression()?;
    (parser.pos == parser.tokens.len()).then_some(expression)
}

impl<'s> Parser<'s> {
    fn peek(&self) -> Option<&'s str> {
        self.tokens.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<&'s str> {
        let token = self.peek()?;
        self.pos += 1;
        Some(token)
    }

    fn at(&self, offset: usize, text: &str) -> bool {
        self.tokens
            .get(self.pos + offset)
            .is_some_and(|token| token.eq_ignore_ascii_case(text))
    }

    fn accept(&mut self, text: &str) -> bool {
        let found = self.at(0, text);
        if found {
            self.pos += 1;
        }
        found
    }

    fn expect(&mut self, text: &str) -> Option<()> {
        self.accept(text).then_some(())
    }

    /// Skip the rest of a group. The opening parenthesis is already read.
    fn skip_group(&mut self) -> Option<()> {
        let mut depth = 1;
        while depth > 0 {
            match self.next()? {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => (),
            }
        }
        Some(())
    }

    fn expression(&mut self) -> Option<Expression> {
        if self.depth == MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let result = self.disjunction();
        self.depth -= 1;
        result
    }

    fn disjunction(&mut self) -> Option<Expression> {
        let mut left = self.conjunction()?;
        while self.accept("OR") {
            self.conjunction()?;
            left = Expression::Predicate;
        }
        Some(left)
    }

    fn conjunction(&mut self) -> Option<Expression> {
        let mut left = self.negation()?;
        while self.accept("AND") {
            self.negation()?;
            left = Expression::Predicate;
        }
        Some(left)
    }

    fn negation(&mut self) -> Option<Expression> {
        let mut negated = false;
        while self.accept("NOT") {
            negated = true;
        }
        let operand = self.comparison()?;
        Some(if negated {
            Expression::Predicate
        } else {
            operand
        })
    }

    fn comparison(&mut self) -> Option<Expression> {
        let mut left = self.operation()?;
        while self.predicate_suffix()? {
            left = Expression::Predicate;
        }
        Some(left)
    }

    /// Read one comparison suffix. Some(false) means that there is none.
    fn predicate_suffix(&mut self) -> Option<bool> {
        let Some(token) = self.peek() else {
            return Some(false);
        };
        if matches!(token, "=" | "==" | "<>" | "!=" | "<" | ">" | "<=" | ">=")
            || (token == "<=>" && self.dialect == Dialect::Mysql)
        {
            self.pos += 1;
            self.operation()?;
            return Some(true);
        }
        if self.accept("IS") {
            self.accept("NOT");
            if self.accept("DISTINCT") {
                self.expect("FROM")?;
            }
            self.operation()?;
            return Some(true);
        }
        let operator = usize::from(self.at(0, "NOT"));
        if self.at(operator, "IN") {
            self.pos += operator + 1;
            if self.accept("(") {
                self.skip_group()?;
            } else {
                self.operation()?;
            }
            return Some(true);
        }
        if self.at(operator, "BETWEEN") {
            self.pos += operator + 1;
            self.operation()?;
            self.expect("AND")?;
            self.operation()?;
            return Some(true);
        }
        if ["LIKE", "ILIKE", "REGEXP", "RLIKE", "GLOB"]
            .iter()
            .any(|word| self.at(operator, word))
        {
            self.pos += operator + 1;
            self.operation()?;
            if self.accept("ESCAPE") {
                self.operation()?;
            }
            return Some(true);
        }
        Some(false)
    }

    /// Operators between a comparison and an addition.
    fn operation(&mut self) -> Option<Expression> {
        let mut left = self.sum()?;
        loop {
            let operator = match self.peek() {
                Some("||") => Some(Operator::Concatenate),
                Some("<=>") if self.dialect != Dialect::Mysql => Some(Operator::Distance),
                Some("->" | "->>" | "<->" | "<#>" | "^" | "&" | "|") => None,
                _ => return Some(left),
            };
            self.pos += 1;
            let right = self.sum()?;
            left = match operator {
                Some(operator) => Expression::Binary(operator, Box::new(left), Box::new(right)),
                None => Expression::Opaque,
            };
        }
    }

    fn sum(&mut self) -> Option<Expression> {
        let mut left = self.product()?;
        loop {
            let operator = match self.peek() {
                Some("+") => Operator::Add,
                Some("-") => Operator::Subtract,
                _ => return Some(left),
            };
            self.pos += 1;
            let right = self.product()?;
            left = Expression::Binary(operator, Box::new(left), Box::new(right));
        }
    }

    fn product(&mut self) -> Option<Expression> {
        let mut left = self.concatenation()?;
        loop {
            let operator = match self.peek() {
                Some("*") => Some(Operator::Multiply),
                Some("/") => Some(Operator::Divide),
                Some("%") => Some(Operator::Modulo),
                Some("//") => None,
                _ => return Some(left),
            };
            self.pos += 1;
            let right = self.concatenation()?;
            left = match operator {
                Some(operator) => Expression::Binary(operator, Box::new(left), Box::new(right)),
                None => Expression::Opaque,
            };
        }
    }

    /// SQLite binds `||` more tightly than the arithmetic operators.
    fn concatenation(&mut self) -> Option<Expression> {
        let mut left = self.signed()?;
        while self.dialect == Dialect::Sqlite && self.accept("||") {
            let right = self.signed()?;
            left = Expression::Binary(Operator::Concatenate, Box::new(left), Box::new(right));
        }
        Some(left)
    }

    fn signed(&mut self) -> Option<Expression> {
        let mut signs = 0;
        while matches!(self.peek(), Some("+" | "-")) {
            self.pos += 1;
            signs += 1;
        }
        let operand = self.postfix()?;
        Some(if signs == 0 {
            operand
        } else {
            Expression::Negative(Box::new(operand))
        })
    }

    fn postfix(&mut self) -> Option<Expression> {
        let mut value = self.primary()?;
        loop {
            if self.accept("::") {
                value = Expression::Cast(self.type_name()?);
            } else if self.accept("COLLATE") {
                self.next()?;
                while self.accept(".") {
                    self.next()?;
                }
            } else {
                return Some(value);
            }
        }
    }

    /// The type after `::`. An array type has no dtype.
    fn type_name(&mut self) -> Option<String> {
        let mut name = self.next().filter(|t| is_word(t))?.to_ascii_lowercase();
        for (first, second) in [("double", "precision"), ("character", "varying")] {
            if name == first && self.accept(second) {
                name = format!("{first} {second}");
            }
        }
        if self.accept("(") {
            self.skip_group()?;
        }
        if matches!(name.as_str(), "time" | "timestamp") {
            let zone = ["with", "without"]
                .into_iter()
                .find(|word| self.at(0, word) && self.at(1, "TIME") && self.at(2, "ZONE"));
            if let Some(word) = zone {
                self.pos += 3;
                name = format!("{name} {word} time zone");
            }
        }
        while self.accept("[") {
            while !self.accept("]") {
                self.next()?;
            }
            name.push_str("[]");
        }
        Some(name)
    }

    fn primary(&mut self) -> Option<Expression> {
        let token = self.next()?;
        if let Some(slot) = token
            .strip_prefix("\0formula")
            .and_then(|s| s.strip_suffix('\0'))
        {
            return slot.parse().ok().map(Expression::Slot);
        }
        if is_string(token) {
            return Some(Expression::Text);
        }
        if let Some(name) = token.strip_prefix('$').filter(|name| !name.is_empty()) {
            return Some(Expression::Reference(name.to_owned()));
        }
        if let Some(name) = token.strip_prefix(':').filter(|name| crate::word(name)) {
            return Some(Expression::Parameter(name.to_owned()));
        }
        if token.starts_with(|c: char| c.is_ascii_digit())
            || (token.len() > 1 && token.starts_with('.'))
        {
            return Some(if token.contains(['e', 'E']) {
                Expression::Exponent
            } else if token.contains('.') {
                Expression::Decimal
            } else {
                Expression::Integer(token.to_owned())
            });
        }
        if token == "(" {
            if self.at(0, "SELECT") || self.at(0, "WITH") {
                self.skip_group()?;
                return Some(Expression::Opaque);
            }
            let inner = self.expression()?;
            self.expect(")")?;
            return Some(inner);
        }
        if token.starts_with(['"', '`']) && token.len() > 1 {
            self.qualified()?;
            return Some(Expression::Opaque);
        }
        if token.eq_ignore_ascii_case("CURRENT_DATE") {
            return Some(Expression::CurrentDate);
        }
        if token.eq_ignore_ascii_case("CURRENT_TIMESTAMP") {
            return Some(Expression::CurrentTimestamp);
        }
        if self.peek().is_some_and(is_string) {
            let temporal = match token.to_ascii_uppercase().as_str() {
                "DATE" => Some(Expression::Cast("date".into())),
                "TIMESTAMP" => Some(Expression::Cast("timestamp".into())),
                "INTERVAL" => Some(Expression::Interval),
                _ => None,
            };
            if temporal.is_some() {
                self.pos += 1;
                return temporal;
            }
        }
        if !is_word(token) || is_reserved(token) {
            return None;
        }
        match token.to_ascii_uppercase().as_str() {
            "NULL" => return Some(Expression::Null),
            "TRUE" | "FALSE" => return Some(Expression::Boolean),
            "CASE" => return self.case(),
            "CAST" if self.accept("(") => return self.cast(),
            "EXISTS" if self.accept("(") => {
                self.skip_group()?;
                return Some(Expression::Predicate);
            }
            _ => (),
        }
        if self.accept("(") {
            return self.call(token);
        }
        // N'text', DATE '2026-01-01' and an unquoted SQL identifier.
        if self.peek().is_some_and(is_string) {
            self.pos += 1;
        } else {
            self.qualified()?;
        }
        Some(Expression::Opaque)
    }

    fn qualified(&mut self) -> Option<()> {
        while self.accept(".") {
            self.next()?;
        }
        Some(())
    }

    fn case(&mut self) -> Option<Expression> {
        if !self.at(0, "WHEN") {
            self.expression()?;
        }
        let mut results = Vec::new();
        while self.accept("WHEN") {
            self.expression()?;
            self.expect("THEN")?;
            results.push(self.expression()?);
        }
        if self.accept("ELSE") {
            results.push(self.expression()?);
        }
        self.expect("END")?;
        (!results.is_empty()).then_some(Expression::Case(results))
    }

    fn cast(&mut self) -> Option<Expression> {
        self.expression()?;
        self.expect("AS")?;
        // Keep the words and drop the size: varchar ( 20 ) is varchar.
        let mut words = Vec::new();
        loop {
            match self.next()? {
                ")" => break,
                "(" => self.skip_group()?,
                token => words.push(token.to_ascii_lowercase()),
            }
        }
        Some(Expression::Cast(words.join(" ")))
    }

    fn call(&mut self, name: &str) -> Option<Expression> {
        let name = name.to_ascii_uppercase();
        let start = self.pos;
        // An argument with its own syntax makes the call opaque. It does not
        // make the remainder of the expression unreadable.
        let arguments = self.arguments();
        if arguments.is_none() {
            self.pos = start;
            self.skip_group()?;
        }
        if self.at(0, "FILTER") && self.at(1, "(") {
            self.pos += 2;
            self.skip_group()?;
        }
        if self.accept("OVER") {
            if self.accept("(") {
                self.skip_group()?;
            } else {
                self.next()?;
            }
        }
        Some(match arguments {
            Some(arguments) => Expression::Call(name, arguments),
            None => Expression::Opaque,
        })
    }

    fn arguments(&mut self) -> Option<Vec<Expression>> {
        if self.accept(")") {
            return Some(Vec::new());
        }
        if self.at(0, "*") && self.at(1, ")") {
            self.pos += 2;
            return Some(Vec::new());
        }
        if self.at(0, "DISTINCT") || self.at(0, "ALL") {
            self.pos += 1;
        }
        let mut result = Vec::new();
        loop {
            result.push(self.expression()?);
            if self.accept(")") {
                return Some(result);
            }
            self.expect(",")?;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum ValueType {
    Unknown,
    Null,
    /// A text literal. The context can give it another type.
    TextLiteral,
    /// A caller float. PostgreSQL drivers can bind it as float8 or numeric.
    FloatParameter,
    Duration,
    Refused(temporal::Refusal),
    Dtype(String),
}

fn known(dtype: &str) -> ValueType {
    ValueType::Dtype(dtype.to_owned())
}

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Number {
    Integer,
    Long,
    Numeric,
    Float,
}

impl Number {
    fn is_integer(self) -> bool {
        self <= Number::Long
    }

    fn dtype(self) -> ValueType {
        known(match self {
            Number::Integer => "I",
            Number::Long => "L",
            Number::Numeric => "N",
            Number::Float => "R",
        })
    }
}

impl ValueType {
    fn number(&self) -> Option<Number> {
        let dtype = match self {
            ValueType::FloatParameter => return Some(Number::Float),
            ValueType::Dtype(dtype) => dtype.as_str(),
            _ => return None,
        };
        Some(match dtype {
            "I" | "serial4" => Number::Integer,
            "L" | "serial" => Number::Long,
            "N" => Number::Numeric,
            "R" | "F" => Number::Float,
            _ => return None,
        })
    }

    fn is_text(&self) -> bool {
        match self {
            ValueType::TextLiteral => true,
            ValueType::Dtype(dtype) => matches!(dtype.as_str(), "A" | "C" | "T"),
            _ => false,
        }
    }
}

fn numbers(left: &ValueType, right: &ValueType) -> Option<(Number, Number)> {
    let pair = (left.number()?, right.number()?);
    let ambiguous = match (left, right) {
        (ValueType::FloatParameter, ValueType::Dtype(_)) => pair.1 == Number::Numeric,
        (ValueType::Dtype(_), ValueType::FloatParameter) => pair.0 == Number::Numeric,
        _ => false,
    };
    (!ambiguous).then_some(pair)
}

fn wider(left: Number, right: Number) -> Number {
    if left < right {
        right
    } else {
        left
    }
}

/// The dtype that a SQL type name gives to a CAST.
pub(super) fn cast_dtype(name: &str, dialect: Dialect) -> Option<&'static str> {
    let name = name.split('(').next()?.trim().to_ascii_lowercase();
    // SQLite applies an affinity. A temporal type name gives a number.
    if dialect == Dialect::Sqlite && (name.starts_with("time") || name.starts_with("date")) {
        return None;
    }
    Some(match name.as_str() {
        "int" | "integer" | "int4" | "smallint" | "int2" => "I",
        "bigint" | "int8" => "L",
        "signed" | "signed integer" if dialect == Dialect::Mysql => "L",
        "numeric" | "decimal" | "dec" => "N",
        "real" | "float" | "float4" | "float8" | "double" | "double precision" => "R",
        "text" | "varchar" | "char" | "character" | "character varying" | "nvarchar" | "nchar" => {
            "T"
        }
        "boolean" | "bool" if dialect != Dialect::Sqlite => "B",
        "bit" if dialect == Dialect::Mssql => "B",
        "date" => "D",
        "time" | "time without time zone" => "H",
        "timetz" | "time with time zone" => "HZ",
        "datetime" | "datetime2" | "timestamp without time zone" => "DH",
        "timestamp" if dialect != Dialect::Mssql => "DH",
        "timestamptz" | "timestamp with time zone" | "datetimeoffset" => "DHZ",
        _ => return None,
    })
}

fn parameter_type(value: &Value) -> ValueType {
    match value {
        Value::Bool(_) => known("B"),
        Value::Number(number) => match number.as_i64() {
            Some(n) if i32::try_from(n).is_ok() => known("I"),
            Some(_) => known("L"),
            None if number.is_f64() => ValueType::FloatParameter,
            None => ValueType::Unknown,
        },
        // Text can also be a date, a decimal or an identifier.
        _ => ValueType::Unknown,
    }
}

/// The value dtype of the only column of a scalar child SELECT.
pub(super) fn scalar_dtype(columns: &[super::ResultColumn]) -> Option<String> {
    match columns {
        [column] if column.typing != Typing::Assumed => column.dtype.clone(),
        _ => None,
    }
}

/// The inputs of one evaluation.
pub(super) struct Inference<'e> {
    pub dialect: Dialect,
    /// The dtype of a `$name` token.
    pub references: &'e dyn Fn(&str) -> Option<String>,
    /// The dtypes of the formula slots, in slot order.
    pub slots: &'e [Option<String>],
    pub parameters: &'e IndexMap<String, Value>,
}

impl Inference<'_> {
    /// The dtype of an expression, or None when it is not proven.
    #[cfg(test)]
    pub(super) fn infer(&self, sql: &str) -> Option<String> {
        self.checked(sql).ok().flatten()
    }

    pub(super) fn checked(&self, sql: &str) -> Result<Option<String>, crate::Error> {
        let Some(expr) = parse(sql, self.dialect) else {
            return Ok(None);
        };
        Ok(match self.evaluate(&expr) {
            ValueType::Refused(reason) => {
                return Err(crate::Error::UnsupportedFeature(format!(
                    "{:?}: {}",
                    self.dialect,
                    reason.message()
                )))
            }
            ValueType::Duration => None,
            ValueType::Dtype(dtype) => Some(dtype),
            ValueType::FloatParameter => Some("R".into()),
            ValueType::Unknown | ValueType::Null | ValueType::TextLiteral => None,
        })
    }

    fn evaluate(&self, expression: &Expression) -> ValueType {
        let declared = |dtype: Option<String>| match dtype.as_deref() {
            None => ValueType::Unknown,
            // The value of a serial column is an ordinary integer.
            Some("serial") => known("L"),
            Some("serial4") => known("I"),
            Some(dtype) => known(dtype),
        };
        match expression {
            Expression::CurrentDate => known("D"),
            Expression::CurrentTimestamp => known(
                if matches!(self.dialect, Dialect::Postgres | Dialect::DuckDb) {
                    "DHZ"
                } else {
                    "DH"
                },
            ),
            Expression::Interval => ValueType::Duration,
            Expression::Opaque => ValueType::Unknown,
            Expression::Null => ValueType::Null,
            Expression::Text => ValueType::TextLiteral,
            Expression::Boolean | Expression::Predicate => known("B"),
            Expression::Integer(text) => match text.parse::<i64>() {
                Ok(n) if i32::try_from(n).is_ok() => known("I"),
                Ok(_) => known("L"),
                Err(_) => ValueType::Unknown,
            },
            Expression::Decimal => known(if self.dialect == Dialect::Sqlite {
                "R"
            } else {
                "N"
            }),
            Expression::Exponent => known(if self.dialect == Dialect::Postgres {
                "N"
            } else {
                "R"
            }),
            Expression::Reference(name) => declared((self.references)(name)),
            Expression::Slot(index) => declared(self.slots.get(*index).cloned().flatten()),
            Expression::Parameter(name) => self
                .parameters
                .get(name)
                .map_or(ValueType::Unknown, parameter_type),
            Expression::Cast(name)
                if name.eq_ignore_ascii_case("interval")
                    && matches!(self.dialect, Dialect::Postgres | Dialect::DuckDb) =>
            {
                ValueType::Duration
            }
            Expression::Cast(name) => {
                cast_dtype(name, self.dialect).map_or(ValueType::Unknown, known)
            }
            Expression::Negative(operand) => {
                let value = self.evaluate(operand);
                if value.number().is_some() {
                    value
                } else {
                    ValueType::Unknown
                }
            }
            Expression::Binary(operator, left, right) => {
                self.binary(*operator, &self.evaluate(left), &self.evaluate(right))
            }
            Expression::Call(name, arguments) => {
                let values: Vec<_> = arguments.iter().map(|a| self.evaluate(a)).collect();
                self.call(name, &values)
            }
            Expression::Case(results) => {
                let values: Vec<_> = results.iter().map(|r| self.evaluate(r)).collect();
                self.common(&values)
            }
        }
    }

    fn binary(&self, operator: Operator, left: &ValueType, right: &ValueType) -> ValueType {
        use Dialect::{DuckDb, Mssql, Mysql, Postgres, Sqlite};
        match operator {
            Operator::Distance => {
                return if self.dialect == Postgres {
                    known("R")
                } else {
                    ValueType::Unknown
                }
            }
            Operator::Concatenate => {
                // MySQL reads || as OR in its default SQL mode.
                let native = matches!(self.dialect, Postgres | DuckDb | Sqlite);
                let scalar = |value: &ValueType| value.is_text() || value.number().is_some();
                return if native
                    && scalar(left)
                    && scalar(right)
                    && (left.is_text() || right.is_text())
                {
                    known("T")
                } else {
                    ValueType::Unknown
                };
            }
            Operator::Add if self.dialect == Mssql && left.is_text() && right.is_text() => {
                return known("T")
            }
            _ => (),
        }
        for operand in [left, right] {
            if let ValueType::Refused(reason) = operand {
                return ValueType::Refused(*reason);
            }
        }
        if matches!(operator, Operator::Add | Operator::Subtract) {
            fn operand(v: &ValueType) -> temporal::Operand<'_> {
                match v {
                    ValueType::Dtype(t) => temporal::Operand::Dtype(t),
                    ValueType::Duration => temporal::Operand::Duration,
                    _ => temporal::Operand::Unknown,
                }
            }
            let op = if operator == Operator::Add {
                temporal::Operator::Add
            } else {
                temporal::Operator::Subtract
            };
            let result = temporal::arithmetic(self.dialect, operand(left), op, operand(right));
            match result {
                temporal::Outcome::Refused(reason) => return ValueType::Refused(reason),
                temporal::Outcome::NotTemporal | temporal::Outcome::Unknown => (),
                _ => {
                    return match result.operand() {
                        temporal::Operand::Dtype(t) => known(t),
                        temporal::Operand::Duration => ValueType::Duration,
                        _ => ValueType::Unknown,
                    }
                }
            }
        }
        let Some((a, b)) = numbers(left, right) else {
            return ValueType::Unknown;
        };
        let wide = wider(a, b);
        // These two backends compute every integer operation in 64 bits.
        let integer = if matches!(self.dialect, Mysql | Sqlite) {
            Number::Long
        } else {
            wide
        };
        match operator {
            Operator::Divide if self.dialect == DuckDb => Number::Float.dtype(),
            Operator::Divide if wide.is_integer() && self.dialect == Mysql => {
                Number::Numeric.dtype()
            }
            Operator::Modulo if wide == Number::Float => ValueType::Unknown,
            // SQLite converts the operands of % to integers.
            Operator::Modulo if wide == Number::Numeric && self.dialect == Sqlite => {
                ValueType::Unknown
            }
            _ if wide.is_integer() => integer.dtype(),
            _ => wide.dtype(),
        }
    }

    fn call(&self, name: &str, arguments: &[ValueType]) -> ValueType {
        match (name, arguments) {
            // plan_count declares L on every backend.
            ("COUNT", _) => known("L"),
            ("SUM", [value]) => self.sum(value),
            ("AVG", [value]) => self.average(value),
            ("MIN" | "MAX", [value]) => self.common(std::slice::from_ref(value)),
            ("COALESCE", [_, ..]) => self.common(arguments),
            ("IFNULL", [_, _]) if !matches!(self.dialect, Dialect::Postgres | Dialect::Mssql) => {
                self.common(arguments)
            }
            ("NULLIF", [value, _]) => self.common(std::slice::from_ref(value)),
            _ => ValueType::Unknown,
        }
    }

    fn sum(&self, value: &ValueType) -> ValueType {
        let Some(number) = value.number() else {
            return ValueType::Unknown;
        };
        if !number.is_integer() {
            return value.clone();
        }
        match self.dialect {
            Dialect::Postgres if number == Number::Long => Number::Numeric.dtype(),
            Dialect::Mysql => Number::Numeric.dtype(),
            // SQL Server keeps the width of the operand.
            Dialect::Mssql => number.dtype(),
            Dialect::Postgres | Dialect::Sqlite | Dialect::DuckDb => Number::Long.dtype(),
        }
    }

    fn average(&self, value: &ValueType) -> ValueType {
        let Some(number) = value.number() else {
            return ValueType::Unknown;
        };
        match self.dialect {
            Dialect::Sqlite | Dialect::DuckDb => Number::Float.dtype(),
            // SQL Server divides integers without a fraction.
            Dialect::Mssql => number.dtype(),
            Dialect::Postgres | Dialect::Mysql if number.is_integer() => Number::Numeric.dtype(),
            Dialect::Postgres | Dialect::Mysql => number.dtype(),
        }
    }

    /// The one type of alternative values, as in COALESCE and CASE.
    fn common(&self, values: &[ValueType]) -> ValueType {
        let mut values = values.iter().filter(|value| **value != ValueType::Null);
        let Some(first) = values.next() else {
            return ValueType::Null;
        };
        // The function result is text even when all operands are literals.
        let mut result = match first {
            ValueType::TextLiteral => known("T"),
            other => other.clone(),
        };
        for value in values {
            result = if result == *value && result != ValueType::Unknown {
                result
            } else if result.is_text() && value.is_text() {
                known("T")
            } else if let Some((a, b)) = numbers(&result, value) {
                wider(a, b).dtype()
            } else {
                return ValueType::Unknown;
            };
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Dialect::{DuckDb, Mssql, Mysql, Postgres, Sqlite};

    const DIALECTS: [Dialect; 5] = [Sqlite, Postgres, DuckDb, Mysql, Mssql];

    fn infer(sql: &str, dialect: Dialect) -> Option<String> {
        let references = |name: &str| {
            Some(
                match name {
                    "units" => "I",
                    "big" => "L",
                    "price" => "N",
                    "ratio" => "R",
                    "issued" => "D",
                    "label" => "T",
                    "code" => "A",
                    "flag" => "B",
                    "key" => "serial",
                    _ => return None,
                }
                .to_owned(),
            )
        };
        let parameters = [
            ("n", serde_json::json!(2)),
            ("long", serde_json::json!(5_000_000_000_i64)),
            ("rate", serde_json::json!(1.5)),
            ("yes", serde_json::json!(true)),
            ("text", serde_json::json!("2026-01-01")),
            ("none", Value::Null),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
        Inference {
            dialect,
            references: &references,
            slots: &[Some("N".into()), None],
            parameters: &parameters,
        }
        .infer(sql)
    }

    fn check(sql: &str, expected: [Option<&str>; 5]) {
        for (dialect, dtype) in DIALECTS.into_iter().zip(expected) {
            assert_eq!(infer(sql, dialect).as_deref(), dtype, "{dialect:?}: {sql}");
        }
    }

    #[test]
    fn dtypes_common_to_all_dialects() {
        for (sql, dtype) in [
            ("$units", Some("I")),
            ("( $price )", Some("N")),
            ("$units * $price", Some("N")),
            ("$price * $ratio", Some("R")),
            ("-$price + 1", Some("N")),
            ("$price * :n", Some("N")),
            ("$ratio * :rate", Some("R")),
            (":yes", Some("B")),
            (":n", Some("I")),
            (":long", Some("L")),
            ("$units > 0", Some("B")),
            ("NOT ($units > 0 OR $label IS NULL)", Some("B")),
            ("$units NOT IN (1,2) AND $price BETWEEN 1 AND 2", Some("B")),
            ("$label LIKE 'a%' ESCAPE '!'", Some("B")),
            ("EXISTS (SELECT 1 FROM x)", Some("B")),
            ("COUNT(*)", Some("L")),
            ("count(DISTINCT $label)", Some("L")),
            ("SUM($price)", Some("N")),
            ("SUM($price * $units) / 2 > 1", Some("B")),
            ("SUM($ratio)", Some("R")),
            ("MAX($issued)", Some("D")),
            ("MIN($code)", Some("A")),
            ("MAX($key)", Some("L")),
            ("MAX($units) OVER (PARTITION BY $label)", Some("I")),
            ("COUNT(*) FILTER (WHERE $units > 1)", Some("L")),
            ("COALESCE($units, 0)", Some("I")),
            ("COALESCE(NULL, $issued)", Some("D")),
            ("COALESCE($label, '')", Some("T")),
            ("NULLIF($price, 0)", Some("N")),
            ("CASE WHEN $flag THEN $units ELSE $price END", Some("N")),
            ("CASE $units WHEN 1 THEN 'a' ELSE 'b' END", Some("T")),
            ("CAST($label AS numeric(14,2))", Some("N")),
            ("CAST(opaque($label) AS INTEGER) /* note */", Some("I")),
            ("\0formula0\0 * 2", Some("N")),
        ] {
            check(sql, [dtype; 5]);
        }
    }

    #[test]
    fn unproven_expressions_have_no_dtype() {
        for sql in [
            "NULL",
            "'text'",
            "E'it\\'s'",
            "$missing",
            "$missing + 1",
            ":none",
            ":text",
            ":absent",
            "$units * :none",
            "$price * :rate",
            "$units + NULL",
            "SUM($issued)",
            "SUM($label)",
            "COALESCE($units, $label)",
            "COALESCE($issued, '')",
            "COALESCE($units, :none)",
            "opaque($units)",
            "opaque($units) + 1",
            "CASE WHEN $flag THEN $units ELSE $issued END",
            "(SELECT 1 FROM x)",
            "\0formula1\0",
            "\"t0\".\"id\"",
            "INTERVAL '1 day'",
            "$units $units",
            "($units",
            "",
        ] {
            check(sql, [None; 5]);
        }
    }

    #[test]
    fn date_arithmetic() {
        check(
            "$issued - CURRENT_DATE",
            [None, Some("I"), Some("L"), None, None],
        );
        check("$issued + 1", [None, Some("D"), Some("D"), None, None]);
        check("CURRENT_TIMESTAMP - CURRENT_TIMESTAMP", [None; 5]);
    }

    #[test]
    fn numeric_rules_follow_the_dialect() {
        // SQLite, PostgreSQL, DuckDB, MySQL, SQL Server.
        for (sql, expected) in [
            ("$units + 1", ["L", "I", "I", "L", "I"]),
            ("$units + $big", ["L"; 5]),
            ("$units / 2", ["L", "I", "R", "N", "I"]),
            ("$price / 2", ["N", "N", "R", "N", "N"]),
            ("0.5", ["R", "N", "N", "N", "N"]),
            ("1e3", ["R", "N", "R", "R", "R"]),
            ("SUM($units)", ["L", "L", "L", "N", "I"]),
            ("SUM($big)", ["L", "N", "L", "N", "L"]),
            ("AVG($units)", ["R", "N", "R", "N", "I"]),
            ("AVG($price)", ["R", "N", "R", "N", "N"]),
        ] {
            check(sql, expected.map(Some));
        }
    }

    #[test]
    fn operators_with_dialect_meaning() {
        check(
            "$label || $units",
            [Some("T"), Some("T"), Some("T"), None, None],
        );
        check("$label + 'x'", [None, None, None, None, Some("T")]);
        check(
            "$missing <=> $missing",
            [None, Some("R"), None, Some("B"), None],
        );
        for sql in ["$label::numeric * 2", "($label::numeric(10,2)) * 2"] {
            assert_eq!(infer(sql, Postgres).as_deref(), Some("N"));
        }
        assert_eq!(infer("$label::text[]", Postgres), None);
        assert_eq!(
            infer("$issued::timestamp with time zone", Postgres).as_deref(),
            Some("DHZ")
        );
        // A JSON operator is not a comparison.
        assert_eq!(infer("$missing ->> 'key'", Postgres), None);
        assert_eq!(
            infer("$missing ->> 'key' = 'x'", Postgres).as_deref(),
            Some("B")
        );
        assert_eq!(infer("CAST($label AS date)", Sqlite), None);
    }

    #[test]
    fn excessive_nesting_is_unresolved() {
        let nested = |n: usize| format!("{}$units{}", "(".repeat(n), ")".repeat(n));
        assert_eq!(infer(&nested(20), Postgres).as_deref(), Some("I"));
        assert_eq!(infer(&nested(5000), Postgres), None);
    }
}
