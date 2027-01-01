//! The operator after `@(...)` selects between one row and a collection.
use super::{fragment, parse, Kind, Node};

/// The expression nodes of the first projection.
fn projection(sql: &str) -> Vec<Node> {
    let clause = parse(sql, "columns").unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    clause.children[0].children.clone()
}

#[test]
fn an_immediate_aggregate_reads_the_rows() {
    let sql = "@a.@b.@($x > 0, order_by=$y DESC, $z, limit=12).sum(DISTINCT $x + 1)";
    let nodes = projection(sql);
    let [call] = nodes.as_slice() else {
        panic!("one scalar call")
    };
    assert_eq!(call.kind, Kind::Scalar);
    assert_eq!(call.text(sql), sql);
    assert_eq!(call.head(sql).unwrap(), ("@a.@b", "sum"));
    assert_eq!(call.args(sql), "DISTINCT $x + 1");
    let rows = call.row_filter().unwrap();
    assert_eq!(rows.text(sql), "@($x > 0, order_by=$y DESC, $z, limit=12)");
    let options = &rows.children[1].children[0];
    assert_eq!(options.kind, Kind::Options);
    let texts: Vec<_> = options
        .children
        .iter()
        .filter(|n| n.kind == Kind::ChoiceOption)
        .map(|n| fragment(sql, &n.children))
        .collect();
    assert_eq!(texts, ["$x > 0", "order_by=$y DESC, $z", "limit=12"]);
}

#[test]
fn a_bundle_keeps_its_filter() {
    let sql = "@a.@(condition='$x > 0').aggregate(count() AS n)";
    let nodes = projection(sql);
    let [bundle] = nodes.as_slice() else {
        panic!("one bundle")
    };
    assert_eq!(bundle.kind, Kind::Bundle);
    assert_eq!(
        bundle.row_filter().unwrap().text(sql),
        "@(condition='$x > 0')"
    );
    let plain = projection("@a.aggregate(count() AS n, order_by='$x')");
    assert!(plain[0].row_filter().is_none());
}

#[test]
fn a_field_still_reads_one_row() {
    for sql in [
        "@a.@($x>0).number",
        "@a.@($x>0).count",
        "@a.@($x>0).@b.sum($y)",
        "@a.@(@b.@($y>0).count()>0).number",
        "@a.@max($x).@b.@($y>0).count()",
    ] {
        let node = &projection(sql)[0];
        assert_eq!(node.kind, Kind::Choice, "{sql}");
        assert!(node.row_filter().is_none(), "{sql}");
    }
}

#[test]
fn a_filter_moves_with_its_call() {
    let sql = "@first.@items.@($x>0,limit=2).sum($x)";
    let suffix = projection(sql)[0]
        .path_suffix(sql.find("@items").unwrap())
        .unwrap();
    let text = "@items.@($x>0,limit=2).sum($x)";
    assert_eq!(suffix.head(text).unwrap(), ("@items", "sum"));
    assert_eq!(suffix.args(text), "$x");
    assert_eq!(suffix.row_filter().unwrap().text(text), "@($x>0,limit=2)");
}

#[test]
fn fields_can_have_option_names() {
    for sql in [
        "@a.@($limit=2,limit=3).count()",
        "@a.@($order_by=1).sum($condition)",
        "@a.@($limit=1).id",
    ] {
        projection(sql);
    }
}

/// The text of each item, and the text of the order value.
fn items(sql: &str) -> (Vec<String>, Option<String>) {
    let nodes = projection(sql);
    let group = nodes[0].children.last().unwrap();
    let mut order = None;
    let mut texts = Vec::new();
    for item in group.children.iter().filter(|n| n.kind == Kind::Item) {
        let node = &item.children[0];
        if node.kind == Kind::Ordering {
            order = Some(node.children[2].text(sql).to_owned());
        } else {
            texts.push(node.text(sql).to_owned());
        }
    }
    (texts, order)
}

#[test]
fn a_comma_continues_the_order_until_the_next_item() {
    for (order, sql) in [
        ("$x", "@a.aggregate(count(), order_by=$x, sum($y, ','))"),
        (
            "$x DESC NULLS LAST, lower($y)",
            "@a.aggregate(count(), order_by=$x DESC NULLS LAST, lower($y), sum($y, ','))",
        ),
        (
            "@b.sum($x) DESC, $y",
            "@a.aggregate(order_by=@b.sum($x) DESC, $y, count(), sum($y, ','))",
        ),
        (
            "COALESCE($x, 'sum(') , $y",
            "@a.aggregate(count(), sum($y, ','), order_by = COALESCE($x, 'sum(') , $y)",
        ),
        (
            "$x='b'",
            "@a.aggregate(count(), sum($y, ','), order_by=$x='b')",
        ),
        (
            "'$x, $y DESC'",
            "@a.aggregate(count(), order_by='$x, $y DESC', sum($y, ','))",
        ),
        (
            "\"$x\"",
            "@a.aggregate(count(), order_by=\"$x\", sum($y, ','))",
        ),
    ] {
        let (texts, found) = items(sql);
        assert_eq!(texts, ["count()", "sum($y, ',')"], "{sql}");
        assert_eq!(found.as_deref(), Some(order), "{sql}");
    }
    let (texts, order) = items("@a.aggregate(count(), order_by=$x, pivot=($y,[1,2]))");
    assert_eq!(texts, ["count()", "pivot=($y,[1,2])"]);
    assert_eq!(order.as_deref(), Some("$x"));
}

#[test]
fn a_comparison_can_end_with_a_string() {
    for sql in [
        "@a.@($x='open').id",
        "@a.@($y>0 AND $x='open', limit=1).id",
        "@a.@(condition=$x='open', order_by=$y).count()",
        "@a.@($order_by='open').count()",
    ] {
        projection(sql);
    }
}

#[test]
fn rejected_contexts() {
    for sql in [
        "@a.@(limit=2).id",
        "@a.@(limit=:n).count()",
        "@a.@(limit=-1).count()",
        "@a.@(limit=1.5).count()",
        "@a.@($x>0).exists()",
        "@a.@($x>0).order_by('$x').aggregate(count())",
        "@a.@max($x).aggregate(count())",
        "@($x>0).count()",
        "COALESCE(@a.@($x>0).aggregate(count()),0)",
    ] {
        assert!(parse(sql, "columns").is_err(), "{sql}");
    }
    // The parentheses of the filter are not an enclosing expression.
    assert!(matches!(
        parse("@a.@($x>0, order_by=$x).aggregate(sum())", "columns"),
        Err(crate::Error::Relation(m)) if m == "sum requires an expression"
    ));
    assert!(matches!(
        parse("@a.@($x>0).aggregate(count())", "where"),
        Err(crate::Error::UnsupportedFeature(m)) if m == "aggregate is supported only in projections"
    ));
}
