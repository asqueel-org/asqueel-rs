use genro_bag::{genro_tytx::Registry, register_bag, Bag};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn inspect_reports_ordering_byte_offsets_after_unicode() {
    let text = "'caffè' AS title, @items.order_by('$id').aggregate(count() AS n)";
    let mut child = Command::new(env!("CARGO_BIN_EXE_asqueel-inspect"))
        .arg("columns")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let mut registry = Registry::default();
    register_bag(&mut registry).unwrap();
    let wire = String::from_utf8(output.stdout).unwrap();
    let (_, tree) = Bag::from_tytxl(&registry, wire.lines(), 1).unwrap();
    let columns = tree.get_node("columns").unwrap().value.as_bag().unwrap();
    let bundle = columns
        .nodes()
        .iter()
        .find(|n| n.attrs.get("kind") == Some(&"Bundle".into()))
        .unwrap();
    let start = text.find("'$id'").unwrap() as i64;
    assert_eq!(bundle.attrs.get("order_start"), Some(&start.into()));
    assert_eq!(bundle.attrs.get("order_end"), Some(&(start + 5).into()));
}
