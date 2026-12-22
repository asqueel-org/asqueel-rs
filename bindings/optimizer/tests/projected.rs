use asqueel_optimizer::projected_exists_candidate as optimize;

#[test]
fn aliases_order_direction_and_multiple_local_predicates() {
    let q="SELECT EXISTS(SELECT 1 FROM line AS old WHERE old.yr < :end AND (now.b=old.b AND (old.a=now.a AND old.c=now.c)) AND old.yr > :start) AS hit, now.id FROM line AS now";
    let out = optimize(q).unwrap();
    assert!(out.contains("old.b AS k1, old.a AS k2, old.c AS k3"));
    assert!(out.contains("old.yr < :end AND old.yr > :start"));
    assert!(out.contains("k1 = now.b"));
    assert!(optimize(&out).is_none());
}
#[test]
fn one_key_without_filter() {
    let out = optimize(
        "SELECT a.id, EXISTS (SELECT 1 FROM events b WHERE b.uid=a.uid) AS seen FROM events a",
    )
    .unwrap();
    assert!(out.contains("DISTINCT b.uid AS k1"));
    assert!(!out.contains("k2"));
}
#[test]
fn reject_ambiguous_or_unsupported_queries() {
    let q="SELECT a.id, EXISTS (SELECT 1 FROM events b WHERE b.uid=a.uid AND b.day<:d) AS seen FROM events a";
    for bad in [
        q.replace("b.uid=a.uid", "b.uid=a.owner"),
        q.replace("b.uid=a.uid", "b.uid=x.uid"),
        q.replace("events b", "other b"),
        q.replace("events b", "events a"),
        q.replace("b.day<:d", "a.day<:d"),
        q.replace("b.day<:d", "b.day<random()"),
        q.replace("AND", "OR"),
        q.replace("SELECT 1", "SELECT count(*)"),
        q.replace("a.id", "*"),
        q.replace("a.id", "a.*"),
        q.replace("a.id", "a.__ASQL_HISTORY"),
        q.replace(":d)", ":d LIMIT 0)"),
        q.replace("events b", "events b LEFT JOIN another x ON x.id=a.id"),
        format!("{q} LIMIT 20"),
        format!("{q} OFFSET 1"),
        format!("{q} FOR UPDATE"),
    ] {
        assert!(optimize(&bad).is_none(), "{bad}");
    }
}
