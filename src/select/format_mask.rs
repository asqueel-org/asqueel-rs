//! Portable date and time masks for #FORMAT, with the PostgreSQL TO_CHAR meaning.
//!
//! Fields: YYYY, MM, DD, HH24, MI and SS, in uppercase. YYYY is the calendar year.
//! Unquoted literals: space - / . , : ; _
//! Text in double quotes is also a literal, for example `YYYY-MM-DD"T"HH24:MI`.
//! The parser rejects all other input, also when PostgreSQL accepts it.
use crate::{Dialect, Error};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
}

const FIELDS: [(&str, Field); 6] = [
    ("YYYY", Field::Year),
    ("MM", Field::Month),
    ("DD", Field::Day),
    ("HH24", Field::Hour),
    ("MI", Field::Minute),
    ("SS", Field::Second),
];
const SUPPORTED: &str = "YYYY, MM, DD, HH24, MI, SS";
const SEPARATORS: [char; 8] = [' ', '-', '/', '.', ',', ':', ';', '_'];

#[derive(Clone, Debug, PartialEq)]
enum Part {
    Field(Field),
    Text(String),
}

/// A valid mask. It contains only known fields and safe literal text.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct DateTimeMask {
    parts: Vec<Part>,
}

impl DateTimeMask {
    /// Parse the mask text, without the SQL quotes and with '' already decoded.
    pub(super) fn parse(mask: &str) -> Result<Self, Error> {
        let mut parts = Vec::new();
        let mut rest = mask;
        while let Some(first) = rest.chars().next() {
            if first == '"' {
                let (text, after) = rest[1..].split_once('"').ok_or_else(|| {
                    Error::Query(format!("#FORMAT: unclosed double quote in mask {mask:?}"))
                })?;
                push_text(&mut parts, checked_text(text, mask)?);
                rest = after;
            } else if SEPARATORS.contains(&first) {
                push_text(&mut parts, &rest[..1]);
                rest = &rest[1..];
            } else if first.is_ascii_alphanumeric() {
                let (token, field) = FIELDS
                    .into_iter()
                    // PostgreSQL reads DDD as the day of the year.
                    .find(|(token, _)| rest.starts_with(token) && !rest.starts_with("DDD"))
                    .ok_or_else(|| unsupported(rest, mask))?;
                // SSSS is seconds past midnight in PostgreSQL. SQL Server reads
                // a longer run of one letter as a different field.
                if parts.last() == Some(&Part::Field(field)) {
                    return Err(Error::Query(format!(
                        "#FORMAT: field {token} is repeated without a separator in mask {mask:?}"
                    )));
                }
                parts.push(Part::Field(field));
                rest = &rest[token.len()..];
            } else {
                return Err(Error::Query(format!(
                    "#FORMAT: write literal {first:?} in double quotes in mask {mask:?}"
                )));
            }
        }
        if !parts.iter().any(|part| matches!(part, Part::Field(_))) {
            return Err(Error::Query(format!(
                "#FORMAT: mask {mask:?} has no date or time field; use {SUPPORTED}"
            )));
        }
        Ok(Self { parts })
    }

    /// Format a compiled SQL expression of a date or timestamp type as text.
    /// The caller must check the type. NULL stays NULL.
    pub(super) fn sql(&self, expression: &str, dialect: Dialect) -> String {
        // A line comment at the end must not hide the arguments that follow.
        let end = if expression.contains("--")
            || (dialect == Dialect::Mysql && expression.contains('#'))
        {
            "\n"
        } else {
            ""
        };
        let mask = self.native(dialect).replace('\'', "''");
        match dialect {
            Dialect::Postgres => format!("to_char({expression}{end}, '{mask}')"),
            Dialect::Mysql => format!("DATE_FORMAT({expression}{end}, '{mask}')"),
            Dialect::DuckDb => format!("strftime({expression}{end}, '{mask}')"),
            Dialect::Sqlite => format!("strftime('{mask}', {expression}{end})"),
            // The explicit culture prevents use of the session language and calendar.
            Dialect::Mssql => format!("FORMAT({expression}{end}, N'{mask}', N'en-US')"),
        }
    }

    fn native(&self, dialect: Dialect) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Field(field) => native_field(*field, dialect).to_owned(),
                Part::Text(text) => match dialect {
                    Dialect::Mysql | Dialect::DuckDb | Dialect::Sqlite => text.replace('%', "%%"),
                    Dialect::Postgres if text.chars().all(|c| SEPARATORS.contains(&c)) => {
                        text.clone()
                    }
                    // Unquoted / and : change with the culture in SQL Server.
                    Dialect::Postgres | Dialect::Mssql => format!("\"{text}\""),
                },
            })
            .collect()
    }
}

fn native_field(field: Field, dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => match field {
            Field::Year => "YYYY",
            Field::Month => "MM",
            Field::Day => "DD",
            Field::Hour => "HH24",
            Field::Minute => "MI",
            Field::Second => "SS",
        },
        Dialect::Mssql => match field {
            Field::Year => "yyyy",
            Field::Month => "MM",
            Field::Day => "dd",
            Field::Hour => "HH",
            Field::Minute => "mm",
            Field::Second => "ss",
        },
        Dialect::Mysql | Dialect::DuckDb | Dialect::Sqlite => match field {
            Field::Year => "%Y",
            Field::Month => "%m",
            Field::Day => "%d",
            Field::Hour => "%H",
            // MySQL uses %M for the month name.
            Field::Minute if dialect == Dialect::Mysql => "%i",
            Field::Minute => "%M",
            Field::Second => "%S",
        },
    }
}

fn push_text(parts: &mut Vec<Part>, text: &str) {
    if let Some(Part::Text(last)) = parts.last_mut() {
        last.push_str(text);
    } else {
        parts.push(Part::Text(text.to_owned()));
    }
}

fn checked_text<'t>(text: &'t str, mask: &str) -> Result<&'t str, Error> {
    if text.is_empty() {
        return Err(Error::Query(format!(
            "#FORMAT: empty quoted text in mask {mask:?}"
        )));
    }
    // Backslash is an escape in PostgreSQL masks, .NET masks and MySQL strings.
    // The compiler can expand a dollar symbol in a string literal.
    if let Some(c) = text
        .chars()
        .find(|c| matches!(c, '\\' | '$') || c.is_control())
    {
        return Err(Error::Query(format!(
            "#FORMAT: character {c:?} is not portable in mask {mask:?}"
        )));
    }
    Ok(text)
}

fn unsupported(rest: &str, mask: &str) -> Error {
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    Error::UnsupportedFeature(format!(
        "#FORMAT: unsupported pattern {:?} in mask {mask:?}; use {SUPPORTED}, \
         and write literal text in double quotes",
        &rest[..end]
    ))
}

/// Dispatch only after proving the expression type. Never substitute the mask
/// as SQL syntax. Numeric masks use FM regardless of the native default.
pub(super) fn render(
    value: &str,
    dtype: Option<&str>,
    mask: &str,
    d: Dialect,
) -> Result<String, Error> {
    let unsupported = || {
        Error::UnsupportedFeature(format!(
            "#FORMAT {d:?}: mask {mask:?} for {}",
            dtype.unwrap_or("unresolved expression or duration")
        ))
    };
    let sql = match dtype {
        Some("D" | "DH" | "DHZ" | "DT") => {
            let parsed = DateTimeMask::parse(mask)?;
            if dtype == Some("D")
                && parsed.parts.iter().any(|part| {
                    matches!(
                        part,
                        Part::Field(Field::Hour | Field::Minute | Field::Second)
                    )
                })
            {
                return Err(unsupported());
            }
            parsed.sql(value, d)
        }
        Some("I" | "L" | "N" | "serial" | "serial4") => {
            let m = mask.strip_prefix("FM").unwrap_or(mask);
            let (whole, frac) = m.split_once('.').unwrap_or((m, ""));
            let zeros = whole.trim_start_matches('9');
            if whole.is_empty()
                || whole.len() > 32
                || frac.len() > 12
                || !zeros.bytes().all(|c| c == b'0')
                || m.ends_with('.')
                || !frac.bytes().all(|c| c == b'0')
            {
                return Err(unsupported());
            }
            if d == Dialect::Postgres {
                format!("to_char({value}, 'FM{m}')")
            } else {
                // Exact integer padding only. Do not silently use approximate
                // decimal rounding on engines without a compatible mask.
                if !frac.is_empty() || dtype == Some("N") {
                    return Err(unsupported());
                }
                let width = zeros.len().max(1);
                let limit = whole.len();
                let digits = match d {
                    Dialect::Sqlite => format!("ltrim(CAST(({value}) AS TEXT), '-')"),
                    Dialect::DuckDb => format!("ltrim(CAST(({value}) AS VARCHAR), '-')"),
                    Dialect::Mysql => format!("TRIM(LEADING '-' FROM CAST(({value}) AS CHAR))"),
                    Dialect::Mssql => format!("REPLACE(CAST(({value}) AS VARCHAR(40)), '-', '')"),
                    _ => unreachable!(),
                };
                let len = if d == Dialect::Mssql { "LEN" } else { "length" };
                let pad = "0".repeat(width);
                let padded = match d {
                    Dialect::Sqlite => format!("substr('{pad}' || {digits}, -{width})"),
                    Dialect::Mssql => format!("RIGHT('{pad}' + {digits}, {width})"),
                    _ => format!("lpad({digits}, {width}, '0')"),
                };
                let text=format!("CASE WHEN {len}({digits})>{limit} THEN '{}' WHEN {len}({digits})<{width} THEN {padded} ELSE {digits} END","#".repeat(limit));
                let sign = format!("CASE WHEN ({value})<0 THEN '-' ELSE '' END");
                let signed = if matches!(d, Dialect::Mysql | Dialect::Mssql) {
                    format!("CONCAT({sign},{text})")
                } else {
                    format!("({sign} || {text})")
                };
                format!("CASE WHEN ({value}) IS NULL THEN NULL ELSE {signed} END")
            }
        }
        _ => return Err(unsupported()),
    };
    let text = match d {
        Dialect::Mssql => "NVARCHAR(MAX)",
        Dialect::Mysql => "CHAR",
        _ => "TEXT",
    };
    Ok(format!("CAST({sql} AS {text})"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIALECTS: [Dialect; 5] = [
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
        Dialect::DuckDb,
        Dialect::Mssql,
    ];

    fn sql(mask: &str, dialect: Dialect) -> String {
        DateTimeMask::parse(mask).unwrap().sql("x", dialect)
    }

    fn check(mask: &str, expected: [&str; 5]) {
        for (dialect, expected) in DIALECTS.into_iter().zip(expected) {
            assert_eq!(sql(mask, dialect), expected, "{dialect:?}");
        }
    }

    #[test]
    fn year_and_month() {
        check(
            "YYYY-MM",
            [
                "to_char(x, 'YYYY-MM')",
                "DATE_FORMAT(x, '%Y-%m')",
                "strftime('%Y-%m', x)",
                "strftime(x, '%Y-%m')",
                r#"FORMAT(x, N'yyyy"-"MM', N'en-US')"#,
            ],
        );
    }

    #[test]
    fn all_fields_and_cultural_separators() {
        check(
            "DD/MM/YYYY HH24:MI:SS",
            [
                "to_char(x, 'DD/MM/YYYY HH24:MI:SS')",
                "DATE_FORMAT(x, '%d/%m/%Y %H:%i:%S')",
                "strftime('%d/%m/%Y %H:%M:%S', x)",
                "strftime(x, '%d/%m/%Y %H:%M:%S')",
                r#"FORMAT(x, N'dd"/"MM"/"yyyy" "HH":"mm":"ss', N'en-US')"#,
            ],
        );
    }

    #[test]
    fn adjacent_fields() {
        check(
            "YYYYMMDDHH24MISS",
            [
                "to_char(x, 'YYYYMMDDHH24MISS')",
                "DATE_FORMAT(x, '%Y%m%d%H%i%S')",
                "strftime('%Y%m%d%H%M%S', x)",
                "strftime(x, '%Y%m%d%H%M%S')",
                "FORMAT(x, N'yyyyMMddHHmmss', N'en-US')",
            ],
        );
    }

    #[test]
    fn quoted_text_is_escaped() {
        // Field names and percent symbols in quoted text are literals.
        check(
            r#"YYYY"MM %Y 'è'"DD"#,
            [
                r#"to_char(x, 'YYYY"MM %Y ''è''"DD')"#,
                "DATE_FORMAT(x, '%YMM %%Y ''è''%d')",
                "strftime('%YMM %%Y ''è''%d', x)",
                "strftime(x, '%YMM %%Y ''è''%d')",
                r#"FORMAT(x, N'yyyy"MM %Y ''è''"dd', N'en-US')"#,
            ],
        );
        // Adjacent literals merge into one.
        assert_eq!(
            sql(r#"DD "T"HH24"#, Dialect::Mssql),
            r#"FORMAT(x, N'dd" T"HH', N'en-US')"#
        );
    }

    #[test]
    fn repeated_fields_need_a_separator() {
        assert_eq!(sql("MM/MM", Dialect::Mysql), "DATE_FORMAT(x, '%m/%m')");
        for mask in ["YYYYYYYY", "MMMM", "HH24HH24", "MIMI", "SSSS"] {
            let error = DateTimeMask::parse(mask).unwrap_err();
            assert!(matches!(error, Error::Query(_)), "{mask}");
            assert!(error.to_string().contains("is repeated"), "{error}");
        }
    }

    #[test]
    fn unsupported_patterns_are_named() {
        for (mask, pattern) in [
            ("yyyy-MM", "yyyy"),
            ("YY-MM", "YY"),
            ("YYYYY", "Y"),
            ("IYYY-MM", "IYYY"),
            ("Month YYYY", "Month"),
            ("DDD", "DDD"),
            ("DDDD", "DDDD"),
            ("DDTH", "TH"),
            ("SSS", "S"),
            ("HH:MI", "HH"),
            ("HH12:MI", "HH12"),
            ("HH24:MI AM", "AM"),
            ("HH245", "5"),
            ("YYYY-MM-DDTHH24", "THH24"),
            ("FMMM", "FMMM"),
            ("FM9990", "FM9990"),
            ("FM9999990.00", "FM9999990"),
        ] {
            let error = DateTimeMask::parse(mask).unwrap_err();
            assert!(matches!(error, Error::UnsupportedFeature(_)), "{mask}");
            assert!(
                error
                    .to_string()
                    .contains(&format!("unsupported pattern {pattern:?} in")),
                "{error}"
            );
        }
    }

    #[test]
    fn invalid_masks() {
        for (mask, message) in [
            ("", "no date or time field"),
            (" - ", "no date or time field"),
            (r#""YYYY""#, "no date or time field"),
            (r#"YYYY"MM"#, "unclosed double quote"),
            (r#"YYYY""YYYY"#, "empty quoted text"),
            ("YYYY'); DROP TABLE t --", "write literal '\\''"),
            ("YYYY%m", "write literal '%'"),
            (r"YYYY\MM", "write literal '\\\\'"),
            ("YYYY\nMM", "write literal '\\n'"),
            ("YYYYèMM", "write literal 'è'"),
            (r#"YYYY"\"MM"#, "not portable"),
            (r#"YYYY"$id"MM"#, "not portable"),
            ("YYYY\"\0\"MM", "not portable"),
        ] {
            let error = DateTimeMask::parse(mask).unwrap_err();
            assert!(matches!(error, Error::Query(_)), "{mask:?}");
            assert!(error.to_string().contains(message), "{mask:?}: {error}");
        }
    }

    #[test]
    fn line_comments_do_not_hide_the_mask() {
        let mask = DateTimeMask::parse("YYYY").unwrap();
        assert_eq!(
            mask.sql("x -- note", Dialect::Postgres),
            "to_char(x -- note\n, 'YYYY')"
        );
        assert_eq!(
            mask.sql("x # note", Dialect::Mysql),
            "DATE_FORMAT(x # note\n, '%Y')"
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn sqlite_values() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        for (mask, value, expected) in [
            ("YYYY-MM", Some("2012-07-03 11:00:00"), Some("2012-07")),
            ("DD/MM/YYYY", Some("2024-02-29"), Some("29/02/2024")),
            // The ISO week year is 2025 for the first date and 2020 for the second.
            ("YYYY-MM-DD", Some("2024-12-30"), Some("2024-12-30")),
            ("YYYY-MM-DD", Some("2021-01-01"), Some("2021-01-01")),
            (
                r#"YYYY-MM-DD"T"HH24:MI:SS"#,
                Some("2024-12-31 23:05:09"),
                Some("2024-12-31T23:05:09"),
            ),
            (
                r#"YYYY" 100% l'anno %Y""#,
                Some("2024-01-01"),
                Some("2024 100% l'anno %Y"),
            ),
            ("YYYY", None, None),
        ] {
            let call = DateTimeMask::parse(mask)
                .unwrap()
                .sql("?1", Dialect::Sqlite);
            let result: Option<String> = db
                .query_row(&format!("SELECT {call}"), [value], |row| row.get(0))
                .unwrap();
            assert_eq!(result.as_deref(), expected, "{mask}");
        }
    }
}
