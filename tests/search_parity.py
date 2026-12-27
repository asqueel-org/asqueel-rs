"""Run from asqueel-rs. ASQUEEL_TEST_DSN enables PostgreSQL with vector installed."""

import json
import os
import re
import sqlite3
import subprocess
import tempfile
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.model_source import prepare_source
from support.result_metadata import plan_column
from virtual_parity import execute


def fixtures(dialect, variant=None, *, queries=None):
    pg = dialect == "postgres"
    c = SqlDatabaseConfig()
    r = c.source.db("test", implementation=dialect)
    if pg:
        r.connection("main", dsn="application_name=search_parity")
        r.options().fullTextCatalog(
            table="app.document", **({"language": "simple"} if variant else {})
        )
        r.options().embeddingProfile(
            "text",
            model="demo",
            dimensions=3,
            **({"version": "2026-01"} if variant else {}),
        )
    else:
        r.connection("main", database=":memory:")
    pkg = r.packages().package(
        "app", sqlschema="pg_temp" if pg else "main", sqlprefix=False
    )
    t = pkg.table("doc", pkey="id")
    t.column("id", dtype="L")
    t.column("body", dtype="T")
    if pg:
        t.attr.update(logicalDeletionField="deleted_at")
        t.column("deleted_at", dtype="DHZ")
        attachment = pkg.table("attachment", pkey="id")
        attachment.column("id", dtype="L")
        attachment.column("doc_id", dtype="L").relation("app.doc.id")
        attachment.attr.update(draftField="draft")
        attachment.column("draft", dtype="B")
        attachment.column("content", dtype="T")
        attachment.options().fullText(
            "content",
            mode="document",
            maintable_pkey="doc_id",
            **(
                {
                    "document_type": "note",
                    "name": "content",
                    "preprocess": True,
                    "enabled": True,
                }
                if variant
                else {}
            ),
        )
        t.options().embedding(
            "body",
            **({"emb_type": "text", "indexed": {"method": variant}} if variant else {}),
        )
        t.options().fullText(
            "body",
            **(
                {"mode": "local", "language": "simple", "enabled": True}
                if variant
                else {}
            ),
        )
        t.formulaColumn("similarity", sql_formula="#VECRANK", dtype="R")
        for name, metric, predicate, params in [
            ("inner_rank", "#TSRANK", "#TSQUERY($body_tsv,:q)", {"q": "news"}),
            ("inner_sim", "#VECRANK", "#VECQUERY($body_emb,:v)", {"v": [0, 1, 0]}),
            ("unbound", "#VECRANK", "$id=#THIS.id", {}),
        ]:
            t.formulaColumn(
                name,
                dtype="R",
                select={
                    "table": "app.doc",
                    "columns": f"MAX({metric})",
                    "where": predicate,
                    "sqlparams": params,
                },
            )
    tree = pkg.table("tree", pkey="id")
    tree.column("id", dtype="A", size="22")
    tree.options().hierarchical(root_id=True, linked_to="item")
    tree.options().counter()
    other = pkg.table("item", pkey="id")
    other.column("id", dtype="L")
    other.options().counter()
    other.options().df()
    other.options().fullUpd()
    raw = c.source.to_tytx()
    prepared = prepare_source(c).source.to_tytx()
    db = AsqueelDb(c)
    if os.getenv("ASQUEEL_RAW_SQL") == "1":
        from asqueel.compiler import _TreeContext

        db.compiler.context_class = _TreeContext
    cases = []

    def add(cols, w="", table="app.doc", **params):
        q = {"table": table, "columns": cols, "sqlparams": params}
        if w:
            q.update(where=w)
        if table == "app.doc":
            q.update(order_by="$id")
        cases.append(q)

    add("$id,$item_id,@item_id._row_count AS parent_counter", table="app.tree")
    add("$id,$child_count,$hlevel,$_h_sortcol,$root_id", table="app.tree")
    add("$id,$_row_count,$df_fbcolumns,$df_colswidth,$__full_mod_ts", table="app.item")
    add("*", table="app.item")
    ts = "#TSQUERY($body_tsv,:q)"
    v = "#VECQUERY($body_emb,:v)"
    add("$id", ts, q="backup")
    add("$id,#TSRANK AS score,#TSHEADLINE($body) AS preview", ts, q="backup")
    add("$id,#VECRANK AS sim", v, v=[1, 0, 0])
    add("$id,#VECRANK AS sim")
    add("$id,#TSRANK AS score")
    if pg:
        add("$id,#TSRANK AS outer_rank,$inner_rank", ts, q="backup")
        add("$id,#VECRANK AS sim,$inner_sim", v, v=[1, 0, 0])
        add("$id,$unbound", v, v=[1, 0, 0])
        add("$id,$similarity", v, v=[1, 0, 0])
        add("$id,#VECRANK AS sim", v, v=[1e-5, 0.5, -1.0])
        add("$id,#VECRANK AS sim", v, v="[0,1,0]")
        add("$id,#VECRANK_x AS sim", v, v=[1, 0, 0])
        add("$id,#TSRANK([1,2],8) AS r", ts, q="backup")
        add(
            "$id,#TSHEADLINE($body, 'StartSel=<b>, StopSel=</b>') AS snippet",
            ts,
            q="backup",
        )
        add("$id,$body_rank,$body_snippet", ts, q="backup")
        add(
            "$id,#TSRANK AS score",
            "#TSQUERY($body_tsv,:q,:language)",
            q="backup",
            language="english",
        )
        add(
            "$id,#VECRANK_a AS x,#VECRANK_b AS y",
            v.replace("QUERY", "QUERY_a")
            + " AND "
            + v.replace("QUERY", "QUERY_b").replace(":v", ":other"),
            v=[1, 0, 0],
            other=[0, 1, 0],
        )
        for vector in [[0, 0, 0], [1, 0], [True, 1, 1], [1e-49, 0, 0], [1e39, 0, 0]]:
            add("$id", v, v=vector)
        add("$id", ts + " AND " + ts, q="backup")
        add("$id", v + " AND " + v, v=[1, 0, 0])
        add(
            "$id,#VECRANK_a AS sim,#TSRANK_a AS score",
            ts.replace("QUERY", "QUERY_a") + " AND " + v.replace("QUERY", "QUERY_a"),
            q="backup",
            v=[1, 0, 0],
        )
        add("$id,$similarity")
        add("$id,$body_emb_stale")
        add("$id,$body_hash")
        add("*")
        add("$id", v, v=[1, 0, 0])
        add("$id", ts, q="$id")
        add("$id,#VECRANK AS sim", "#VECQUERY($body_emb,$body_emb)")
        add("$id", "#VECQUERY($body,:v)", v=[1, 0, 0])
        add("$id", "#VECQUERY($body_emb,$body)")
        add("$id,#TSRANK([0.1,0.2,0.4,1],32) AS weighted", ts, q="backup")
        add(
            "$id,#TSRANK_a AS a,#TSRANK_b AS b",
            ts.replace("QUERY", "QUERY_a")
            + " OR "
            + ts.replace("QUERY", "QUERY_b").replace(":q", ":other"),
            q="backup",
            other="news",
        )

        def helper(action="hybrid", vector=(1, 0, 0), **kwargs):
            cases.append(
                dict(
                    action=action,
                    table="app.doc",
                    columns=kwargs.pop("columns", "$id,$body"),
                    text=kwargs.pop("text", "backup"),
                    vector=vector,
                    **kwargs,
                )
            )

        cases.append(
            {
                "action": "text",
                "table": "app.document",
                "columns": "$name,$text_preview,$app_doc_id,@app_doc_id.body AS source",
                "text": "backup",
            }
        )
        helper("text")
        helper("text", rank=False, snippet=False, order_by="$id")
        helper("nearest")
        helper()
        helper(mode="rerank")
        helper(vector=None)
        helper(offset=1, limit=2, candidates=3)
        helper(condition="$id>:min_id", sqlparams={"min_id": 1})
        helper(mode="rerank", condition="$id>:min_id", sqlparams={"min_id": 1})
        helper("nearest", limit=1, condition="$id>:min_id", sqlparams={"min_id": 1})
        helper(vector=[0, 0, 0])
        helper(offset=-1)
        helper(mode="unknown")
        helper(offset=2, limit=2, candidates=3)
        helper(mode="rerank", candidates=20)
        helper(limit=0)
        helper(columns="$body AS score")
        helper("text", text=None, rank=False, snippet=False)
        helper("text", sqlparams={"fts_language": "simple", "fts_term": "unused"})
        helper("nearest", sqlparams={"embedding_query": "unused"})
        helper("nearest", limit=None)
        helper(limit=None)
        helper(mode=None)
        helper(offset=None)
        helper(mode="rerank", sqlparams={"embedding_query": "unused"})
        helper(candidates=None)
        helper("text", columns=["$id", "$body"], language="simple")
        helper("nearest", vector=[1e-70, 0, 0])
        helper("nearest", vector=[True, 0, 0])
        helper("nearest", vector=[1, 0])
        helper("nearest", vector=[1e70, 0, 0])
        add("*", "$id=1", table="app.document")
    if queries is not None:
        cases = [dict(q) for q in queries]
    for case in cases:
        try:
            if "action" in case:
                doc = db.table(case["table"])
                kwargs = {
                    k: v
                    for k, v in case.items()
                    if k not in ("action", "vector", "text", "table")
                }
                action = case["action"]
                if action == "text":
                    q = doc.tsQuery(case["text"], **kwargs)
                elif action == "nearest":
                    q = doc.vectorQuery("body", case["vector"], **kwargs)
                else:
                    q = doc.hybridQuery(
                        case["text"], field="body", vector=case["vector"], **kwargs
                    )
                plan = q.compiled
                sql, metadata = re.sub(r"%\((\w+)\)s", r":\1", plan.sql), plan.columns
            else:
                plan = db.compiler.plan_select(**case)
                sql, metadata = plan.get_sqltext(db.adapter), plan.result_columns
            case["python"] = {
                "sql": sql,
                "metadata": [plan_column(m) for m in metadata],
                "params": dict(plan.params),
                "inputs": list(plan.input_parameters),
            }
        except (ValueError, NotImplementedError, KeyError) as e:
            case["python"] = {"error": str(e)}
    signature = (
        db.table("app.doc").model.attributes["embedding_fields"]["body"]["signature"]
        if pg
        else None
    )
    db.close()
    return [
        {
            "source": src,
            "dialect": dialect,
            "prepared": bool(i),
            "cases": cases,
            "signature": signature,
        }
        for i, src in enumerate([raw, prepared])
    ]


def connection(f):
    if f["dialect"] == "postgres":
        import psycopg

        con = psycopg.connect(os.environ["ASQUEEL_TEST_DSN"])
        con.execute("CREATE TEMP TABLE attachment(id integer,draft boolean)")
        con.execute("INSERT INTO pg_temp.attachment VALUES(1,false),(2,true)")
        con.execute(
            """CREATE TEMP TABLE document(id integer,name text,document_text text,document_language text,document_tsv tsvector,app_doc_id integer,app_attachment_id integer,source_fkey text,source_column text,
            document_type text,document text,document_hash text,preprocess text,
            extraction_error text,extraction_ts timestamptz)"""
        )
        con.execute("""INSERT INTO pg_temp.document VALUES (1,'first','backup check','simple',to_tsvector('simple','backup check'),2,1,'app_attachment_id','content'),
  (2,'draft','backup','simple',to_tsvector('simple','backup'),1,2,'app_attachment_id','content'),
  (3,'old','backup','simple',to_tsvector('simple','backup'),1,1,'app_attachment_id','obsolete'),
  (4,'archived','backup','simple',to_tsvector('simple','backup'),8,1,'app_attachment_id','content')""")
        con.execute("""CREATE TEMP TABLE doc(id integer, body text, deleted_at timestamptz,
    body_tsv tsvector GENERATED ALWAYS AS (to_tsvector('simple'::regconfig,body)) STORED,
    body_hash text GENERATED ALWAYS AS (md5(body)) STORED,
    body_emb vector(3),body_emb_hash text)""")
        con.execute("""INSERT INTO pg_temp.doc(id,body,body_emb) VALUES
  (1,'backup backup','[1,0,0]'),(2,'backup guide','[0.8,0.6,0]'),(3,'news','[1,0,0]'),
  (4,'backup',NULL),(5,'','[1,0,0]'),(6,NULL,NULL),(7,'backup news','[0,1,0]')""")
        con.execute(
            "INSERT INTO pg_temp.doc(id,body,deleted_at,body_emb) VALUES (8,'backup',now(),'[1,0,0]')"
        )
        con.execute(
            "UPDATE pg_temp.doc SET body_emb_hash=%s||body_hash WHERE id<>1",
            (f["signature"],),
        )
    else:
        con = sqlite3.connect(":memory:")
        con.execute("CREATE TABLE doc(id integer,body text)")
    for stmt in [
        "CREATE TABLE tree(id text,parent_id text,root_id text,hierarchical_pkey text,_h_count text,_row_count integer,item_id integer)",
        "INSERT INTO tree VALUES ('a',NULL,'a','a','01',1,1),('b','a','a','a/b','02',2,2)",
        "CREATE TABLE item(id integer,root_tree_id text,_row_count integer,df_fields text,df_fbcolumns integer,df_custom_templates text,df_colswidth text,__full_mod_ts text)",
        "INSERT INTO item(id,_row_count,df_fbcolumns) VALUES(1,2,4),(2,1,3)",
    ]:
        if f["dialect"] == "postgres":
            stmt = stmt.replace("CREATE TABLE", "CREATE TEMP TABLE").replace(
                "INSERT INTO ", "INSERT INTO pg_temp."
            )
        con.execute(stmt)
    return con


def run(variant=None):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "f.json"
        path.write_text(
            json.dumps(
                fixtures("postgres", variant)
                if variant
                else fixtures("sqlite") + fixtures("postgres")
            )
        )
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--test",
                "virtual_parity",
                "--",
                "--ignored",
            ],
            env=dict(os.environ, ASQUEEL_VIRTUAL=str(path)),
            check=True,
        )
        data = json.loads(path.read_text())
        errors = []
        distances = []
        executed = []
        for f in data:
            dialect = f["dialect"]
            con = (
                connection(f)
                if dialect == "sqlite" or os.getenv("ASQUEEL_TEST_DSN")
                else None
            )
            count = 0
            try:
                for i, case in enumerate(f["cases"]):
                    a, b = case["python"], case["rust"]
                    if a != b:
                        errors.append(
                            (
                                dialect,
                                f["prepared"],
                                i,
                                {
                                    k: (a.get(k), b.get(k))
                                    for k in set(a) | set(b)
                                    if a.get(k) != b.get(k)
                                },
                            )
                        )
                    if con and "error" not in a and "error" not in b:
                        left, right = execute(con, a, dialect), execute(con, b, dialect)
                        assert left == right, (i, left, right)
                        if dialect == "postgres" and case.get("action") == "nearest":
                            from asqueel._sql_parameters import substitute_parameters

                            sql = substitute_parameters(
                                b["sql"],
                                lambda m: "%(" + m["parameter"] + ")s",
                                dialect,
                            )
                            with con.execute(sql, b["params"]) as cursor:
                                assert cursor.description[-1].type_code == 701  # float8
                                assert b["metadata"][-1]["dtype"] == "R", b["metadata"]
                                distances.append({
                                    "case": i,
                                    "prepared": f["prepared"],
                                    "column": cursor.description[-1].name,
                                    "oid": cursor.description[-1].type_code,
                                    "python_dtype": a["metadata"][-1]["dtype"],
                                    "rust_dtype": b["metadata"][-1]["dtype"],
                                    "same_rows": left == right,
                                    "ids": [r[0] for r in left[1]],
                                    "distances": [r[-1] for r in left[1]],
                                })
                        ids = [row[0] for row in left[1]]
                        if case["table"] == "app.document":
                            if case.get("columns") == "*":
                                assert ids == [1], ids
                            else:
                                assert ids == ["first"], ids
                        if case.get("action") == "nearest" and "limit" not in case:
                            assert ids == [3, 2, 7], ids
                        if case.get("action") == "hybrid" and "condition" not in case:
                            if case.get("mode") == "rerank":
                                assert ids[:2] == [2, 7] and set(ids[2:]) == {1, 4}, ids
                            elif case["vector"] is None:
                                assert set(ids) == {1, 2, 4, 7}, ids
                            elif "offset" not in case:
                                assert set(ids) == {1, 2, 3, 4, 7}, ids
                        executed.append({
                            "case": i,
                            "dialect": dialect,
                            "prepared": f["prepared"],
                            "table": case["table"],
                            "columns": case.get("columns"),
                            "action": case.get("action"),
                            "rows": len(right[1]),
                            "metadata": right[0],
                        })
                        count += 1
            finally:
                if con:
                    con.close()
            print(
                dialect,
                "prepared",
                f["prepared"],
                len(f["cases"]),
                "cases,",
                count,
                "paired executions",
            )
        if variant:
            assert len(distances) == (4 if os.getenv("ASQUEEL_TEST_DSN") else 0)
            if path := os.environ.get("ASQUEEL_SEARCH_VARIANTS"):
                Path(path, variant + ".json").write_text(
                    json.dumps({"executed": executed, "distances": distances}, indent=2)
                )
        elif path := os.environ.get("ASQUEEL_SEARCH_REPORT"):
            Path(path).write_text(json.dumps(executed, indent=2))
        if not variant and (path := os.environ.get("ASQUEEL_DISTANCE_REPORT")):
            Path(path).write_text(json.dumps(distances, indent=2))
        for err in errors:
            print("DIFF", *err)
        assert not errors, len(errors)


if __name__ == "__main__":
    run()
    for variant in ("hnsw", "ivfflat"):
        run(variant)
