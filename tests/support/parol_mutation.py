"""Rebuild a standalone crate and exercise a real EBNF change without touching the checkout."""

import os
import shutil
import subprocess
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[2]
with tempfile.TemporaryDirectory() as tmp:
    crate = Path(tmp) / "asqueel-rs"
    crate.mkdir()
    for name in ("Cargo.toml", "Cargo.lock", "README.md", "build.rs"):
        shutil.copy2(root / name, crate)
    for name in ("src", "grammar"):
        shutil.copytree(root / name, crate / name)
    grammar = crate / "grammar/expressions.ebnf"
    source = grammar.read_text()
    changed = source.replace('"count" "(" operand? ")"', '"count" "(" operand ")"')
    assert changed != source
    probe = crate / "src/lib.rs"
    with probe.open("a") as out:
        out.write("""
pub fn isolated_count_probe() {
    use asql_grammar::parse;
    std::fs::write("probe-output-dir", env!("OUT_DIR")).unwrap();
    assert_eq!(parse("@r.count()", "columns").is_ok(),
               std::env::var("OPTIONAL_COUNT").unwrap() == "yes");
    assert!(parse("@r.count($x)", "columns").is_ok());
}
""")
    (crate / "src/main.rs").write_text("fn main(){ asqueel::isolated_count_probe(); }")

    def run(optional, divergence=False):
        result = subprocess.run(
            ["cargo", "run", "--offline", "--locked", "--bin", "asqueel"],
            cwd=crate,
            check=False,
            env=dict(
                os.environ,
                OPTIONAL_COUNT=optional,
                CARGO_TARGET_DIR=str(crate / "target"),
            ),
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        if divergence:
            assert (
                result.returncode and "Update grammar/expressions.ebnf" in result.stdout
            ), result.stdout
        else:
            assert result.returncode == 0, result.stdout

    def output_dir():
        # Cargo can change its intermediate layout. Ask the actual probe.
        path = Path((crate / "probe-output-dir").read_text()).resolve()
        assert path.is_relative_to(crate.resolve()), path
        return path

    def artifacts():
        out = output_dir()
        return {
            name: (out / name).read_bytes()
            for name in (
                "asql.par", "terminals.rs", "asql_parser.rs",
                "asql_grammar_trait.rs", "node_kind.rs",
            )
        }

    run("yes")
    print("Standalone parser accepts empty count", flush=True)
    before = artifacts()
    # Removing just the temporary outputs forces a real rebuild. Comparing an
    # untouched Cargo cache would not establish deterministic code generation.
    for name in before:
        (output_dir() / name).unlink()
    grammar.touch()
    run("yes")
    repeated = artifacts()
    assert before == repeated, [k for k in before if before[k] != repeated[k]]
    print("Identical Parol grammar, token map, Rust parser, AST and node kinds", flush=True)
    canonical = crate.parent / "asqueel/docs/guide/expressions.ebnf"
    canonical.parent.mkdir(parents=True)
    canonical.write_text(changed)
    grammar.touch()
    run("yes", divergence=True)
    print("Build rejects divergence", flush=True)
    grammar.write_text(changed)
    run("no")
    after = artifacts()
    for name in ("asql.par", "asql_parser.rs", "asql_grammar_trait.rs"):
        assert before[name] != after[name], name
    print("Regenerated parser requires count operand")
