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
