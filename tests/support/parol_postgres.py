"""Execute raw corpus plans using only temporary relations on a fixture cluster."""

import json
import os
import re
import sys
from collections import Counter
from pathlib import Path

import psycopg

root = Path(sys.argv[1])
plans = [json.loads(line) for line in (root / "corpus.jsonl").read_text().splitlines()]
references = json.loads((root / "corpus.python").read_text())
assert len(references) == len(plans) > 0
results = []
python_only = []


def execute(plan):
    sql = plan["sql"]
    assert sql.startswith("SELECT ") and '"pg_temp".' in sql and ";" not in sql
    if not vec and ":target" in sql:
        return {"skip": "no vector extension"}, None
    params = plan["params"]
    bound = re.sub(r"(?<!:):(\w+)", r"%(\1)s", sql)
    try:
        with db.transaction():
            c.execute(bound, params, prepare=False)
            metadata = [(x.name, x.type_code) for x in c.description]
            rows = c.fetchall()
            return {"metadata": metadata, "rows": len(rows)}, rows
    except psycopg.Error as error:
        return {"error": error.diag.message_primary, "sqlstate": error.sqlstate}, None


with psycopg.connect(os.environ["ASQUEEL_TEST_DSN"]) as db:
    c = db.cursor()
    c.execute("SET LOCAL statement_timeout = 5000")
    c.execute("SET LOCAL search_path = pg_temp, pg_catalog, public")
    vec = c.execute("SELECT to_regtype('vector') is not null").fetchone()[0]
    print("PostgreSQL", db.info.server_version, "vector", vec, file=sys.stderr)
    typ = "vector(3)" if vec else "text"
    c.execute(
        f"""CREATE TEMP TABLE app_customer(id int primary key, name text, category text, date date, amount numeric, qty int,total numeric,code text,details text,title_tsv tsvector,embedding {typ},text text,sum numeric,region text,_id int,customer_id int,owner int,stamp timestamp) ON COMMIT DROP"""
    )
    c.execute(
        "CREATE TEMP TABLE app_invoice (LIKE pg_temp.app_customer) ON COMMIT DROP"
    )
    c.execute(
        "CREATE TEMP TABLE app_line (LIKE pg_temp.app_customer,invoice_id int) ON COMMIT DROP"
    )
    c.execute(
        """INSERT INTO pg_temp.app_customer SELECT i, 'Caffè '||i, 'A',date '2023-06-01'+i,i*10,i,100+i,'id'||i,'<x/>',to_tsvector('simple','test parole'), '[1,2,3]', 'test parole e una frase abbastanza lunga per mettere alla prova la ricerca',0,'IT',i,1,1,now() FROM generate_series(1,8) i"""
    )
    for dataset in ("empty", "populated", "ties"):
        if dataset == "populated":
            c.execute("""INSERT INTO pg_temp.app_invoice(id,customer_id,qty,category,total,amount,date,code)
   SELECT i,i%6+1,i%5,case when i%2=0 then 'A' else 'B' end,case when i%5!=0 then i*19.5 end,i*3,date '2022-01-01'+i*39,case when i%7!=0 then 'a,'||(i%4) end FROM generate_series(1,36) i""")
            c.execute(
                """INSERT INTO pg_temp.app_line(id,invoice_id,amount,qty) SELECT i,i%32+1,i*5,i%7 FROM generate_series(1,90) i"""
            )
        if dataset == "ties":
            c.execute(
                "UPDATE pg_temp.app_invoice SET date='2024-01-01',total=222 WHERE id%3=0"
            )

        for i, (plan, ref) in enumerate(zip(plans, references), 1):
            if "error" in plan:
                if "sql" in ref:
                    outcome, _ = execute(ref)
                    python_only.append(dict(case=i, dataset=dataset, **outcome))
                    print(
                        "Only Python", dataset, i, outcome.get("sqlstate", "accepted")
                    )
                continue
            result, actual = execute(plan)
            result.update(case=i, dataset=dataset)
            results.append(result)
            if "sql" in ref:
                expected, rows = execute(ref)
                result["python"] = expected
                result["bindings"] = plan["params"] == ref["params"] and all(
                    type(v) is type(ref["params"][k]) for k, v in plan["params"].items()
                )
                if actual is not None and rows is not None:
                    result["equal_rows"] = actual == rows
                    result["equal_metadata"] = (
                        result["metadata"] == expected["metadata"]
                    )
                if dataset == "populated" and (
                    any(v is False for v in result.values())
                    or result.get("sqlstate") != expected.get("sqlstate")
                ):
                    print(
                        "Mismatch",
                        i,
                        [k for k, v in result.items() if v is False],
                        result.get("sqlstate"),
                        expected.get("sqlstate"),
                    )
    db.rollback()
(root / "corpus.python_only").write_text(json.dumps(python_only, indent=2))
(root / "corpus.pg").write_text(json.dumps(results, indent=2))
print(Counter("ok" if "rows" in r else r.get("sqlstate", "skip") for r in results))
for r in results:
    if "error" in r and r["dataset"] == "populated":
        print(r["case"], r["error"][:100])
