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

fn bounded(condition: &str) -> String {
    THRESHOLD.replace(r#""t0_t0"."date" >= '2025-01-01'"#, condition)
}

#[test]
fn historical_threshold_keeps_both_period_bounds() {
    for condition in [
        r#""t0_t0"."date" >= '2025-01-01' AND "t0_t0"."date" < '2026-01-01'"#,
        r#""t0_t0"."date" >= :start AND "t0_t0"."date" < :end"#,
        r#""t0_t0"."date" < :end AND "t0_t0"."date" >= :start"#,
    ] {
        let q = bounded(condition);
        assert_ne!(q, THRESHOLD);
        for tail in ["", " LIMIT 1", " LIMIT 20"] {
            let sql = optimized(&format!("{q}{tail}"));
            assert_eq!(sql.matches("AVG(").count(), 1);
            assert_eq!(
                sql.matches(&format!("FILTER (WHERE {condition})")).count(),
                2
            );
            assert_eq!(sql.matches("\"date\"").count(), 4);
            assert_eq!(sql.matches("COALESCE(").count(), 2);
            assert_eq!(sql.contains("LATERAL"), !tail.is_empty());
        }
    }
}

#[test]
fn threshold_keeps_distinct_windows_and_rejects_unsafe_filters() {
    let q = bounded(r#""t0_t0"."date" >= :start AND "t0_t0"."date" < :end"#);
    let query = q
        .replacen(":end", ":other", 1)
        .replace("SUM(\"t0_t0\".\"total\")", "COUNT(*)");
    let sql = optimized(&query);
    assert_eq!(sql.matches(":other").count(), 1);
    assert_eq!(sql.matches(":end").count(), 1);
    for other in [
        r#""t0_t0"."different" < :end"#,
        r#""t0"."date" < :end"#,
        r#""t0_t0"."date" < now()"#,
        r#""t0_t0"."date" < :end AND random()>0"#,
        r#""t0_t0"."date" <= :end"#,
    ] {
        let query = q.replace(r#""t0_t0"."date" < :end"#, other);
        assert_eq!(inspect_candidate(&query).unwrap()["after"]["sql"], query);
    }
}
