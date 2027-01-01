//! Result types of `+` and `-` on temporal operands.
//!
//! The rules describe the value that the backend returns. They do not rewrite SQL.
//!
//! - A day count is the signed number of calendar boundaries between two dates.
//! - A duration is an interval between two instants and keeps the time component.
//!   It has no public dtype code, so `Outcome::dtype` returns `None` for it.
//! - A time zone changes a duration at execution. It does not change the result type.
//! - `Unknown` means that the dtype codes do not prove one result.
//! - `Refused` means that the operator gives no day count and no duration.
//!
//! A NULL value in a typed operand does not change the result type.
//! H and HZ never give a proven type. MySQL and SQLite refuse them as they refuse dates.
use crate::Dialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operator {
    Add,
    Subtract,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operand<'a> {
    /// A normalized dtype code. An unrecognized code acts as `Unknown`.
    Dtype(&'a str),
    /// An interval value, or the `INTERVAL n unit` syntax of MySQL.
    Duration,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome<'a> {
    /// No operand is temporal. The numeric rules of the caller apply.
    NotTemporal,
    /// A date or a timestamp.
    Dtype(&'a str),
    /// Whole days, with the integer dtype code that the backend returns.
    DayCount(&'static str),
    /// A native interval.
    Duration,
    Unknown,
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The backend has no operator for these operands.
    NoOperator,
    /// The backend cannot represent a duration value.
    NoDurationType,
    /// MySQL calculates with YYYYMMDD or YYYYMMDDHHMMSS numbers.
    NumericEncoding,
    /// SQLite calculates with the numeric prefix of the stored text.
    TextPrefix,
}

impl Refusal {
    pub fn message(self) -> &'static str {
        match self {
            Self::NoOperator => "The database has no operator for these temporal operands",
            Self::NoDurationType => {
                "The database has no duration type; use a difference function with an explicit unit"
            }
            Self::NumericEncoding => {
                "MySQL uses dates as YYYYMMDD numbers here; use DATEDIFF, TIMESTAMPDIFF or INTERVAL"
            }
            Self::TextPrefix => {
                "SQLite uses the numeric prefix of date text here; use julianday or date modifiers"
            }
        }
    }
}

impl<'a> Outcome<'a> {
    /// The public dtype code. A duration has none.
    pub fn dtype(self) -> Option<&'a str> {
        match self {
            Self::Dtype(code) => Some(code),
            Self::DayCount(code) => Some(code),
            _ => None,
        }
    }

    /// The operand for an enclosing expression or a derived query.
    pub fn operand(self) -> Operand<'a> {
        match self {
            Self::Duration => Operand::Duration,
            _ => self.dtype().map_or(Operand::Unknown, Operand::Dtype),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind<'a> {
    Date,
    /// DH, or DT whose time zone is not specified. Keeps the declared code.
    Timestamp(&'a str),
    /// DHZ.
    Zoned,
    Time,
    /// At most 32 bits.
    Int,
    /// A 64-bit integer, a decimal or a float.
    Number,
    Duration,
    /// Text or boolean.
    Other,
    Unknown,
}
use Kind::*;

impl<'a> Operand<'a> {
    fn kind(self) -> Kind<'a> {
        match self {
            Self::Duration => Duration,
            Self::Unknown => Unknown,
            Self::Dtype(code) => match code {
                "D" => Date,
                "DH" | "DT" => Timestamp(code),
                "DHZ" => Zoned,
                "H" | "HZ" => Time,
                "I" | "serial4" => Int,
                "L" | "serial" | "N" | "R" | "F" => Number,
                "A" | "C" | "T" | "B" => Other,
                _ => Unknown,
            },
        }
    }
}

impl Kind<'_> {
    /// A date is the midnight instant when the other operand has a time.
    fn is_instant(self) -> bool {
        matches!(self, Date | Timestamp(_) | Zoned)
    }

    fn is_temporal(self) -> bool {
        self.is_instant() || matches!(self, Time | Duration)
    }
}

/// Resolve `left operator right` for one dialect.
pub(super) fn arithmetic<'a>(
    dialect: Dialect,
    left: Operand<'a>,
    operator: Operator,
    right: Operand<'a>,
) -> Outcome<'a> {
    let (left, right) = (left.kind(), right.kind());
    if !left.is_temporal() && !right.is_temporal() {
        return if left == Unknown || right == Unknown {
            Outcome::Unknown
        } else {
            Outcome::NotTemporal
        };
    }
    match dialect {
        Dialect::Postgres => postgres(left, operator, right),
        Dialect::DuckDb => duckdb(left, operator, right),
        Dialect::Mysql => mysql(left, operator, right),
        Dialect::Sqlite => sqlite(left, right),
        Dialect::Mssql => mssql(left, operator, right),
    }
}

fn postgres<'a>(left: Kind<'a>, operator: Operator, right: Kind<'a>) -> Outcome<'a> {
    use Operator::*;
    match (left, operator, right) {
        // Text literals reach PostgreSQL without a type, so text proves nothing.
        (Time | Other | Unknown, _, _) | (_, _, Time | Other | Unknown) => Outcome::Unknown,
        (Date, Subtract, Date) => Outcome::DayCount("I"),
        // The operator takes a 32-bit integer. There is no implicit cast from bigint.
        (Date, _, Int) | (Int, Add, Date) => Outcome::Dtype("D"),
        (_, Subtract, _) if left.is_instant() && right.is_instant() => Outcome::Duration,
        _ => with_interval(left, operator, right),
    }
}

fn duckdb<'a>(left: Kind<'a>, operator: Operator, right: Kind<'a>) -> Outcome<'a> {
    use Operator::*;
    match (left, operator, right) {
        (Time | Other | Unknown, _, _) | (_, _, Time | Other | Unknown) => Outcome::Unknown,
        (Date, Subtract, Date) => Outcome::DayCount("L"),
        (Date, _, Int) | (Int, Add, Date) => Outcome::Dtype("D"),
        (Date | Duration, _, Number) | (Number, _, Date | Duration) => Outcome::Unknown,
        (Duration, _, Int) | (Int, _, Duration) => Outcome::Unknown,
        (_, Subtract, _) if left.is_instant() && right.is_instant() => {
            // An implicit cast between local and zoned values is not proven.
            if (left == Zoned) == (right == Zoned) {
                Outcome::Duration
            } else {
                Outcome::Unknown
            }
        }
        _ => with_interval(left, operator, right),
    }
}

/// The interval operators that PostgreSQL and DuckDB share.
fn with_interval<'a>(left: Kind<'a>, operator: Operator, right: Kind<'a>) -> Outcome<'a> {
    match (left, operator, right) {
        (Duration, _, Duration) => Outcome::Duration,
        // A date plus an interval is a timestamp, also for whole days.
        (Date, _, Duration) | (Duration, Operator::Add, Date) => Outcome::Dtype("DH"),
        (Timestamp(code), _, Duration) | (Duration, Operator::Add, Timestamp(code)) => {
            Outcome::Dtype(code)
        }
        (Zoned, _, Duration) | (Duration, Operator::Add, Zoned) => Outcome::Dtype("DHZ"),
        _ => Outcome::Refused(Refusal::NoOperator),
    }
}

fn mysql<'a>(left: Kind<'a>, operator: Operator, right: Kind<'a>) -> Outcome<'a> {
    match (left, operator, right) {
        // INTERVAL is syntax beside a date expression. It is not a value.
        (Duration, _, Duration) | (Duration, Operator::Subtract, _) => {
            Outcome::Refused(Refusal::NoDurationType)
        }
        (Timestamp(code), _, Duration) | (Duration, _, Timestamp(code)) => Outcome::Dtype(code),
        // The interval unit selects DATE or DATETIME for a date.
        // The result for a DHZ value loses the TIMESTAMP type.
        (Duration, _, _) | (_, _, Duration) => Outcome::Unknown,
        (Unknown, _, _) | (_, _, Unknown) => Outcome::Unknown,
        _ => Outcome::Refused(Refusal::NumericEncoding),
    }
}

fn sqlite<'a>(left: Kind<'a>, right: Kind<'a>) -> Outcome<'a> {
    match (left, right) {
        (Duration, _) | (_, Duration) => Outcome::Refused(Refusal::NoDurationType),
        (Unknown, _) | (_, Unknown) => Outcome::Unknown,
        _ => Outcome::Refused(Refusal::TextPrefix),
    }
}

fn mssql<'a>(left: Kind<'a>, operator: Operator, right: Kind<'a>) -> Outcome<'a> {
    use Operator::*;
    match (left, operator, right) {
        (Duration, _, _) | (_, _, Duration) => Outcome::Refused(Refusal::NoDurationType),
        (Time | Other | Unknown, _, _) | (_, _, Time | Other | Unknown) => Outcome::Unknown,
        // DH does not distinguish legacy datetime, which adds days, from datetime2.
        (Timestamp(_), _, Int | Number)
        | (Int | Number, _, Timestamp(_))
        | (Timestamp(_), Add, Timestamp(_)) => Outcome::Unknown,
        (Date, Subtract, Date) => Outcome::Refused(Refusal::NoOperator),
        // Legacy datetime returns another datetime here. It is not a duration.
        (_, Subtract, _) if left.is_instant() && right.is_instant() => {
            Outcome::Refused(Refusal::NoDurationType)
        }
        _ => Outcome::Refused(Refusal::NoOperator),
    }
}

#[cfg(test)]
mod tests {
    use super::Operator::{Add, Subtract};
    use super::{arithmetic, Operand, Operator, Outcome, Refusal};
    use crate::Dialect::{self, *};

    const DIALECTS: [Dialect; 5] = [Postgres, DuckDb, Mysql, Sqlite, Mssql];

    /// `INTERVAL` and `?` stand for operands that have no dtype code.
    fn operand(code: &str) -> Operand<'_> {
        match code {
            "INTERVAL" => Operand::Duration,
            "?" => Operand::Unknown,
            code => Operand::Dtype(code),
        }
    }

    fn resolve<'a>(dialect: Dialect, left: &'a str, op: Operator, right: &'a str) -> Outcome<'a> {
        arithmetic(dialect, operand(left), op, operand(right))
    }

    fn check(dialect: Dialect, cases: &[(&str, Operator, &str, Outcome<'_>)]) {
        for &(left, op, right, expected) in cases {
            assert_eq!(
                resolve(dialect, left, op, right),
                expected,
                "{dialect:?}: {left} {op:?} {right}"
            );
        }
    }

    #[test]
    fn postgres_separates_days_and_intervals() {
        let missing = Outcome::Refused(Refusal::NoOperator);
        check(
            Postgres,
            &[
                ("D", Subtract, "D", Outcome::DayCount("I")),
                ("DH", Subtract, "DH", Outcome::Duration),
                ("DHZ", Subtract, "DHZ", Outcome::Duration),
                ("DHZ", Subtract, "DH", Outcome::Duration),
                ("D", Subtract, "DHZ", Outcome::Duration),
                ("DH", Subtract, "D", Outcome::Duration),
                ("D", Add, "I", Outcome::Dtype("D")),
                ("I", Add, "D", Outcome::Dtype("D")),
                ("D", Subtract, "serial4", Outcome::Dtype("D")),
                ("D", Add, "L", missing),
                ("D", Add, "N", missing),
                ("I", Subtract, "D", missing),
                ("D", Add, "D", missing),
                ("DH", Add, "DH", missing),
                ("DH", Add, "I", missing),
                ("D", Add, "INTERVAL", Outcome::Dtype("DH")),
                ("INTERVAL", Add, "D", Outcome::Dtype("DH")),
                ("DH", Subtract, "INTERVAL", Outcome::Dtype("DH")),
                ("DT", Add, "INTERVAL", Outcome::Dtype("DT")),
                ("INTERVAL", Add, "DHZ", Outcome::Dtype("DHZ")),
                ("INTERVAL", Subtract, "DHZ", missing),
                ("INTERVAL", Subtract, "INTERVAL", Outcome::Duration),
                ("INTERVAL", Add, "I", missing),
            ],
        );
    }

    #[test]
    fn duckdb_counts_days_as_bigint() {
        check(
            DuckDb,
            &[
                ("D", Subtract, "D", Outcome::DayCount("L")),
                ("D", Add, "I", Outcome::Dtype("D")),
                ("D", Add, "L", Outcome::Unknown),
                ("D", Add, "INTERVAL", Outcome::Dtype("DH")),
                ("DH", Subtract, "D", Outcome::Duration),
                ("DHZ", Subtract, "DHZ", Outcome::Duration),
                ("DHZ", Subtract, "DH", Outcome::Unknown),
                ("DHZ", Add, "INTERVAL", Outcome::Dtype("DHZ")),
                ("INTERVAL", Add, "INTERVAL", Outcome::Duration),
                ("INTERVAL", Add, "I", Outcome::Unknown),
                ("DH", Add, "I", Outcome::Refused(Refusal::NoOperator)),
            ],
        );
    }

    #[test]
    fn mysql_never_reports_numeric_dates_as_days() {
        let encoded = Outcome::Refused(Refusal::NumericEncoding);
        let no_value = Outcome::Refused(Refusal::NoDurationType);
        check(
            Mysql,
            &[
                ("D", Subtract, "D", encoded),
                ("DH", Subtract, "DH", encoded),
                ("D", Subtract, "DHZ", encoded),
                ("D", Add, "I", encoded),
                ("D", Subtract, "T", encoded),
                ("H", Subtract, "H", encoded),
                ("D", Subtract, "?", Outcome::Unknown),
                ("DH", Add, "INTERVAL", Outcome::Dtype("DH")),
                ("INTERVAL", Add, "DH", Outcome::Dtype("DH")),
                ("INTERVAL", Subtract, "DH", no_value),
                ("D", Add, "INTERVAL", Outcome::Unknown),
                ("DHZ", Add, "INTERVAL", Outcome::Unknown),
                ("INTERVAL", Add, "INTERVAL", no_value),
            ],
        );
    }

    #[test]
    fn sqlite_never_reports_text_prefixes_as_days() {
        let prefix = Outcome::Refused(Refusal::TextPrefix);
        let no_value = Outcome::Refused(Refusal::NoDurationType);
        check(
            Sqlite,
            &[
                ("D", Subtract, "D", prefix),
                ("DHZ", Subtract, "DHZ", prefix),
                ("D", Add, "I", prefix),
                ("DH", Add, "INTERVAL", no_value),
                ("INTERVAL", Add, "INTERVAL", no_value),
                ("D", Subtract, "?", Outcome::Unknown),
            ],
        );
    }

    #[test]
    fn sql_server_has_no_duration() {
        let missing = Outcome::Refused(Refusal::NoOperator);
        let no_value = Outcome::Refused(Refusal::NoDurationType);
        check(
            Mssql,
            &[
                ("D", Subtract, "D", missing),
                ("D", Add, "I", missing),
                ("DHZ", Add, "I", missing),
                ("D", Add, "D", missing),
                ("DH", Subtract, "DH", no_value),
                ("DHZ", Subtract, "DHZ", no_value),
                ("D", Subtract, "DH", no_value),
                ("DH", Add, "INTERVAL", no_value),
                ("DH", Add, "I", Outcome::Unknown),
                ("DH", Add, "DH", Outcome::Unknown),
            ],
        );
    }

    #[test]
    fn non_temporal_and_unproven_operands() {
        for dialect in DIALECTS {
            check(
                dialect,
                &[
                    ("I", Subtract, "L", Outcome::NotTemporal),
                    ("T", Add, "N", Outcome::NotTemporal),
                    ("I", Add, "?", Outcome::Unknown),
                    ("?", Subtract, "?", Outcome::Unknown),
                    ("D", Subtract, "?", Outcome::Unknown),
                    ("DH", Subtract, "custom", Outcome::Unknown),
                ],
            );
        }
        for dialect in [Postgres, DuckDb, Mssql] {
            check(
                dialect,
                &[
                    ("D", Subtract, "T", Outcome::Unknown),
                    ("D", Add, "H", Outcome::Unknown),
                ],
            );
        }
    }

    #[test]
    fn only_native_interval_dialects_return_a_duration() {
        let codes = ["D", "DH", "DHZ", "DT", "H", "I", "L", "T", "INTERVAL", "?"];
        for dialect in [Mysql, Sqlite, Mssql] {
            for left in codes {
                for right in codes {
                    for op in [Add, Subtract] {
                        let result = resolve(dialect, left, op, right);
                        assert!(
                            !matches!(result, Outcome::Duration | Outcome::DayCount(_)),
                            "{dialect:?}: {left} {op:?} {right}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn nested_results_keep_the_duration() {
        let elapsed = resolve(Postgres, "DHZ", Subtract, "DHZ");
        assert_eq!(elapsed.dtype(), None);
        assert_eq!(
            arithmetic(Postgres, Operand::Dtype("DH"), Add, elapsed.operand()),
            Outcome::Dtype("DH")
        );
        let days = resolve(Postgres, "D", Subtract, "D");
        assert_eq!(days.dtype(), Some("I"));
        assert_eq!(
            arithmetic(Postgres, Operand::Dtype("D"), Add, days.operand()),
            Outcome::Dtype("D")
        );
        // DuckDB returns BIGINT, and DATE + BIGINT is not proven.
        let days = resolve(DuckDb, "D", Subtract, "D");
        assert_eq!(
            arithmetic(DuckDb, Operand::Dtype("D"), Add, days.operand()),
            Outcome::Unknown
        );
        let refused = resolve(Mysql, "D", Subtract, "D");
        assert_eq!(refused.dtype(), None);
        assert_eq!(refused.operand(), Operand::Unknown);
    }

    #[test]
    fn refusals_name_a_replacement() {
        assert!(Refusal::NumericEncoding.message().contains("DATEDIFF"));
        assert!(Refusal::TextPrefix.message().contains("julianday"));
        assert!(Refusal::NoDurationType.message().contains("explicit unit"));
    }
}
