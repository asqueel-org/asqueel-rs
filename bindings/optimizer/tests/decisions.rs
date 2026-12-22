use asqueel_optimizer::{Mode, PostgresRule};
const SQL: &str = include_str!("c18.sql");

#[test]
fn explicit_modes() {
    let rule = PostgresRule::for_reviewed_exists(SQL).unwrap();
    let off = rule.evaluate(SQL, Mode::Off);
    assert_eq!(off.execution_sql(), SQL);
    assert!(off.candidate.is_none());
    let observe = rule.evaluate(SQL, Mode::Observe);
    assert_eq!(observe.execution_sql(), SQL);
    let active = rule.evaluate(SQL, Mode::On);
    assert_eq!(observe.candidate.as_deref(), Some(active.execution_sql()));
    let new = active.execution_sql();
    assert!(new.contains("SELECT DISTINCT"));
    assert!(!new.contains("EXISTS"));
    assert_eq!(new.matches(":before").count(), 2);
    assert_eq!(rule.evaluate(new, Mode::On).execution_sql(), new);
}

#[test]
fn fail_closed_for_other_shapes() {
    let rule = PostgresRule::for_reviewed_exists(SQL).unwrap();
    for sql in [
        format!("{SQL} LIMIT 20"),
        format!("{SQL} LIMIT 1"),
        format!("{SQL} OFFSET 4"),
        format!("{SQL} FOR UPDATE"),
        format!("{SQL}; SELECT 2"),
        format!("/* hint */ {SQL}"),
        format!("-- trace\n{SQL}"),
        SQL.replace("EXISTS", "NOT EXISTS"),
        SQL.replace(":before", ":other"),
        SQL.replace(" AND ", " OR "),
        SQL.replace("= ", "<> "),
        SQL.replace(":before) )", ":before) LIMIT 0 )"),
        "DELETE FROM example".to_string(),
        "SELECT (".to_string(),
    ] {
        let out = rule.evaluate(&sql, Mode::On);
        assert_eq!(out.execution_sql(), sql);
        assert!(out.candidate.is_none());
    }
}

#[test]
fn structural_match_and_registration_limits() {
    let rule = PostgresRule::for_reviewed_exists(SQL).unwrap();
    assert!(rule
        .evaluate(&SQL.replace("SELECT", "select  "), Mode::On)
        .candidate
        .is_some());
    for sql in [
        format!("{SQL} LIMIT 1"),
        SQL.replace("EXISTS", "NOT EXISTS"),
        SQL.replace(":before) )", ":before) LIMIT 0 )"),
        SQL.replace(" AND ", " OR "),
    ] {
        assert!(PostgresRule::for_reviewed_exists(&sql).is_none());
    }
}
