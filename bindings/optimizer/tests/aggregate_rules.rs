use asqueel_optimizer::inspect_candidate;

const MEASURES: &str = "SELECT c.id AS id,
 (SELECT COUNT(*) AS n FROM invoices i WHERE i.cid=c.id) AS n,
 (SELECT SUM(i.total) AS total FROM invoices i WHERE i.cid=c.id) AS total
 FROM customers c ORDER BY c.id";

#[test]
fn fold_grouped_and_filtered_measures() {
    for predicate in ["", " AND EXTRACT(YEAR FROM i.issued) = 2025"] {
        let text = MEASURES.replace("i.cid=c.id", &format!("c.id=i.cid{predicate}"));
        let r = inspect_candidate(&text).unwrap();
        assert_eq!(r["rule"], "grouped_measures");
        let s = r["after"]["sql"].as_str().unwrap();
        assert_eq!(s.matches("FROM invoices").count(), 1);
        assert_eq!(s.matches("COALESCE").count(), 1);
        assert_eq!(
            s.matches("FILTER").count(),
            if predicate.is_empty() { 0 } else { 2 }
        );
        assert_eq!(inspect_candidate(s).unwrap()["rule"], "unchanged");
    }
}
#[test]
fn reject_unsupported_correlations() {
    for q in [
        MEASURES.to_owned() + " LIMIT 10",
        MEASURES.to_owned() + " FOR UPDATE",
        MEASURES.replace("FROM customers c", "FROM customers c WHERE c.id=1"),
        MEASURES.replacen("i.cid=c.id", "i.other=c.id", 1),
        MEASURES.replace("i.cid=c.id", "i.cid=c.id AND i.total>c.minimum"),
        MEASURES.replace("SUM(i.total)", "SUM(random())"),
        MEASURES.replace("SUM(i.total)", "SUM(c.id)"),
        MEASURES.replace("i.cid=c.id", "i.cid=c.id LIMIT 0"),
        MEASURES.replace("SUM(i.total)", "SUM(DISTINCT i.total)"),
        MEASURES.replace("AS id", "AS __asql_group"),
    ] {
        let r = inspect_candidate(&q).unwrap();
        assert_eq!(r["rule"], "unchanged", "{q}");
        assert_eq!(r["before"], r["after"]);
    }
}
#[test]
fn rank_reuses_each_winner_in_join_and_projection() {
    let mut q = "SELECT s.id AS state".to_string();
    let mut from = " FROM states s".to_string();
    for col in ["cust", "product"] {
        let sub=format!("(SELECT x.{col} AS id FROM sales x WHERE x.state=s.id GROUP BY x.{col} ORDER BY SUM(x.amount) DESC, x.{col} LIMIT 1)");
        q += &format!(",{sub} AS {col}");
        from += &format!(" LEFT JOIN names {col} ON {sub}={col}.id");
    }
    q += &from;
    let r = inspect_candidate(&q).unwrap();
    assert_eq!(r["rule"], "ranked_groups");
    let sql = r["after"]["sql"].as_str().unwrap();
    assert_eq!(sql.matches("DISTINCT ON").count(), 2);
    assert_eq!(sql.matches("FROM sales").count(), 2);
    for other in [
        q.replace("LIMIT 1", "LIMIT 2"),
        q.replacen("SUM(x.amount)", "SUM(x.tax)", 1),
        q.replace("DESC, x.cust", "DESC"),
    ] {
        assert_eq!(inspect_candidate(&other).unwrap()["rule"], "unchanged");
    }
}

#[test]
fn restrict_global_measures_to_selected_keys() {
    use asqueel_optimizer::{inspect_plan, Keys, Plan};
    let mut keys = Keys::default();
    keys.insert("app", "customers", "id");
    let sql = MEASURES
        .replace("FROM customers", "FROM app.customers")
        .replace("ORDER BY", "WHERE c.id >= :start ORDER BY");
    let r = inspect_plan(&format!("{sql} LIMIT 2"), &keys, Plan::Auto).unwrap();
    assert_eq!(r["rule"], "grouped_measures");
    let s = r["after"]["sql"].as_str().unwrap();
    assert!(
        s.replace("app.customers AS c", "app.customers c").contains(
            "(i.cid IN (SELECT c.id FROM app.customers c WHERE c.id >= :start ORDER BY c.id LIMIT 2)) IS TRUE"
        ),
        "{s}"
    );
    let r = inspect_plan(&sql, &keys, Plan::Lateral).unwrap();
    assert_eq!(r["rule"], "lateral_measures");
    assert!(!r["after"]["sql"].as_str().unwrap().contains(" IN (SELECT"));
}
