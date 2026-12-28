use asqueel_optimizer::{inspect_with_keys, Keys};
const Q: &str = include_str!("c14.sql");
fn plan(q: &str, yes: bool) -> String {
    let mut k = Keys::default();
    k.insert_date("invc", "invc_invoice", "date");
    let r = inspect_with_keys(q, &k).unwrap();
    assert_eq!(r["rule"] == "filtered_measures", yes);
    let s = r["after"]["sql"].as_str().unwrap();
    if yes {
        assert_eq!(inspect_with_keys(s, &k).unwrap()["rule"], "unchanged");
    } else {
        assert_eq!(q, s)
    }
    s.to_string()
}
#[test]
fn different_aliases_swapped_equality_and_domain() {
    let q = Q
        .replacen("t0_t0", "detail", 4)
        .replacen("t0_t1", "header", 4)
        .replace(
            r#"(("detail"."invoice_id")="header"."id")"#,
            r#"("header"."id"="detail"."invoice_id")"#,
        )
        .replace("IN (2024,2025)", "IN (2025,2024)");
    assert!(q.contains("\"header\".\"id\"=\"detail\""));
    assert!(q.contains("t0_t1") && q.contains("t0_t0"));
    let r = plan(&q, true);
    assert!(!r.contains("t0_t1") && !r.contains("t0_t0"));
}
const SELF:&str="SELECT DISTINCT p.team AS team,m.id AS boss,
 (SELECT SUM(s.cost) AS n FROM staff AS s LEFT JOIN staff AS b ON s.boss=b.id AND b.region=s.region WHERE s.team=p.team AND b.id=m.id AND s.status=:a) AS old,
 (SELECT COUNT(*) AS n FROM staff AS e LEFT JOIN staff AS f ON e.region=f.region AND f.id=e.boss WHERE f.id=m.id AND :b=e.status AND p.team=e.team) AS new
 FROM staff AS p LEFT JOIN staff AS m ON p.boss=m.id AND p.region=m.region WHERE m.id IS NOT NULL AND p.team IS NOT NULL AND (p.status=:a OR p.status=:b)";
#[test]
fn roles_and_composite_join() {
    assert_eq!(plan(SELF, true).matches("JOIN staff").count(), 1);
    for other in [
        SELF.replace("f.id=m.id", "e.id=m.id"),
        SELF.replace("p.boss=m.id", "m.boss=p.id"),
        SELF.replace("e.region=f.region AND ", ""),
        SELF.replace("e.region=f.region", "e.region=f.zip"),
        SELF.replace("LEFT JOIN staff AS m", "INNER JOIN staff AS m"),
        SELF.replace(":b=e.status", ":b=f.status"),
        SELF.replace("staff AS f", "archive AS f"),
        SELF.replace("m.id IS NOT NULL AND ", ""),
        SELF.replace("p.status=:b", "p.status=:c"),
    ] {
        assert_ne!(SELF, other);
        plan(&other, false);
    }
}
#[test]
fn joined_sources_with_consistent_inner_joins() {
    let q = SELF.replace("LEFT JOIN", "INNER JOIN");
    assert!(plan(&q, true).contains("JOIN staff"));
}
#[test]
fn distinct_bindings_across_measures() {
    let q = include_str!("c08.sql").replacen("t0_t0", "first_event", 3);
    let r = plan(&q, true);
    assert!(!r.contains("t0_t0"));
}
