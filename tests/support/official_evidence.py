"""Audit an official_plain run and the two native passes of examples/official.rs."""

import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory

REQUIRED = (
    "params",
    "names",
    "types",
    "python_rows",
    "python_metadata",
    "plain",
    "oracle",
    "plain_oracle",
)


def inspect_pass(label, lines):
    roots = 0
    clauses = Counter()
    direct = Counter()
    reused = Counter()
    stack = []
    previous = ""
    virtual = 0
    for line in lines:
        if line.startswith("branch "):
            assert not stack, (label, "reparsed retained node", stack)
            roots += line == "branch : Entry0;"
        elif line.startswith("semantic direct "):
            direct[line.split()[2]] += 1
        elif line.startswith("parol virtual_input "):
            # The owner value has already been parsed and lowered as WHERE.
            assert previous.startswith("parol where "), (label, "orphan virtual input")
            virtual += 1
        elif line.startswith("parol "):
            clauses[line.split()[1]] += 1
        elif line.startswith("reuse "):
            _, name, phase = line.split()
            if phase == "begin":
                stack.append(name)
                reused[name] += 1
            else:
                assert phase == "end" and stack and stack.pop() == name, (
                    label,
                    "reuse boundary",
                )
        previous = line
    assert not stack, (label, "unterminated reuse")
    assert roots == clauses.total() > 0, (label, "root count", roots, clauses)
    assert direct["Field"] and direct["Columns"], (label, "missing logical dispatch")
    return {
        "roots": roots,
        "clauses": clauses,
        "direct": direct,
        "reuse": reused,
        "virtual_inputs": virtual,
    }


def audit(root):
    cases, plans, rows = (
        json.loads((root / f"{key}.json").read_text())
        for key in ("cases", "rust", "plain")
    )
    trace = (root / "par-trace").read_text()
    head, *blocks = re.split(r"(?m)^case (c[0-9]+)\n", trace)
    assert not head.strip()
    expected = [f"c{i:02}" for i in range(1, 21)]
    assert sorted(cases) == sorted(plans) == sorted(rows) == blocks[::2] == expected
    summary = {}
    for label, block in zip(expected, blocks[1::2], strict=True):
        result, plan = rows[label], plans[label]
        assert all(result[key] is True for key in REQUIRED), (label, "semantic parity")
        assert type(result["rows"]) is int and result["rows"] >= 0
        assert plan["sql"] and isinstance(plan["params"], dict)
        assert not {"parse_error", "error", "optimization"}.intersection(plan)
        assert all(plan[key] == 0 for key in ("us", "compiled_us", "parse")), (
            label,
            "timing enabled",
        )
        lines = block.splitlines()
        cut = len(lines) // 2
        assert lines[:cut] == lines[cut:], (label, "named and prepared traces differ")
        summary[label] = dict(
            inspect_pass(label, lines[:cut]),
            rows=result["rows"],
            parameters=sorted(plan["params"]),
            plain_names=result["plain_names"],
            oracle_names=result["oracle_names"],
        )
    return {
        "cases": summary,
        "rows": sum(item["rows"] for item in summary.values()),
        "roots_per_pass": sum(item["roots"] for item in summary.values()),
        "reuse_per_pass": sum(sum(item["reuse"].values()) for item in summary.values()),
        "virtual_inputs_per_pass": sum(
            item["virtual_inputs"] for item in summary.values()
        ),
        "informational_aliases": [
            k
            for k, v in summary.items()
            if not (v["plain_names"] and v["oracle_names"])
        ],
        "sha256": {
            f: hashlib.sha256((root / f).read_bytes()).hexdigest()
            for f in (
                "cases.json",
                "model.tytx",
                "rust.json",
                "par-trace",
                "plain.json",
            )
        },
    }


def mutation_checks(root):
    """Alter only scratch copies. Never modify official inputs or results."""
    with TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for key in ("cases.json", "model.tytx", "rust.json", "par-trace", "plain.json"):
            (folder / key).write_bytes((root / key).read_bytes())
        audit(folder)
        rejected = []

        def reject(key, name, modified):
            target = folder / key
            original = target.read_text()
            assert original != modified
            target.write_text(modified)
            try:
                audit(folder)
            except AssertionError:
                rejected.append(name)
            else:
                raise AssertionError(("undetected mutation", name))
            finally:
                target.write_text(original)

        data = json.loads((folder / "plain.json").read_text())
        first = next(iter(data.values()))
        for key in REQUIRED:
            first[key] = False
            reject("plain.json", key, json.dumps(data))
            first[key] = True
        trace = (folder / "par-trace").read_text()
        reject(
            "par-trace",
            "prepared mismatch",
            trace.replace("semantic direct Field ", "semantic direct Other ", 1),
        )
        reject(
            "par-trace",
            "no typed field",
            trace.replace("semantic direct Field ", "semantic direct Native "),
        )
        reject(
            "par-trace",
            "dropped root",
            trace.replace("branch : Entry0;", "branch : Missing;"),
        )
        reject(
            "par-trace",
            "reparse",
            trace.replace(
                "reuse projection begin", "reuse projection begin\nbranch : Entry0;"
            ),
        )
        reject("par-trace", "repeated label", trace.replace("case c02\n", "case c01\n"))
        return rejected


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for the evidence audit")
    path = Path(sys.argv[1])
    result = audit(path)
    if "--check-mutations" in sys.argv[2:]:
        result["mutations_rejected"] = mutation_checks(path)
    print(json.dumps(result, indent=2))
