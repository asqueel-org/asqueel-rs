"""Shared fixture for independent measure and selector tests."""

from asqueel import SqlDatabaseConfig
from support.bundle_expectations import ITEMS


def entry_config(dialect, schema, *, named=False, projections=(), quantity_type="L"):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("bundles", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=bundle_variants"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    pkg = root.packages().package("app", sqlschema=schema, sqlprefix=False)
    clients = pkg.table("clients", pkey="id")
    clients.column("id", dtype="L")
    clients.column("minimum", dtype="L")
    clients.column("peer_id", dtype="L").relation(
        "app.clients.id", relation_name="peers"
    )
    table = pkg.table("entries", pkey="id")
    table.column("id", dtype="L")
    table.column("client_id", dtype="L").relation(
        "app.clients.id", relation_name="items"
    )
    table.column("qty", dtype=quantity_type)
    table.column("amount", dtype="L")
    table.column("code", dtype="T")
    table.column("tag", dtype="T")
    if named:
        clients.virtualRelation(
            "latest_projected",
            relation="@items",
            query={"columns": "$id,$amount"},
            order_by="$id DESC",
            limit=1,
        )
        clients.virtualRelation(
            "latest", relation="@items", order_by="$id DESC", limit=1
        )
        clients.virtualRelation(
            "unique_item", relation="@items", condition="$id=11", one_one=True
        )
    for name, options in projections:
        clients.virtualRelation(name, relation="@items", **options)
    return cfg


def populate(cur, dialect):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cur.execute(f"{create} clients(id int PRIMARY KEY,minimum int,peer_id int NULL)")
    cur.execute(
        f"{create} entries(id int PRIMARY KEY,client_id int NULL,qty int NULL,amount int NULL,code varchar(12) NULL, tag varchar(12) NULL)"
    )
    cur.execute("INSERT INTO clients VALUES(1,0,2),(2,3,1),(3,1,NULL)")
    marker = "%s" if dialect in ("postgres", "mssql", "mysql") else "?"
    cur.executemany(
        f"INSERT INTO entries VALUES ({','.join([marker] * len(ITEMS[0]))})",
        ITEMS[::-1],
    )
