//! Read compilers: the base algorithm and the SQL forms that each backend changes.
//!
//! Port of Python `QueryCompiler` (compiler.py) and `PostgresQueryCompiler`
//! (postgres_compiler.py). The composition algorithm is the same on every
//! backend. A backend compiler overrides only the methods below.
use crate::{composition::SqlQuery, Error, SelectPlan};

/// The methods of Python `QueryCompiler` that a backend compiler can override.
pub trait QueryCompiler: Sync {
    /// Compile a query on a query or a set operation; the same algorithm on every backend.
    fn compose_select(&self, query: &SqlQuery<'_>, count: bool) -> Result<SelectPlan, Error> {
        crate::composition::compile_composition(self, query, count)
    }

    /// An unquoted output name as the outer SELECT of a composition sees it.
    fn output_name(&self, name: &str) -> String {
        name.to_owned()
    }

    /// One branch of UNION, INTERSECT or EXCEPT.
    /// A derived table keeps the ORDER BY and LIMIT of the branch.
    fn set_operand(&self, sql: &str) -> String {
        format!("SELECT * FROM ({sql}) AS \"branch\"")
    }

    /// The maximum length in bytes of an output name. None means no limit.
    fn max_name_length(&self) -> Option<usize> {
        None
    }

    /// Compute correlated aggregates on the same correlation once, in one LEFT JOIN LATERAL.
    /// Only the PostgreSQL read context of Python has this attribute.
    fn share_aggregates(&self) -> bool {
        false
    }
}

/// Python `QueryCompiler`: the portable SQL forms.
pub struct BaseQueryCompiler;

impl QueryCompiler for BaseQueryCompiler {}

/// Python `PostgresQueryCompiler` with its `_PostgresContext`.
pub struct PostgresQueryCompiler {
    /// Python `_PostgresContext.share_aggregates`. False keeps the scalar subqueries.
    pub share_aggregates: bool,
}

impl QueryCompiler for PostgresQueryCompiler {
    fn output_name(&self, name: &str) -> String {
        // PostgreSQL folds unquoted output names before the outer SELECT sees them.
        name.to_lowercase()
    }

    fn set_operand(&self, sql: &str) -> String {
        format!("({sql})")
    }

    fn max_name_length(&self) -> Option<usize> {
        // PostgreSQL truncates longer identifiers.
        Some(63)
    }

    fn share_aggregates(&self) -> bool {
        self.share_aggregates
    }
}

pub(crate) static BASE: BaseQueryCompiler = BaseQueryCompiler;
pub(crate) static RAW_POSTGRES: PostgresQueryCompiler = PostgresQueryCompiler {
    share_aggregates: false,
};
pub(crate) static POSTGRES: PostgresQueryCompiler = PostgresQueryCompiler {
    share_aggregates: true,
};
