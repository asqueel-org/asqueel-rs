//! The meaning of a query. These types contain no sentence in any language.
//!
//! Text fields hold model labels, SQL names, parameter names or authored SQL.

/// The rows that a query returns.
pub(super) enum Reading {
    Select(Box<Select>),
    Set {
        operator: &'static str,
        left: Box<Reading>,
        right: Box<Reading>,
    },
    /// A CTE. Only its first use holds the definition.
    Shared {
        name: String,
        rows: Option<Box<Reading>>,
    },
    /// A stored result, with its column names.
    Stored(Vec<String>),
}

pub(super) enum Origin {
    Table(String),
    Query(Box<Reading>),
}

pub(super) struct Select {
    pub origin: Origin,
    pub columns: Vec<Column>,
    /// An output value can produce more than one row.
    pub expands: bool,
    /// An aggregate without grouping produces one row.
    pub single: bool,
    /// An output value comes from a linked record.
    pub linked: bool,
    pub filters: Vec<Filter>,
    pub grouping: Option<Grouping>,
    pub having: Option<Expr>,
    pub distinct: bool,
    pub order: Vec<Sort>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub lock: Option<Lock>,
}

pub(super) struct Column {
    pub label: Option<String>,
    pub value: Expr,
}

pub(super) enum Filter {
    Condition(Expr),
    NotDeleted(Expr),
    NotDraft(Expr),
    /// The environment keys are `current_<path>` and `allowed_<path>`.
    Partition {
        field: Expr,
        path: String,
    },
}

pub(super) struct Grouping {
    pub form: Form,
    /// One item for each dimension, or for each set of `Form::Sets`.
    pub items: Vec<Vec<Expr>>,
}

#[derive(Clone, Copy)]
pub(super) enum Form {
    Plain,
    Rollup,
    Cube,
    Sets,
}

pub(super) enum Lock {
    Wait,
    Fail,
    Skip,
}

pub(super) struct Sort {
    pub value: Expr,
    pub descending: bool,
    pub nulls_first: Option<bool>,
}

/// The source of the value of a parameter. The value itself is never kept.
#[derive(Clone, Copy)]
pub(super) enum Binding {
    Supplied,
    Missing,
    Environment,
    /// The value names a model expression, as `$field` or `@relation.field`.
    Expression,
    /// A variable that the model declares.
    Model,
}

#[derive(Clone, Copy)]
pub(super) enum Comparison {
    Equal,
    Different,
    Less,
    AtMost,
    Greater,
    AtLeast,
}

pub(super) enum Test {
    Null,
    True,
    False,
    DifferentOrNull(Box<Expr>),
    In(Vec<Expr>),
    Between(Box<Expr>, Box<Expr>),
    Like {
        pattern: Box<Expr>,
        escape: Option<Box<Expr>>,
        insensitive: bool,
    },
}

pub(super) enum Bound {
    First,
    Before(Box<Expr>),
    Current,
    After(Box<Expr>),
    Last,
}

pub(super) struct Frame {
    pub unit: String,
    pub start: Bound,
    pub end: Bound,
}

/// Records that a relation path reaches from one record.
#[derive(Default)]
pub(super) struct Rows {
    pub target: String,
    pub path: Vec<Step>,
    pub conditions: Vec<Expr>,
    pub order: Vec<Sort>,
    pub limit: Option<String>,
    pub offset: Option<String>,
}

pub(super) struct Step {
    pub name: String,
    pub target: String,
    pub link: Link,
    pub insensitive: bool,
}

pub(super) enum Link {
    /// The column of the current record that refers to the target.
    Forward(String),
    /// The column of the target that refers to the current record.
    Inverse(String),
    /// The model declares a join condition.
    Declared,
    /// A virtual relation.
    Selection(Box<Rows>),
    /// A recursive relation, with the path to the next record.
    Recursive(Box<Rows>, Vec<Step>),
}

pub(super) enum Expr {
    Field {
        steps: Vec<Step>,
        name: String,
    },
    /// `#THIS.column`.
    Outer(String),
    ScalarRead {
        table: String,
        projection: Box<Expr>,
        condition: Box<Expr>,
    },
    /// A column of the inner rows, or a result column.
    Output(String),
    Position(String),
    Parameter(String, Binding),
    /// A value of a structured filter.
    Supplied,
    Literal(String),
    /// A literal with a type, such as `DATE '2012-01-01'`.
    Typed(String, String),
    Null,
    Bool(bool),
    Not(Box<Expr>),
    All(Vec<Expr>),
    Any(Vec<Expr>),
    Compare(Comparison, Box<Expr>, Box<Expr>),
    /// Compare with each value (`true`) or with one value (`false`) of a list.
    Quantified(Comparison, Box<Expr>, bool, Box<Expr>),
    Check {
        subject: Box<Expr>,
        test: Test,
        negated: bool,
    },
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Negative(Box<Expr>),
    Tuple(Vec<Expr>),
    Case {
        operand: Option<Box<Expr>>,
        branches: Vec<(Expr, Expr)>,
        otherwise: Option<Box<Expr>>,
    },
    Cast(Box<Expr>, String),
    Extract(String, Box<Expr>),
    Slice(Box<Expr>, String),
    Call(String, Vec<Expr>),
    Aggregate {
        function: String,
        distinct: bool,
        values: Vec<Expr>,
        order: Vec<Sort>,
        filter: Option<Box<Expr>>,
    },
    Window {
        function: Box<Expr>,
        partition: Vec<Expr>,
        order: Vec<Sort>,
        frame: Option<Frame>,
    },
    Exists(Rows),
    /// An aggregate over the records of a relation.
    Related {
        function: String,
        distinct: bool,
        values: Vec<Expr>,
        rows: Rows,
        /// The order in which the aggregate reads `rows`, after their limit.
        order: Vec<Sort>,
    },
    /// A value of the first record of a relation.
    Choice {
        rows: Rows,
        value: Box<Expr>,
    },
    InRange(Box<Expr>, Box<Expr>, Box<Expr>),
    Period(Box<Expr>, String),
    Environment(String),
    /// Authored SQL without an explanation.
    Opaque(String),
}

/// A virtual column that the query reads.
pub(super) struct Definition {
    pub key: (String, String),
    pub aggregated: bool,
    pub expands: bool,
    pub linked: bool,
    pub owner: String,
    pub name: String,
    pub value: Option<Expr>,
}

/// The reason why a description is not complete.
#[derive(PartialEq)]
pub(super) enum Issue {
    Fragment(String),
    Function(String),
    JoinCondition(String),
    Definition(String),
    Catalog(String),
    Stored,
}
