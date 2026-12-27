use asqueel_optimizer::{inspect_with_keys, Keys};
const PRODUCT: &str = include_str!("c04.sql");
const UNITS: &str = include_str!("c05.sql");
const INVOICES: &str = include_str!("c20.sql");
fn keys() -> Keys {
    let mut keys = Keys::default();
    for t in ["invc_invoice", "invc_invoice_row", "invc_product"] {
        keys.insert("invc", t, "id");
    }
    keys
}
#[test]
fn shared_rows_and_nested_dependencies() {
    for (sql, n) in [(PRODUCT, 1), (UNITS, 1), (INVOICES, 3)] {
        let r = inspect_with_keys(sql, &keys()).unwrap();
        assert_eq!(r["rule"], "shared_choices");
        let s = r["after"]["sql"].as_str().unwrap();
        assert_eq!(s.matches("LIMIT 1").count(), n);
        assert_eq!(s.matches("LEFT JOIN LATERAL").count(), n);
        assert_eq!(inspect_with_keys(s, &keys()).unwrap()["rule"], "unchanged");
    }
}
#[test]
fn require_physical_proofs() {
    for sql in [PRODUCT, INVOICES] {
        assert_eq!(
            inspect_with_keys(sql, &Keys::default()).unwrap()["rule"],
            "unchanged"
        );
    }
}
#[test]
fn never_merge_distinct_choices() {
    for sql in [
        UNITS.replacen("DESC NULLS LAST", "ASC NULLS LAST", 1),
        UNITS.replacen("DESC NULLS LAST", "DESC NULLS FIRST", 1),
        UNITS.replace(", \"t0_q_d0\".\"product_id\" ASC NULLS LAST", ""),
        PRODUCT.replace(
            "LEFT JOIN \"invc\".\"invc_product\"",
            "INNER JOIN \"invc\".\"invc_product\"",
        ),
        INVOICES.replace("LIMIT 1", "LIMIT 2"),
        INVOICES.replace("\"id\" DESC NULLS LAST", "\"date\" DESC NULLS LAST"),
        INVOICES.replace("\"t0_t0\".\"total\" AS", "random() AS"),
        format!("{UNITS} FOR UPDATE"),
    ] {
        let r = inspect_with_keys(&sql, &keys()).unwrap();
        assert_eq!(r["rule"], "unchanged", "{sql}");
        assert_eq!(r["after"]["sql"], sql);
    }
}

#[test]
fn lookup_follows_limit_and_uses_a_fresh_alias() {
    let r = inspect_with_keys(PRODUCT, &keys()).unwrap();
    let sql = r["after"]["sql"].as_str().unwrap();
    assert!(sql.find("LIMIT 1").unwrap() < sql.find("invc_product").unwrap());
    assert_eq!(sql.matches("invc_product").count(), 1);
    assert!(!sql.contains("t0_q_d1"));
}

const FORMULA: &str = include_str!("formula_key.sql");

#[test]
fn formula_key_is_chosen_once_and_projected_before_the_lookup() {
    for suffix in ["", " LIMIT 1", " LIMIT 20"] {
        let q = format!("{FORMULA}{suffix}");
        let plan = inspect_with_keys(&q, &keys()).unwrap();
        assert_eq!(plan["rule"], "shared_choices");
        let s = plan["after"]["sql"].as_str().unwrap();
        assert_eq!(s.matches("SUM(").count(), 1);
        assert_eq!(s.matches("GROUP BY").count(), 1);
        assert_eq!(s.matches("LEFT JOIN LATERAL").count(), 1);
        assert_eq!(s.matches("__asql_key.\"product_id\"").count(), 2);
        assert!(s.ends_with(suffix));
        assert_eq!(inspect_with_keys(s, &keys()).unwrap()["rule"], "unchanged");
    }
}

#[test]
fn formula_key_requires_identity_total_order_and_a_verified_lookup() {
    assert_eq!(
        inspect_with_keys(FORMULA, &Keys::default()).unwrap()["rule"],
        "unchanged"
    );
    for sql in [
        FORMULA.replacen(" DESC", " ASC", 1),
        FORMULA.replacen("customer_id", "other_id", 1),
        FORMULA.replace(" DESC, \"t0_t0\".\"product_id\"", " DESC"),
        FORMULA.replace("SUM(\"t0_t0\".\"tot_price\")", "random()"),
        FORMULA.replace("LIMIT 1", "LIMIT 2"),
        FORMULA.replace("\"t1\".\"id\"", "\"t1\".\"name\""),
        FORMULA.replace(
            "LEFT JOIN \"invc\".\"invc_product\"",
            "FULL JOIN \"invc\".\"invc_product\"",
        ),
        FORMULA.replace("\"t1\"", "\"__asql_key\""),
    ] {
        assert_ne!(sql, FORMULA);
        assert_eq!(
            inspect_with_keys(&sql, &keys()).unwrap()["after"]["sql"],
            sql
        );
    }
}
