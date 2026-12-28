use asqueel_optimizer::inspect_candidate;

const SQL: &str = "SELECT p.id AS id,
 (SELECT COUNT(*) AS n FROM work x WHERE x.owner=p.id) AS n,
 (SELECT SUM(y.cost) AS s FROM work y WHERE p.id=y.owner AND EXTRACT(YEAR FROM y.day)=2026) AS total
 FROM people p ORDER BY p.id";
#[test]
fn independent_aliases_and_reversed_correlation() {
    let r = inspect_candidate(SQL).unwrap();
    assert_eq!(r["rule"], "grouped_measures");
    let q = r["after"]["sql"].as_str().unwrap();
    assert!(
        q.contains("SUM(x.cost)") && q.contains("FROM x.day") && !q.contains("y."),
        "{q}"
    );
}
#[test]
fn refuse_other_sources_and_escaped_fields() {
    for s in [
        SQL.replace("work y", "audit y"),
        SQL.replace("y.owner", "y.other"),
        SQL.replace("y.cost", "x.cost"),
        SQL.replace("y.day", "p.day"),
        SQL.replace("work y", "work y TABLESAMPLE SYSTEM(10)"),
    ] {
        let r = inspect_candidate(&s).unwrap();
        assert_eq!(r["rule"], "unchanged", "{s}");
    }
}
#[test]
fn reverse_nested_dependency() {
    use asqueel_optimizer::{inspect_with_keys, Keys};
    let mut k = Keys::default();
    for t in ["invc_invoice", "invc_invoice_row", "invc_product"] {
        k.insert("invc", t, "id");
    }
    let orig = include_str!("c20.sql");
    let rev = orig.replace(
        r#""t0_t0_t0"."invoice_id"="t0_t0"."id""#,
        r#""t0_t0"."id"="t0_t0_t0"."invoice_id""#,
    );
    assert_ne!(orig, rev);
    let apply = |s| inspect_with_keys(s, &k).unwrap();
    let v = apply(&rev);
    assert_eq!(v["rule"], "shared_choices");
    assert_eq!(apply(orig)["after"]["sql"], v["after"]["sql"]);
}
