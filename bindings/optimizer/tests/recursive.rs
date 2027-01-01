//! The optimizer parses the CTE of a recursive relation and does not rewrite it.
use asqueel_optimizer::inspect_candidate;

#[path = "../../../tests/support/recursive_matrix.rs"]
mod recursive_matrix;
use recursive_matrix::{cases, table, Test};

#[test]
fn recursive_relations_are_unchanged() -> Test {
    for raw in [false, true] {
        for case in cases() {
            let t = table("postgres", case.table)?;
            let t = if raw { t.into_raw_sql() } else { t };
            let sql = (case.build)(&t)?.sql;
            let plan = inspect_candidate(&sql).ok_or(case.name)?;
            assert_eq!(plan["rule"], "unchanged", "{}\n{sql}", case.name);
        }
    }
    Ok(())
}
