// Native builds use the checked-in export of Python SqlDatabaseConfig.
#[path = "grammar/convert.rs"]
mod convert;
use std::{env, fs, path::PathBuf};
fn main() {
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=grammar/convert.rs");
    println!("cargo:rerun-if-changed=grammar/expressions.ebnf");
    let canonical = PathBuf::from("../asqueel/docs/guide/expressions.ebnf");
    let bundled = include_str!("grammar/expressions.ebnf");
    if canonical.exists() {
        println!("cargo:rerun-if-changed={}", canonical.display());
        assert!(
            fs::read_to_string(&canonical).unwrap() == bundled,
            "Update grammar/expressions.ebnf from {}",
            canonical.display()
        );
    }
    let generated = convert::generate(bundled).expect("canonical expressions.ebnf");
    fs::write(dir.join("asql.par"), generated.grammar).unwrap();
    fs::write(dir.join("terminals.rs"), generated.tokens).unwrap();
    parol::build::Builder::with_explicit_output_dir(&dir)
        // The .par file is an output. Cargo already watches both EBNF inputs
        // and the converter above. Watching the output retriggers every build.
        .set_cargo_integration(false)
        .grammar_file(dir.join("asql.par"))
        .parser_output_file("asql_parser.rs")
        .actions_output_file("asql_grammar_trait.rs")
        .node_kind_enums_output_file("node_kind.rs")
        .user_type_name("AsqlGrammar")
        .user_trait_module_name("asql_grammar")
        .disable_recovery()
        .generate_parser()
        .expect("generate Asqueel expression parser");
    let modules = ["asql_parser", "asql_grammar_trait"].map(|name| {
        let path = dir.join(format!("{name}.rs"));
        format!("#[allow(dead_code, clippy::all)] #[path={path:?}] mod {name};")
    });
    fs::write(dir.join("asql_modules.rs"), modules.join("\n")).unwrap();
    println!("cargo:rerun-if-env-changed=ASQUEEL_CONFIG_GRAMMAR");
    let path = env::var_os("ASQUEEL_CONFIG_GRAMMAR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("grammar/configuration-grammar.json")
        });
    println!("cargo:rerun-if-changed={}", path.display());
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("configuration-grammar.json");
    fs::copy(&path, output).unwrap_or_else(|e| panic!("Asqueel grammar {}: {e}", path.display()));
}
