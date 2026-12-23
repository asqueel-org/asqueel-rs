use asqueel_optimizer::inspect_candidate;

const READ:&str="SELECT p.id AS id,(SELECT COUNT(*) AS n FROM line i WHERE i.cid=p.id) AS n FROM parent p WHERE (SELECT COUNT(*) AS n FROM line i WHERE i.cid=p.id) >= :floor ORDER BY (SELECT COUNT(*) AS n FROM line i WHERE i.cid=p.id) DESC,p.id";
#[test]
fn one_measure_binds_projection_filter_and_sort() {
    let plan = inspect_candidate(READ).unwrap();
    let sql = plan["after"]["sql"].as_str().unwrap();
    assert_eq!(sql.matches("COUNT(*)").count(), 1);
    assert!(sql.contains(":floor"));
    assert_eq!(inspect_candidate(sql).unwrap()["rule"], "unchanged");
}
#[test]
fn require_exact_and_deterministic_inputs() {
    for s in [
        READ.replacen("i.cid", "i.other", 1),
        READ.replace("COUNT(*)", "SUM(random())"),
        READ.replace(">= :floor", ">= :floor OR p.id=3"),
        READ.replace("i.cid=p.id", "i.cid=p.id AND random()>0.5"),
    ] {
        assert_eq!(inspect_candidate(&s).unwrap()["rule"], "unchanged");
    }
}

#[test]
fn ranked_group_keeps_equality_and_distinct_bindings() {
    let win="(SELECT c.k AS k FROM child c WHERE c.pid=p.id AND c.v>=:a GROUP BY c.k ORDER BY SUM(c.v) DESC,c.k LIMIT 1)";
    let units =
        format!("(SELECT SUM(c.u) AS u FROM child c WHERE c.pid=p.id AND c.v>=:b AND c.k={win})");
    let sql=format!("SELECT p.id AS id,{win} AS k,{units} AS u FROM parent p WHERE {units}>0 ORDER BY {units} DESC,p.id");
    let plan = inspect_candidate(&sql).unwrap();
    let after = plan["after"]["sql"].as_str().unwrap();
    assert_eq!(after.matches("LIMIT 1").count(), 1);
    assert!(after.contains(":a") && after.contains(":b") && after.contains("c.k = __asql_pick.k"));
    assert_eq!(
        inspect_candidate(&sql.replacen(":a", ":x", 1)).unwrap()["rule"],
        "unchanged"
    );
}

#[test]
fn ranked_detail_allows_projection_pruning_on_views() {
    let win="(SELECT c.k AS k FROM child c WHERE c.pid=p.id GROUP BY c.k ORDER BY SUM(c.score) DESC,c.k LIMIT 1)";
    let sql=format!("SELECT p.id AS id,{win} AS k,(SELECT SUM(c.u) AS u FROM child c WHERE c.pid=p.id AND c.k={win}) AS u FROM parent p ORDER BY p.id");
    let plan = inspect_candidate(&sql).unwrap();
    let after = plan["after"]["sql"].as_str().unwrap();
    assert!(after.contains("AS NOT MATERIALIZED"));
    assert_eq!(after.matches("LIMIT 1").count(), 1);
}
