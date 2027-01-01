//! The English sentences of a description. This module makes no analysis.
use super::meaning::*;
use super::QueryDescription;

pub(super) fn describe(
    reading: &Reading,
    definitions: &[Definition],
    issues: &[Issue],
) -> QueryDescription {
    let mut page = Page::default();
    page.reading(reading);
    let known = definitions.iter().filter_map(|definition| {
        let text = value(definition.value.as_ref()?);
        Some(format!(
            "- {} of the {} record: {text}",
            definition.name, definition.owner
        ))
    });
    let known: Vec<_> = known.collect();
    if !known.is_empty() {
        page.line("Definitions of the computed columns:");
        page.lines.extend(known);
    }
    QueryDescription {
        text: page.lines.join("\n"),
        complete: issues.is_empty(),
        diagnostics: issues.iter().map(diagnostic).collect(),
    }
}

fn diagnostic(issue: &Issue) -> String {
    match issue {
        Issue::Fragment(sql) => format!("No explanation for the SQL fragment: {sql}"),
        Issue::Function(name) => format!("No explanation for the function {name}"),
        Issue::JoinCondition(name) => {
            format!("No explanation for the join condition of the relation @{name}")
        }
        Issue::Definition(name) => {
            format!("No explanation for the definition of the computed column {name}")
        }
        Issue::Catalog(table) => {
            format!("No explanation for the search catalog filter of {table}")
        }
        Issue::Stored => "No explanation for the query that produced the stored rows".into(),
    }
}

#[derive(Default)]
struct Page {
    lines: Vec<String>,
    depth: usize,
}

impl Page {
    fn line(&mut self, text: &str) {
        self.lines
            .push(format!("{}{text}", "  ".repeat(self.depth)));
    }

    fn inner(&mut self, reading: &Reading) {
        self.depth += 1;
        self.reading(reading);
        self.depth -= 1;
    }

    // Bound values can differ even when the visible description is identical.
    fn repeated_union(&mut self, reading: &Reading) -> bool {
        let mut branches = Vec::new();
        let mut tail = reading;
        while let Reading::Set {
            operator: "UNION ALL",
            left,
            right,
        } = tail
        {
            if !matches!(right.as_ref(), Reading::Select(_)) {
                return false;
            }
            branches.push(right.as_ref());
            tail = left;
        }
        if branches.len() < 2 || !matches!(tail, Reading::Select(_)) {
            return false;
        }
        let render = |part: &Reading| {
            let mut page = Page::default();
            page.reading(part);
            page.lines
        };
        let first = render(tail);
        if branches.iter().any(|part| render(part) != first) {
            return false;
        }
        self.line(&format!("Combine all rows from {} queries, keeping duplicates. Each has the following description. Parameter values may differ by query.",branches.len()+1));
        self.inner(tail);
        true
    }

    fn reading(&mut self, reading: &Reading) {
        match reading {
            Reading::Select(select) => self.select(select),
            Reading::Set {
                operator,
                left,
                right,
            } => {
                if *operator == "UNION ALL" && self.repeated_union(reading) {
                    return;
                }
                self.line(match *operator {
                    "UNION" => {
                        "The result contains the rows of the first query and of the second query, \
                         without duplicate rows."
                    }
                    "UNION ALL" => {
                        "The result contains all the rows of the first query and of the second \
                         query, with duplicate rows."
                    }
                    "INTERSECT" => {
                        "The result contains the rows that both queries return, without \
                         duplicate rows."
                    }
                    "EXCEPT" => {
                        "The result contains the rows of the first query that the second query \
                         does not return, without duplicate rows."
                    }
                    _ => {
                        "The result merges the records of two searches by primary key. The score \
                         of a record is the sum of 1/(60 + position) over the searches that \
                         return it."
                    }
                });
                self.line("First query:");
                self.inner(left);
                self.line("Second query:");
                self.inner(right);
            }
            Reading::Shared { name, rows: None } => {
                self.line(&format!(
                    "The query reads again the named query \"{name}\" described above."
                ));
            }
            Reading::Shared {
                name,
                rows: Some(rows),
            } => {
                self.line(&format!("The query reads the named query \"{name}\":"));
                self.inner(rows);
            }
            Reading::Stored(names) => self.line(&format!(
                "The query reads stored rows with these columns: {}.",
                names.join(", ")
            )),
        }
    }

    fn select(&mut self, select: &Select) {
        let source = match &select.origin {
            Origin::Table(table) => {
                self.line(&format!("The query reads {table} records."));
                format!("{table} record")
            }
            Origin::Query(rows) => {
                self.line("The query reads the rows of an inner query:");
                self.inner(rows);
                "row of the inner query".to_owned()
            }
        };
        self.filters(&select.filters);
        self.grain(select, &source);
        if let Some(having) = &select.having {
            self.line("It keeps only the groups for which this condition is true:");
            self.conditions(having);
        }
        self.line("Each result row contains:");
        for column in &select.columns {
            let label = column.label.as_ref();
            let label = label.map_or_else(String::new, |label| format!(", named \"{label}\""));
            self.line(&format!("- {}{label}", value(&column.value)));
        }
        if select.linked {
            self.line(
                "A linked record that does not exist gives NULL values and does not remove the \
                 row.",
            );
        }
        if select.distinct {
            self.line("Duplicate result rows are removed.");
        }
        if !select.order.is_empty() {
            self.line(&format!("The rows are sorted by {}.", sorts(&select.order)));
        }
        self.page(select.limit, select.offset);
        match select.lock {
            Some(Lock::Wait) => self.line("The query locks the rows for update."),
            Some(Lock::Fail) => {
                self.line("The query locks the rows for update and fails if a row is locked.");
            }
            Some(Lock::Skip) => {
                self.line("The query locks the rows for update and skips the locked rows.");
            }
            None => (),
        }
    }

    fn page(&mut self, limit: Option<u64>, offset: Option<u64>) {
        let first = offset.map(|count| format!("The first {} skipped.", are(count)));
        if let Some(first) = first {
            self.line(&first);
        }
        if let Some(count) = limit {
            self.line(&format!("At most {} returned.", are(count)));
        }
    }

    fn filters(&mut self, filters: &[Filter]) {
        let conditions = filters.iter().filter_map(|filter| match filter {
            Filter::Condition(condition) => Some(condition),
            _ => None,
        });
        for condition in conditions {
            self.line("It keeps only the rows for which this condition is true:");
            self.conditions(condition);
        }
        for filter in filters {
            match filter {
                Filter::Condition(_) => (),
                Filter::NotDeleted(field) => self.line(&format!(
                    "The model excludes logically deleted records: {} must be NULL.",
                    value(field)
                )),
                Filter::NotDraft(field) => self.line(&format!(
                    "The model excludes draft records: {} must not be true.",
                    value(field)
                )),
                Filter::Partition { field, path } => {
                    let field = value(field);
                    self.line(&format!(
                        "The model partitions the records by {field}. If the environment sets \
                         current_{path}, {field} must be equal to that value. If it sets only \
                         allowed_{path}, {field} must be NULL or one of those values."
                    ));
                }
            }
        }
    }

    /// One line for each condition of a top-level AND.
    fn conditions(&mut self, condition: &Expr) {
        match condition {
            Expr::All(items) => {
                for (index, item) in items.iter().enumerate() {
                    let link = if index == 0 { "" } else { "and " };
                    self.line(&format!("- {link}{}", nested(item)));
                }
            }
            _ => self.line(&format!("- {}", clause(condition))),
        }
    }

    fn grain(&mut self, select: &Select, source: &str) {
        let Some(grouping) = &select.grouping else {
            if select.single {
                self.line("The result has one row in total, calculated from all these rows.");
            } else if select.expands {
                self.line(&format!(
                    "Each {source} can produce zero, one or more result rows."
                ));
            } else {
                self.line(&format!("Each result row describes one {source}."));
            }
            return;
        };
        let items: Vec<_> = grouping.items.iter().map(|item| dimension(item)).collect();
        let list = items.join(", ");
        match grouping.form {
            Form::Plain => self.line(&format!(
                "The result has one row for each different combination of: {list}."
            )),
            Form::Rollup => self.line(&format!(
                "The result has one row for each different combination of: {list}. It also has \
                 subtotal rows: the dimensions are removed one at a time from the last to the \
                 first, down to the grand total."
            )),
            Form::Cube => self.line(&format!(
                "The result has rows for each subset of these dimensions, from all of them to \
                 the grand total: {list}."
            )),
            Form::Sets => {
                self.line("The result has rows for each of these groupings:");
                for item in &items {
                    self.line(&format!("- {item}"));
                }
            }
        }
        if !matches!(grouping.form, Form::Plain) {
            self.line("A dimension that a row does not use is NULL in that row.");
        }
        if select.expands {
            self.line("Each group can produce zero, one or more result rows.");
        }
    }
}

fn are(count: u64) -> String {
    match count {
        1 => "1 row is".into(),
        _ => format!("{count} rows are"),
    }
}

fn dimension(items: &[Expr]) -> String {
    match items {
        [] => "the grand total".into(),
        [item] => value(item),
        _ => format!("({})", values(items)),
    }
}

fn values(items: &[Expr]) -> String {
    items.iter().map(value).collect::<Vec<_>>().join(", ")
}

fn sorts(items: &[Sort]) -> String {
    let sort = |item: &Sort| {
        let direction = if item.descending {
            "descending"
        } else {
            "ascending"
        };
        let nulls = match item.nulls_first {
            Some(true) => " with NULL values first",
            Some(false) => " with NULL values last",
            None => "",
        };
        format!("{} in {direction} order{nulls}", value(&item.value))
    };
    items
        .iter()
        .map(sort)
        .collect::<Vec<_>>()
        .join(", then by ")
}

fn is_condition(expr: &Expr) -> bool {
    match expr {
        Expr::Not(_)
        | Expr::All(_)
        | Expr::Any(_)
        | Expr::Compare(..)
        | Expr::Quantified(..)
        | Expr::Check { .. }
        | Expr::Exists(_)
        | Expr::InRange(..)
        | Expr::Period(..) => true,
        Expr::Binary(name, ..) => operation(name).1,
        _ => false,
    }
}

/// A condition as a clause with a verb.
fn clause(expr: &Expr) -> String {
    match expr {
        Expr::All(items) => joined(items, " and "),
        Expr::Any(items) => joined(items, " or "),
        Expr::Not(inner) => match &**inner {
            Expr::Exists(rows) => format!("there is no {}", collection(rows, false)),
            Expr::Check {
                subject,
                test,
                negated: false,
            } => check(subject, test, true),
            _ => format!("it is not true that ({})", clause(inner)),
        },
        Expr::Compare(comparison, left, right) => {
            let verb = comparison_text(*comparison);
            format!("{} {verb} {}", operand(left), operand(right))
        }
        Expr::Quantified(comparison, left, every, list) => {
            let verb = comparison_text(*comparison);
            let quantity = if *every {
                "every value"
            } else {
                "at least one value"
            };
            format!("{} {verb} {quantity} of {}", operand(left), value(list))
        }
        Expr::Check {
            subject,
            test,
            negated,
        } => check(subject, test, *negated),
        Expr::Exists(rows) => format!("there is at least one {}", collection(rows, false)),
        Expr::InRange(subject, low, high) => format!(
            "{} is from {} to {}, both included, where a NULL bound sets no limit",
            operand(subject),
            operand(low),
            operand(high)
        ),
        Expr::Period(subject, name) => format!(
            "{} is in the period that parameter \"{name}\" gives",
            operand(subject)
        ),
        Expr::Binary(name, left, right) if operation(name).1 => {
            format!("{} {} {}", operand(left), operation(name).0, operand(right))
        }
        _ => format!("{} is true", value(expr)),
    }
}

/// A clause inside another clause. AND and OR keep their scope in parentheses.
fn nested(expr: &Expr) -> String {
    match expr {
        Expr::All(_) | Expr::Any(_) => format!("({})", clause(expr)),
        _ => clause(expr),
    }
}

fn joined(items: &[Expr], word: &str) -> String {
    items.iter().map(nested).collect::<Vec<_>>().join(word)
}

fn comparison_text(comparison: Comparison) -> &'static str {
    match comparison {
        Comparison::Equal => "is equal to",
        Comparison::Different => "is not equal to",
        Comparison::Less => "is less than",
        Comparison::AtMost => "is less than or equal to",
        Comparison::Greater => "is greater than",
        Comparison::AtLeast => "is greater than or equal to",
    }
}

fn check(subject: &Expr, test: &Test, negated: bool) -> String {
    let subject = operand(subject);
    let not = if negated { " not" } else { "" };
    match test {
        Test::Null => format!("{subject} is{not} NULL"),
        Test::True => format!("{subject} is{not} true"),
        Test::False => format!("{subject} is{not} false"),
        Test::DifferentOrNull(other) => {
            let verb = if negated {
                "is the same as"
            } else {
                "is different from"
            };
            let other = operand(other);
            format!("{subject} {verb} {other} (NULL counts as a value)")
        }
        Test::In(items) => match items.as_slice() {
            [Expr::Supplied] => format!("{subject} is{not} one of the supplied values"),
            [list @ Expr::Parameter(..)] => {
                format!("{subject} is{not} one of the values of {}", value(list))
            }
            _ => format!("{subject} is{not} one of: ({})", values(items)),
        },
        Test::Between(low, high) => format!(
            "{subject} is{not} between {} and {} (both included)",
            operand(low),
            operand(high)
        ),
        Test::Like {
            pattern,
            escape,
            insensitive,
        } => {
            let verb = if negated { "does not match" } else { "matches" };
            let letters = if *insensitive {
                ", without regard to letter case"
            } else {
                ""
            };
            let escape = escape.as_ref().map_or_else(String::new, |escape| {
                format!(", with the escape character {}", value(escape))
            });
            let pattern = operand(pattern);
            format!("{subject} {verb} the pattern {pattern}{letters}{escape}")
        }
    }
}

/// The text of a binary operator, and true when the result is a condition.
fn operation(name: &str) -> (&'static str, bool) {
    match name {
        "+" => ("plus", false),
        "-" => ("minus", false),
        "*" => ("multiplied by", false),
        "/" => ("divided by", false),
        "%" => ("modulo", false),
        "||" => ("joined with", false),
        "->" => ("at the JSON key", false),
        "->>" => ("as text at the JSON key", false),
        "#>" => ("at the JSON path", false),
        "#>>" => ("as text at the JSON path", false),
        "@>" => ("contains", true),
        "<@" => ("is contained in", true),
        "&&" => ("overlaps", true),
        "~" => ("matches the regular expression", true),
        "~*" => (
            "matches, without regard to letter case, the regular expression",
            true,
        ),
        "!~" => ("does not match the regular expression", true),
        _ => (
            "does not match, without regard to letter case, the regular expression",
            true,
        ),
    }
}

/// A value next to an operator. A compound value keeps its scope in parentheses.
fn operand(expr: &Expr) -> String {
    let compound = matches!(
        expr,
        Expr::Binary(..) | Expr::Negative(_) | Expr::Case { .. } | Expr::Window { .. }
    );
    if compound || is_condition(expr) {
        format!("({})", value(expr))
    } else {
        value(expr)
    }
}

/// A value as a noun phrase.
fn value(expr: &Expr) -> String {
    match expr {
        Expr::Field { steps, name } if steps.is_empty() => name.clone(),
        Expr::Field { steps, name } => format!("the {name} of {}", record(steps)),
        Expr::ScalarRead {
            table,
            projection,
            condition,
        } => format!(
            "{} from {table} where {}",
            value(projection),
            nested(condition)
        ),
        Expr::Outer(name) => format!("the {name} of the main record"),
        Expr::Output(name) => format!("the column \"{name}\""),
        Expr::Position(number) => format!("result column {number}"),
        Expr::Parameter(name, binding) => match binding {
            Binding::Supplied => format!("parameter \"{name}\""),
            Binding::Missing => format!("parameter \"{name}\" (no value supplied)"),
            Binding::Environment => format!("environment parameter \"{name}\""),
            Binding::Expression => {
                format!("the model expression that parameter \"{name}\" names")
            }
            Binding::Model => format!("the model variable \"{name}\""),
        },
        Expr::Supplied => "a supplied value".into(),
        Expr::Literal(text) => text.clone(),
        Expr::Typed(dtype, text) => format!("the {dtype} {text}"),
        Expr::Null => "NULL".into(),
        Expr::Bool(true) => "TRUE".into(),
        Expr::Bool(false) => "FALSE".into(),
        Expr::Binary(name, left, right) if !operation(name).1 => {
            format!("{} {} {}", operand(left), operation(name).0, operand(right))
        }
        Expr::Negative(inner) => format!("minus {}", operand(inner)),
        Expr::Tuple(items) => format!("({})", values(items)),
        Expr::Case {
            operand: subject,
            branches,
            otherwise,
        } => {
            let mut parts = Vec::new();
            for (condition, result) in branches {
                let condition = match subject {
                    Some(subject) => {
                        format!("{} is equal to {}", operand(subject), operand(condition))
                    }
                    None => clause(condition),
                };
                parts.push(format!("if {condition}, {}", value(result)));
            }
            let otherwise = otherwise.as_ref().map_or("NULL".into(), |last| value(last));
            parts.push(format!("otherwise {otherwise}"));
            format!("the first applicable value of: {}", parts.join("; "))
        }
        Expr::Cast(inner, dtype) => format!("{} converted to {dtype}", operand(inner)),
        Expr::Extract(part, inner) => format!("the {part} part of {}", operand(inner)),
        Expr::Slice(inner, range) => format!(
            "the characters {range} of {} (the first position is 0, the end is excluded)",
            operand(inner)
        ),
        Expr::Call(name, arguments) => call(name, arguments),
        Expr::Aggregate {
            function,
            distinct,
            values,
            order,
            filter,
        } => {
            let mut text = match values.as_slice() {
                [] => "the number of rows".into(),
                _ => aggregate(function, *distinct, values),
            };
            if !order.is_empty() {
                text.push_str(&format!(", read in this order: {}", sorts(order)));
            }
            if let Some(filter) = filter {
                text.push_str(&format!(", only for the rows where ({})", clause(filter)));
            }
            text
        }
        Expr::Window {
            function,
            partition,
            order,
            frame,
        } => window(function, partition, order, frame.as_ref()),
        Expr::Related {
            function,
            distinct,
            values,
            rows,
            order,
        } => {
            let rows = collection(rows, true);
            let mut text = match values.as_slice() {
                [] => format!("the number of {rows}"),
                _ => {
                    let function = aggregate(function, *distinct, values);
                    format!("{function} over all the {rows}")
                }
            };
            if !order.is_empty() {
                text.push_str(&format!(", read in this order: {}", sorts(order)));
            }
            text
        }
        Expr::Choice { rows, value: item } => {
            let order = if rows.order.is_empty() {
                "in the order of the relation, then by primary key"
            } else {
                "with the primary key as the last criterion"
            };
            format!(
                "{} from the first {}, {order}",
                value(item),
                collection(rows, false)
            )
        }
        Expr::Environment(key) => format!("the environment value \"{key}\""),
        Expr::Opaque(sql) => format!("[SQL without explanation: {sql}]"),
        _ => format!("whether {}", clause(expr)),
    }
}

fn call(name: &str, arguments: &[Expr]) -> String {
    match (name, arguments) {
        ("#FORMAT", [item, mask]) => {
            format!("{} formatted with the mask {}", operand(item), value(mask))
        }
        ("#TEMPLATE", [template, rest @ ..]) => {
            let mut s = format!("the template {}", value(template));
            for pair in rest.as_chunks::<2>().0 {
                s.push_str(&format!(", {} = {}", value(&pair[0]), value(&pair[1])));
            }
            s
        }
        ("#REGEXP_MATCH" | "#REGEXP_EXTRACT" | "#REGEXP_REPLACE", [text, pattern, rest @ ..]) => {
            let pattern = value(pattern);
            let text = operand(text);
            let mut phrase=match (name,rest) {
                ("#REGEXP_MATCH",_)=>format!("whether {text} matches the regular expression {pattern}"),
                ("#REGEXP_REPLACE",[replacement,..])=>format!("{text} with every match of the regular expression {pattern} replaced by {}",value(replacement)),
                _=>format!("the first match of the regular expression {pattern} in {text}, or NULL if absent"),
            };
            if rest.len() > usize::from(name == "#REGEXP_REPLACE") {
                phrase.push_str(" ignoring case");
            }
            phrase
        }
        ("NTILE", [n]) => format!(
            "the group number after dividing the ordered rows into {} groups of nearly equal size",
            value(n)
        ),

        ("COALESCE" | "IFNULL", _) => {
            let items = values(arguments);
            format!("the first value that is not NULL of ({items})")
        }
        ("UPPER", [text]) => format!("{} in upper case", operand(text)),
        ("LOWER", [text]) => format!("{} in lower case", operand(text)),
        ("LENGTH" | "CHAR_LENGTH", [text]) => format!("the length of {}", operand(text)),
        ("ABS", [number]) => format!("the absolute value of {}", operand(number)),
        ("ROUND", [number]) => format!("{} rounded to an integer", operand(number)),
        ("ROUND", [number, digits]) => {
            format!("{} rounded to {} decimals", operand(number), value(digits))
        }
        ("GREATEST", _) => format!("the highest of ({})", values(arguments)),
        ("LEAST", _) => format!("the lowest of ({})", values(arguments)),
        ("NULLIF", [first, second]) => {
            let second = operand(second);
            format!("{}, or NULL when it is equal to {second}", operand(first))
        }
        ("DATE_TRUNC", [unit, date]) => {
            format!("{} truncated to the unit {}", operand(date), value(unit))
        }
        ("CURRENT_DATE", []) => "the current date".into(),
        ("CURRENT_TIMESTAMP" | "NOW" | "LOCALTIMESTAMP", []) => "the current date and time".into(),
        ("GENERATE_SERIES", [first, last]) => {
            format!("each value from {} to {}", operand(first), operand(last))
        }
        ("GENERATE_SERIES", [first, last, step]) => format!(
            "each value from {} to {} in steps of {}",
            operand(first),
            operand(last),
            operand(step)
        ),
        ("ROW_NUMBER", []) => "the row number".into(),
        ("RANK", []) => "the rank, with gaps after equal rows".into(),
        ("DENSE_RANK", []) => "the rank, without gaps after equal rows".into(),
        ("FIRST_VALUE", [item]) => format!("the first value of {}", operand(item)),
        ("LAST_VALUE", [item]) => format!("the last value of {}", operand(item)),
        (_, []) => format!("the result of {name}"),
        _ => format!("the result of {name} on ({})", values(arguments)),
    }
}

fn aggregate(function: &str, distinct: bool, items: &[Expr]) -> String {
    let (first, rest) = items.split_first().expect("an aggregate has a value");
    let mut text = match function {
        "COUNT" => {
            let different = if distinct { "different " } else { "" };
            let items = values(items);
            format!("the number of {different}values, NULL excluded, of {items}")
        }
        _ => {
            let name = match (function, rest) {
                ("SUM", []) => "the sum".into(),
                ("AVG", _) => "the average".into(),
                ("MIN", _) => "the lowest value".into(),
                ("MAX", _) => "the highest value".into(),
                ("SUM" | "STRING_AGG" | "GROUP_CONCAT", _) => "the joined text".into(),
                ("ARRAY_AGG", _) => "the list".into(),
                _ => format!("the aggregate {function}"),
            };
            let different = if distinct {
                "the different values of "
            } else {
                ""
            };
            format!("{name} of {different}{}", operand(first))
        }
    };
    if function != "COUNT" && !rest.is_empty() {
        text.push_str(&format!(", separated by {}", values(rest)));
    }
    text
}

fn window(function: &Expr, partition: &[Expr], order: &[Sort], frame: Option<&Frame>) -> String {
    let mut text = value(function);
    text.push_str(", calculated for each row over ");
    if partition.is_empty() {
        text.push_str("all the rows");
    } else {
        text.push_str(&format!("the rows with the same {}", values(partition)));
    }
    if !order.is_empty() {
        text.push_str(&format!(", sorted by {}", sorts(order)));
    }
    if let Some(frame) = frame {
        let (start, end) = (bound(&frame.start), bound(&frame.end));
        text.push_str(&format!(", from {start} to {end}"));
        if frame.unit == "RANGE" && matches!(frame.end, Bound::Current) {
            text.push_str(" and the rows with an equal order");
        } else if frame.unit != "ROWS" {
            text.push_str(&format!(" ({} frame)", frame.unit));
        }
    }
    text
}

fn bound(bound: &Bound) -> String {
    match bound {
        Bound::First => "the first row".into(),
        Bound::Last => "the last row".into(),
        Bound::Current => "the current row".into(),
        Bound::Before(distance) => format!("{} before the current row", operand(distance)),
        Bound::After(distance) => format!("{} after the current row", operand(distance)),
    }
}

/// The one record at the end of `steps`.
fn record(steps: &[Step]) -> String {
    match steps {
        [] => "this record".into(),
        [.., last] => format!("the {}", linked(&last.target, steps, false)),
    }
}

/// Records of `target`, without an article.
fn linked(target: &str, steps: &[Step], plural: bool) -> String {
    let noun = if plural {
        format!("{target} records")
    } else {
        format!("{target} record")
    };
    let Some((last, before)) = steps.split_last() else {
        return noun;
    };
    let (owner, several) = previous(before);
    let of_owner = if before.is_empty() {
        String::new()
    } else {
        format!(" of {owner}")
    };
    let mut text = match &last.link {
        Link::Forward(column) => format!("{noun} linked by {column}{of_owner}"),
        Link::Inverse(column) => {
            let verb = if plural { "refer" } else { "refers" };
            format!("{noun} that {verb} to {owner} by {column}")
        }
        Link::Declared => format!(
            "{noun} joined to {owner} by the declared condition of the relation \"{}\"",
            last.name
        ),
        Link::Selection(rows) => {
            let rows = collection(rows, plural);
            format!("{rows} (relation \"{}\"{})", last.name, relative(before))
        }
        Link::Recursive(rows, through) => {
            let level = collection(rows, true);
            let next = match through.as_slice() {
                [] => "each collected record".into(),
                _ => record(through),
            };
            let cycle = if through.is_empty() {
                " (including the starting record only if a cycle leads back to it)"
            } else {
                ""
            };
            format!(
                "{noun} collected at all the levels (relation \"{}\"{}): start from the {level}, then repeat the same step from {next} and count each collected record once{cycle}",
                last.name,
                relative(before)
            )
        }
    };
    if several && matches!(last.link, Link::Selection(_) | Link::Recursive(..)) {
        text.push_str(", for each of them");
    }
    if last.insensitive {
        text.push_str(" (without regard to letter case)");
    }
    text
}

/// The records before the last step, and true when they can be several.
fn previous(steps: &[Step]) -> (String, bool) {
    let several = steps
        .iter()
        .any(|step| !matches!(step.link, Link::Forward(_)));
    let text = match steps.last() {
        Some(last) if several => format!("one of the {}", linked(&last.target, steps, true)),
        _ => record(steps),
    };
    (text, several)
}

/// The meaning of "this record" inside a relation that is not the first step.
fn relative(before: &[Step]) -> String {
    if before.is_empty() {
        String::new()
    } else {
        format!(", where \"this record\" is {}", previous(before).0)
    }
}

/// Records with their conditions, order and page.
fn collection(rows: &Rows, plural: bool) -> String {
    let mut text = linked(&rows.target, &rows.path, plural);
    if !rows.conditions.is_empty() {
        let conditions = match rows.conditions.as_slice() {
            [condition] => clause(condition),
            conditions => joined(conditions, " and "),
        };
        text.push_str(&format!(" for which ({conditions})"));
    }
    if !rows.order.is_empty() {
        text.push_str(&format!(" sorted by {}", sorts(&rows.order)));
    }
    if let Some(count) = &rows.offset {
        text.push_str(&format!(" after the first {count}"));
    }
    if let Some(count) = &rows.limit {
        text.push_str(&format!(" up to a maximum of {count}"));
    }
    text
}
