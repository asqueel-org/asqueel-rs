use asqueel_optimizer::{inspect_with_keys, Keys};
const MIX: &str = include_str!("c08.sql");

#[test]
fn nested_pivot_preserves_consumers_and_date_scope() {
    let mut keys = Keys::default();
    for typed in [false, true] {
        if typed {
            keys.insert_date("invc", "invc_invoice", "date");
        }
        let p = inspect_with_keys(MIX, &keys).unwrap();
        assert_eq!(p["rule"], "filtered_measures");
        let s = p["after"]["sql"].as_str().unwrap();
        assert_eq!(s.matches("FROM \"invc\".\"invc_invoice\"").count(), 1);
        assert_eq!(s.matches("FILTER (WHERE").count(), 4);
        assert_eq!(s.matches(":read2_start").count(), 1);
        assert_eq!(s.contains("EXTRACT("), !typed);
        assert_eq!(s.contains("DATE '2026-01-01'"), typed);
        assert_eq!(s.matches("GROUP BY").count(), 2);
        assert_eq!(inspect_with_keys(s, &keys).unwrap()["rule"], "unchanged");
    }
}

#[test]
fn reject_unsafe_sources_or_partial_pivots() {
    for s in [
        format!("{MIX} LIMIT 10"),
        MIX.replacen("customer_id", "other_id", 1),
        MIX.replacen("MIN(", "random(", 1),
        MIX.replacen("= 2025", "= random()", 1),
        MIX.replacen("FROM (SELECT", "FROM LATERAL (SELECT", 1),
        MIX.replace(") AS \"t0\"\nWHERE", " LIMIT 2) AS \"t0\"\nWHERE"),
    ] {
        assert_ne!(s, MIX);
        assert_eq!(
            inspect_with_keys(&s, &Keys::default()).unwrap()["after"]["sql"],
            s
        );
    }
}
