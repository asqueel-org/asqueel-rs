#[path = "../grammar/convert.rs"]
mod convert;

const SOURCE: &str = include_str!("../grammar/expressions.ebnf");

#[test]
fn build_uses_canonical_grammar() {
    let generated = convert::generate(SOURCE).unwrap();
    assert_eq!(
        generated.grammar,
        include_str!(concat!(env!("OUT_DIR"), "/asql.par"))
    );
    assert_eq!(
        generated.tokens,
        include_str!(concat!(env!("OUT_DIR"), "/terminals.rs"))
    );
    let canonical = std::path::Path::new("../asqueel/docs/guide/expressions.ebnf");
    if canonical.exists() {
        assert_eq!(SOURCE, std::fs::read_to_string(canonical).unwrap());
    }
    assert_eq!(SOURCE.lines().filter(|l| l.contains("::=")).count(), 57);
    assert_eq!(
        generated.grammar,
        convert::generate(SOURCE).unwrap().grammar
    );
}

#[test]
fn grammar_changes_propagate() {
    let before = convert::generate(SOURCE).unwrap();
    for (from, to) in [
        ("operand?", "operand"),
        ("edge (\".\" edge)*", "edge"),
        ("option (\",\" option)*", "option"),
        ("terms | STRING", "terms"),
        ("\":\" WORD", "\":\" DIGITS"),
        ("alias?", "alias"),
    ] {
        let after = convert::generate(&SOURCE.replacen(from, to, 1)).unwrap();
        assert_ne!(before.grammar, after.grammar, "{from}");
    }
    assert!(convert::generate(&SOURCE.replace("operand?", "undefined?")).is_err());
    assert!(convert::generate(&format!("{SOURCE}\nfield ::= WORD")).is_err());
}
