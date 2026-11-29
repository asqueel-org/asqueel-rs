// Native builds use the checked-in export of Python SqlDatabaseConfig.
use std::{env, fs, path::PathBuf};
fn main() {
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
