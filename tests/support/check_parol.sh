#!/bin/sh
# Use a dedicated output directory and disposable test database.
set -eu
cd "$(dirname "$0")/../.."
: "${ASQUEEL_TEST_DSN:?Set ASQUEEL_TEST_DSN for a disposable PostgreSQL fixture}"
: "${LOG:?Set LOG to an empty scratch directory}"
mkdir -p "$LOG"
LOG=$(cd "$LOG" && pwd)
export PYTHONPATH="$PWD/../asqueel/src${PYTHONPATH:+:$PYTHONPATH}"
unset ASQUEEL_PAROL_BACKEND ASQUEEL_PAROL_SCHEMA
cargo test --locked --test parol_generation
cargo test --locked --lib branch_mutations -- --nocapture >"$LOG/negative" 2>&1
ASQUEEL_PAROL_TRACE=1 cargo test --locked --lib canonical_cases -- --nocapture >"$LOG/corpus.parse" 2>&1
cargo build --locked --example parol_cases --message-format=json >"$LOG/build.jsonl"
python3 - "$LOG" <<'PY'
import json,shutil,sys
from pathlib import Path
out=Path(sys.argv[1])
for line in (out/"build.jsonl").read_text().splitlines():
    event=json.loads(line)
    if event["reason"]=="build-script-executed" and (Path(event["out_dir"])/"asql.par").is_file():
        # Other Cargo invocations can rewrite OUT_DIR during the database runs.
        # Keep the production table used by this build for all trace mutations.
        snapshot=out/"generated"
        snapshot.mkdir(exist_ok=True)
        for name in ("asql.par", "terminals.rs", "asql_parser.rs"):
            shutil.copyfile(Path(event["out_dir"])/name, snapshot/name)
        (out/"out_dir").write_text(str(snapshot))
    if event["reason"]=="compiler-artifact" and event["target"]["name"]=="parol_cases":
        (out/"binary").write_text(event["executable"])
PY
binary=$(cat "$LOG/binary")
compile_probes() {
    ASQUEEL_PAROL_TRACE=1 "$binary" >"$1/corpus.jsonl" 2>"$1/corpus.trace"
    python3 tests/support/parol_reference.py "$1"
}
compile_probes "$LOG"
python3 tests/support/parol_postgres.py "$LOG"
python3 tests/support/reference_mutations.py "$LOG"
python3 tests/support/parol_effects.py "$LOG" postgres "$@"
for engine in "$@"; do
    case "$engine" in
        sqlite|duckdb|mssql) ;;
        mysql) export ASQUEEL_PAROL_SCHEMA="asq_$(python3 -c 'import uuid; print(uuid.uuid4().hex)')" ;;
        *) echo "Unsupported dialect $engine" >&2; exit 1 ;;
    esac
    export ASQUEEL_PAROL_BACKEND="$engine"
    dest="$LOG/$engine-parol"
    mkdir -p "$dest"
    if [ "$engine" = mysql ]; then printf '%s\n' "$ASQUEEL_PAROL_SCHEMA" >"$dest/schema"; fi
    compile_probes "$dest"
done
python3 tests/support/parol_backends.py "$LOG" "$@"
run_effects() {
    # Respect compile-only SQL Server runs and avoid opening any external database.
    for backend in "$@"; do
        shift
        if [ "$backend" != mssql ] || [ "${ASQUEEL_TEST_MSSQL:-}" = 1 ]; then
            set -- "$@" "$backend"
        fi
    done
    if [ "$#" = 0 ]; then set -- --postgres-only; fi
    ASQUEEL_MACRO_VARIANTS="$LOG/macros.json" python3 tests/macro_variants.py "$@"
    ASQUEEL_CHOICE_VARIANTS="$LOG/choices.json" python3 tests/choice_variants.py "$@"
    ASQUEEL_BUNDLE_VARIANTS="$LOG/bundles.json" python3 tests/bundle_variants.py "$@"
    ASQUEEL_LIST_VARIANTS="$LOG/lists.json" python3 tests/list_variants.py "$@"
    ASQUEEL_EFFECTS_REPORT="$LOG/effects.json" python3 tests/collection_effects.py "$@"
}
run_effects "$@"
PYTHONPATH="$PWD/tests:$PYTHONPATH" ASQUEEL_INVALID_REPORT="$LOG/measure-rejections.json" python3 tests/support/measure_rejections.py
ASQUEEL_SEARCH_VARIANTS="$LOG/search.json" python3 tests/search_variants.py
python3 tests/support/parol_matrix.py "$LOG" "$(cat "$LOG/out_dir")"
ASQUEEL_PAROL_TRACE=1 ASQUEEL_RAW_SQL=1 cargo test --locked --test raw_collections sqlite_collections -- --nocapture >"$LOG/collections.trace" 2>&1 || {
    tail -30 "$LOG/collections.trace" >&2
    exit 1
}
python3 tests/support/parol_trace_checks.py "$LOG"
ASQUEEL_PAROL_TRACE=1 ASQUEEL_RAW_SQL=1 cargo test --locked --test raw_collections projected_collection_keeps_declared_order -- --nocapture >"$LOG/projected-order.trace" 2>&1 || {
    tail -30 "$LOG/projected-order.trace" >&2
    exit 1
}
# The owner and collection each declare one order. Reuse the latter
# when lowering the unbounded derived table.
test "$(grep -c '^visit order_by OrderBy$' "$LOG/projected-order.trace")" = 2
test "$(grep -c '^reuse collection begin$' "$LOG/projected-order.trace")" = 1
test "$(grep -c '^reuse collection end$' "$LOG/projected-order.trace")" = 1
# A shared CTE must validate even its unpaged sort once, without
# introducing the related table into the SQL that actually runs.
ASQUEEL_PAROL_TRACE=1 cargo test --locked --test raw_steps shared_operand_order_is_checked_once -- --nocapture >"$LOG/operand-order.trace" 2>&1 || {
    tail -30 "$LOG/operand-order.trace" >&2
    exit 1
}
test "$(grep -c '^visit order_by OrderBy$' "$LOG/operand-order.trace")" = 1
test "$(grep -c '^semantic direct OrderBy OrderBy:' "$LOG/operand-order.trace")" = 1
test "$(grep -c '^semantic direct Related Related:' "$LOG/operand-order.trace")" = 1
