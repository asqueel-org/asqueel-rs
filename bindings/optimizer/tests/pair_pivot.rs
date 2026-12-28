use asqueel_optimizer::{inspect_with_keys, Keys};
const Q: &str = include_str!("c14.sql");
fn keys() -> Keys {
    let mut k = Keys::default();
    k.insert_date("invc", "invc_invoice", "date");
    k
}
#[test]
fn one_group_for_both_years() {
    let r = inspect_with_keys(Q, &keys()).unwrap();
    assert_eq!(r["rule"], "filtered_measures");
    let sql = r["after"]["sql"].as_str().unwrap();
    assert_eq!(sql.matches("invc_invoice_row").count(), 1);
    assert_eq!(sql.matches("SUM(COALESCE").count(), 2);
    assert!(!sql.contains("DISTINCT"));
    assert_eq!(
        inspect_with_keys(sql, &keys()).unwrap()["rule"],
        "unchanged"
    );
}

#[test]
fn keep_unknown_dates_and_non_equivalent_joins_unchanged() {
    assert_eq!(
        inspect_with_keys(Q, &Keys::default()).unwrap()["rule"],
        "unchanged"
    );
    for sql in [
        Q.replacen("customer_id", "other_id", 1),
        Q.replacen("invoice_id", "other_invoice", 1),
        Q.replacen("\"invc_invoice\"", "\"old_invoice\"", 1),
        Q.replacen("LEFT JOIN", "INNER JOIN", 1),
        Q.replacen(" = 2024", " = 2023", 1),
        Q.replace("IS NOT NULL", "IS NULL"),
        Q.replace("COALESCE(\"t0_t0\".\"tot_price\",0)", "random()"),
        Q.replace("SELECT DISTINCT", "SELECT"),
        Q.replace(" IN (2024,2025)", " IN (2024,2025,2026)"),
        Q.replacen(" = 2025", " = 2025 AND true", 1),
    ] {
        assert_ne!(sql, Q);
        assert_eq!(
            inspect_with_keys(&sql, &keys()).unwrap()["after"]["sql"],
            sql
        );
    }
}

#[test]
fn non_adjacent_years_do_not_include_the_gap() {
    let q = Q.replace("2024", "2021");
    let r = inspect_with_keys(&q, &keys()).unwrap();
    let sql = r["after"]["sql"].as_str().unwrap();
    assert_eq!(r["rule"], "filtered_measures");
    assert!(sql.contains("DATE '2022-01-01'") && sql.contains(" OR "));
    assert_eq!(sql.matches("FILTER (WHERE").count(), 4);
}
