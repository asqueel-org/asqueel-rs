#!/bin/sh
# Run from a checkout alongside asqueel and asqueel-js.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
"${PYTHON:-../asqueel/venv/bin/python}" ../asqueel/scripts/sync_compiler.py --source "$PWD"
cargo build --locked --release --manifest-path bindings/Cargo.toml --lib --bins --example sqlite --example postgres
sh ../asqueel-js/native/build.sh "$CARGO_TARGET_DIR/release"
case "$(uname -s)" in Darwin) ext=dylib;; Linux) ext=so;; esac
native=$(cd ../asqueel-js/native/build && pwd)
export ASQUEEL_RAW_ADDON="$native/raw.node"
export ASQUEEL_RAW_LIBRARY="$native/libasqueel_raw.$ext"
export PYTHONPATH="$PWD/../asqueel/src${PYTHONPATH:+:$PYTHONPATH}"
exec "${PYTHON:-../asqueel/venv/bin/python}" bindings/parity/check.py
