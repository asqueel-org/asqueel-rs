use asqueel_optimizer::{inspect_plan, Keys, Plan};
const PIVOT: &str = include_str!("c03.sql");
const RANK: &str = include_str!("c02.sql");
const STATES: &str = include_str!("c16.sql");
fn keys() -> Keys {
    let mut k = Keys::default();
    k.insert_date("invc", "invc_invoice", "date");
    k.insert("invc", "invc_customer", "id");
    k
}
fn after(sql: &str, k: &Keys, plan: Plan) -> String {
    let r = inspect_plan(sql, k, plan).unwrap();
    let s = r["after"]["sql"].as_str().unwrap();
    assert_eq!(inspect_plan(s, k, Plan::Auto).unwrap()["after"]["sql"], s);
    s.to_string()
}
#[test]
fn typed_years_only() {
    let k = keys();
    let s = after(PIVOT, &k, Plan::Auto);
    assert_eq!(s.matches(">= DATE").count(), 8);
    assert_eq!(s.matches("< DATE").count(), 8);
    assert!(s.contains("DATE '2026-01-01'"));
    assert!(!s.contains("EXTRACT"));
    let mut wrong = Keys::default();
    wrong.insert_date("invc", "other", "date");
    for untyped in [wrong, Keys::default()] {
        assert_eq!(
            after(PIVOT, &untyped, Plan::Auto)
                .matches("EXTRACT")
                .count(),
            8
        );
    }
    for year in ["0", "9999", "10000"] {
        let s = after(
            &PIVOT.replace("= 2022", &format!("= {year}")),
            &k,
            Plan::Auto,
        );
        assert_eq!(s.matches("EXTRACT").count(), 2);
    }
    let s = after(&PIVOT.replace("= 2022", "= 1"), &k, Plan::Auto);
    assert!(s.contains("DATE '0001-01-01'"));
}
#[test]
fn cardinality_before_limit() {
    let k = keys();
    for (sql, lat) in [(PIVOT, false), (STATES, true), (RANK, false)] {
        assert_eq!(after(sql, &k, Plan::Auto).contains("LATERAL"), lat);
        assert!(after(sql, &k, Plan::Lateral).contains("LATERAL"));
        assert!(!after(sql, &k, Plan::Global).contains("LATERAL"));
    }
    for n in [1, 20] {
        let sql = format!("{PIVOT} LIMIT {n}");
        assert!(!after(&sql, &k, Plan::Auto).contains("LATERAL"));
        let desc = format!("{PIVOT} DESC LIMIT {n}");
        assert!(after(&desc, &k, Plan::Auto).contains("LATERAL"));
        assert_eq!(after(&sql, &Keys::default(), Plan::Auto), sql);
    }
    let sql = PIVOT.replace("ORDER BY", "WHERE \"t0\".\"id\" = :key ORDER BY");
    assert!(after(&sql, &k, Plan::Auto).contains("LATERAL"));
    assert!(!after(&sql.replace("= :key", ">= :key"), &k, Plan::Auto).contains("LATERAL"));
    for tail in ["LIMIT 1 OFFSET 2", "LIMIT 1 FOR UPDATE"] {
        let sql = format!("{PIVOT} {tail}");
        assert_eq!(after(&sql, &k, Plan::Auto), sql);
    }
}
