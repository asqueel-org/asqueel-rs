"""Measure reference resolution with one unknown name and identical syntax."""

import json
import os
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

log = Path(sys.argv[1])
positive = Counter(
    r["case"]
    for r in json.loads((log / "corpus.pg").read_text())
    if all(r.get(k) for k in ("equal_metadata", "equal_rows", "bindings"))
)
probes = [
    json.loads(line.split(" ", 1)[1])
    for line in (log / "negative").read_text().splitlines()
    if line.startswith("reference_probe ")
]
probes = [row for row in probes if positive[row["case"]] == 3]
assert probes
directory = log / "references"
directory.mkdir(exist_ok=True)
data = "".join(f"{r['role']}\tsemantic\t{r['text']}\n" for r in probes)
env = dict(os.environ, ASQUEEL_PAROL_TRACE="1")
env.pop("ASQUEEL_PAROL_BACKEND", None)
with (
    (directory / "corpus.jsonl").open("w") as out,
    (directory / "corpus.trace").open("w") as trace,
):
    subprocess.run(
        [(log / "binary").read_text(), "--stdin"],
        text=True,
        input=data,
        stdout=out,
        stderr=trace,
        env=env,
        check=True,
    )
subprocess.run(
    [
        sys.executable,
        str(Path(__file__).with_name("parol_reference.py")),
        str(directory),
    ],
    check=True,
)
rust = [
    json.loads(line) for line in (directory / "corpus.jsonl").read_text().splitlines()
]
python = json.loads((directory / "corpus.python").read_text())
subprocess.run(
    [
        sys.executable,
        str(Path(__file__).with_name("parol_postgres.py")),
        str(directory),
    ],
    check=True,
)
pg = defaultdict(list)
for r in json.loads((directory / "corpus.pg").read_text()):
    pg[r["case"]].append(r)


def trees(path):
    groups = defaultdict(list)
    for line in path.read_text().splitlines():
        if line.startswith("probe "):
            index = int(line.split()[1])
            tree = []
        elif line.startswith("branch "):
            tree.append(line[7:])
            if tree[-1] == ": Entry0;":
                groups[index].append(tree)
                tree = []
    return groups


baseline = trees(log / "corpus.parse")
changed = trees(directory / "corpus.trace")
for i, (row, a, b) in enumerate(zip(probes, rust, python, strict=True), 1):
    case = row["case"]
    (tree,) = baseline[case]
    assert tree in changed[i], (i, case, "changed syntax")
    assert row["path"][0] == tree[row["node"]]
    row["rust"] = x = a.get("error")
    row["python"] = y = b.get("error")
    row["pg"] = pg[i]
    if x is None:
        # PERIOD permits a bare database identifier. Its validation belongs to PG.
        assert y is None and "missing_probe_field" in a["sql"]
        assert {r["dataset"] for r in pg[i]} == {"empty", "populated", "ties"}
        assert all(
            r["sqlstate"] == r["python"]["sqlstate"] == "42703"
            and r["bindings"]
            and "missing_probe_field" in r["error"]
            and "missing_probe_field" in r["python"]["error"]
            for r in pg[i]
        )
        row["status"] = "undefined_column_pg"
        continue
    assert y and not pg[i], row
    if x == y and "missing_probe_field" in x:
        row["status"] = "exact"
    elif x.removeprefix("query: ") == y and ("#VECQUERY" in y or "#TSQUERY" in y):
        row["status"] = "search_diagnostic"
    else:
        raise AssertionError(row)
print("semantic mutations", len(probes), Counter(r["status"] for r in probes))
(log / "references.json").write_text(json.dumps(probes, indent=2))
