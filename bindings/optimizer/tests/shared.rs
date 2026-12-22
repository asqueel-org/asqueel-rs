use asqueel_optimizer::inspect_candidate;
const RANK: &str = include_str!("c02.sql");
const THRESHOLD: &str = include_str!("c11.sql");
const RANGE: &str = include_str!("c12.sql");
const PARTITION: &str = include_str!("c16.sql");
fn optimized(sql: &str) -> String {
    let r = inspect_candidate(sql).unwrap();
    assert_eq!(r["rule"], "shared_measures");
    let after = r["after"]["sql"].as_str().unwrap();
    assert_eq!(inspect_candidate(after).unwrap()["rule"], "unchanged");
    after.to_owned()
}
#[test]
fn ranking_and_partition() {
    for q in [RANK, PARTITION] {
        let s = optimized(q);
        assert_eq!(s.matches("COUNT(*)").count(), 1);
        assert_eq!(s.matches("SUM(").count(), 1);
        assert!(s.contains("COALESCE(__asql_m.m0, 0) >= :minimum"));
        assert_eq!(s.contains("LATERAL"), q == PARTITION);
        assert_eq!(s.contains(":env_current_invc_state"), q == PARTITION);
        assert!(s.ends_with("LIMIT 20"));
    }
}
#[test]
fn average_and_per_measure_filters() {
    let s = optimized(THRESHOLD);
    assert_eq!(s.matches("AVG(").count(), 1);
    assert_eq!(s.matches("FILTER (WHERE").count(), 2);
    assert_eq!(s.matches("COALESCE(").count(), 2);
    assert!(!s.contains("LATERAL"));
}
#[test]
fn range_keeps_correlated_bounds() {
    let s = optimized(RANGE);
    assert_eq!(s.matches(" - 90").count(), 1);
    assert!(s.contains("LEFT JOIN LATERAL"));
    assert!(s.contains(">= :start"));
}
#[test]
fn rejects_partial_or_unsafe_matches() {
    for sql in [
        RANK.replacen("COUNT(*)", "COUNT(DISTINCT random())", 1),
        RANK.replace("LIMIT 20", "LIMIT 20 OFFSET 5"),
        RANK.replace("LIMIT 20", "LIMIT 20 FOR UPDATE"),
        THRESHOLD.replacen("AVG(", "MAX(", 1),
        THRESHOLD.replacen("customer_id", "another_id", 1),
        RANGE.replacen(" - 90", " - 91", 1),
        RANGE.replacen(" AND ", " OR ", 1),
        PARTITION.replace("AND (", "OR ("),
    ] {
        assert_eq!(inspect_candidate(&sql).unwrap()["after"]["sql"], sql);
    }
}
#[cfg(feature = "model")]
#[test]
fn physical_names_and_key_guards() {
    let src = r#"{"rows":[[[],"db","db","::X",{"implementation":"postgres","name":"test"}],[["db"],"packages","packages","::X",{}],[["db","packages"],"a","package","::X",{"sqlschema":"s","name":"a"}],[["db","packages","a"],"tables","tables","::X",{}],[["db","packages","a","tables"],"thing","table","::X",{"pkey":"code","name":"thing","sqlname":"things"}],[["db","packages","a","tables","thing"],"columns","columns","::X",{}],[["db","packages","a","tables","thing","columns"],"code","column","::NN",{"name":"code","sqlname":"num","dtype":"I"}],[["db","packages","a","tables","thing","columns"],"extra","column","::NN",{"name":"extra","dtype":"I"}]],"__cls":"SqlSourceBag"}::X"#;
    let model = asqueel::raw::RawCompiler::new(src).unwrap();
    assert_eq!(
        model.scalar_primary_keys().unwrap(),
        vec![("s".into(), "things".into(), "num".into())]
    );
    let keys = asqueel_optimizer::Keys::from_model(&model).unwrap();
    let q = r#"SELECT (SELECT a.num AS x FROM s.things a WHERE a.extra=p.id ORDER BY a.num LIMIT 1) AS x, (SELECT a.extra AS y FROM s.things a WHERE a.extra=p.id ORDER BY a.num LIMIT 1) AS y FROM s.parents p"#;
    assert_eq!(
        asqueel_optimizer::inspect_with_keys(q, &keys).unwrap()["rule"],
        "shared_choices"
    );
    for invalid in [
        src.replace("\"pkey\":\"code\"", "\"pkey\":\"code,extra\""),
        src.replace("\"sqlschema\"", "\"storename\":\"remote\",\"sqlschema\""),
        src.replace("postgres", "sqlite"),
    ] {
        let model = asqueel::raw::RawCompiler::new(&invalid).unwrap();
        assert!(model.scalar_primary_keys().unwrap().is_empty());
    }
}
