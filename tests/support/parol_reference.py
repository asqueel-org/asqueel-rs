"""Compile the same model wire data and query options with the Python reference."""

import json
import sys

if __package__:
    from .result_metadata import plan_column
else:
    from result_metadata import plan_column
from datetime import date
from functools import lru_cache
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.configuration import _recipe_from_node
from genro_bag import Bag


@lru_cache(maxsize=32)
def model(wire):
    source = Bag.from_tytx(wire)
    node = next(n for n in source if n.node_tag == "db")
    db = AsqueelDb(_recipe_from_node(node))
    compiler = type(db.compiler)(
        db.model,
        db.adapter,
        environment={
            "region": "IT",
            "fallback": "FR",
            "locale": "it",
            "workdate": date(2026, 1, 1),
        },
    )
    compiler.context_class = _TreeContext
    return db, compiler


root = Path(sys.argv[1])
references = []
for line in (root / "corpus.jsonl").read_text().splitlines():
    original = json.loads(line)
    db, compiler = model(original["source"])
    try:
        p = compiler.plan_select("app.customer", **original["options"])
        reference = {
            "sql": p.get_sqltext(db.adapter),
            "inputs": list(p.input_parameters),
            "metadata": [plan_column(column) for column in p.result_columns],
            "params": {**dict.fromkeys(p.input_parameters), **p.params},
        }
    except (ValueError, NotImplementedError, KeyError, IndexError) as err:
        reference = {"error": str(err)}
    references.append(reference)
(root / "corpus.python").write_text(json.dumps(references, default=str, indent=2))
for i, (line, ref) in enumerate(
    zip((root / "corpus.jsonl").read_text().splitlines(), references), 1
):
    rust = json.loads(line)
    if ("error" in rust) != ("error" in ref):
        print(i, "Rust", rust.get("error", "ok"), "Python", ref.get("error", "ok"))
print(len(references), "probes", sum("sql" in r for r in references), "Python plans")
