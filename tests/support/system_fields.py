"""Exhaustive enable/disable matrix for individual sysFields columns."""

import itertools

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source

COLUMNS = {
    "id": "id",
    "ins": "__ins_ts",
    "ldel": "__del_ts",
    "upd": "__mod_ts",
    "user_ins": "__ins_user",
    "user_upd": "__mod_user",
    "draft": "__is_draft",
    "syscode": "__syscode",
}


def profiles():
    for bits in itertools.product((False, True), repeat=len(COLUMNS)):
        yield dict(zip(COLUMNS, bits, strict=True)), None, False
    for field, before in itertools.product(COLUMNS, (False, True)):
        yield dict.fromkeys(COLUMNS, True), field, before


def fixtures(dialect, schema, compile_case):
    for options, override, before in profiles():
        cfg = SqlDatabaseConfig()
        root = cfg.source.db("system", implementation=dialect)
        root.connection(
            "main",
            **(
                {"dsn": "application_name=option_parity"}
                if dialect == "postgres"
                else {"database": ":memory:"}
            ),
        )
        pkg = root.packages().package("app", sqlprefix=False, sqlschema=schema)
        key = "id" if options["id"] else "title"
        table = pkg.table("node", pkey=key)
        if not before:
            table.column("title", dtype="T")
        if override:
            table.column(
                COLUMNS[override], name_long="Override", sqlname="alt_" + override
            )
        if before:
            table.column("title", dtype="T")
        table.options().sysFields(**options, group="meta", group_name="Audit")
        sources = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db = AsqueelDb(cfg)
        db.compiler.context_class = _TreeContext
        try:
            cases = [
                compile_case(db, dialect, columns="*", order_by="$title"),
                compile_case(
                    db,
                    dialect,
                    columns="$title,$__record_pointer",
                    exclude_draft=False,
                    exclude_logical_deleted=False,
                    where="$title <> :skip",
                    sqlparams={"skip": "Beta"},
                    order_by="$title",
                ),
            ]
            if override:
                column = next(
                    c
                    for c in cases[0]["python"]["metadata"]
                    if c["name"] == COLUMNS[override]
                )
                assert column["ui"]["name_long"] == "Override"
                assert "alt_" + override in cases[0]["python"]["sql"]
                options.update(override=override, before=before)
        finally:
            db.close()
        for i, source in enumerate(sources):
            yield {
                "source": source,
                "prepared": bool(i),
                "dialect": dialect,
                "options": options,
                "cases": cases,
            }


def check(result, options, case):
    metadata, rows = result
    names = [name for name, _ in metadata]
    keys = {"Beta": "b", "Delta": "d", "Gamma": "c", "Root": "a"}
    override = options.get("override")
    if override == "id":
        keys = {name: "alt" + key for name, key in keys.items()}
    if case:
        assert names == ["title", "__record_pointer"]
        expected = [
            (title, "app.node." + (key if options["id"] else title))
            for title, key in keys.items()
            if title != "Beta"
        ]
        assert [tuple(r) for r in rows] == expected, (options, rows)
        return [r[0] for r in rows]
    selected = [field for flag, field in COLUMNS.items() if options[flag]]
    assert names == [*selected, "title"], (options, names)
    visible = [
        t
        for t in keys
        if not (
            (options["draft"] and t == ("Beta" if override == "draft" else "Delta"))
            or (options["ldel"] and t == ("Root" if override == "ldel" else "Gamma"))
        )
    ]
    assert [r[-1] for r in rows] == visible, (options, rows)
    for row in rows:
        fields = dict(zip(names, row, strict=True))
        if options["id"]:
            assert fields["id"] == keys[fields["title"]]
        for name, value in (("__ins_user", "creator"), ("__mod_user", "editor")):
            if name in fields:
                assert fields[name] == (
                    "other" if COLUMNS.get(override) == name else value
                )
        if override in ("ins", "upd"):
            assert str(fields[COLUMNS[override]]).startswith("2025-03-04")
        if override == "syscode":
            assert fields["__syscode"] == "replacement"
        if options["ldel"]:
            assert fields["__del_ts"] is None
        if options["draft"]:
            assert fields["__is_draft"] in (False, None)
    return visible


def conflicts(dialect):
    wrong = [(name, "dtype", "I") for name in COLUMNS.values()]
    wrong.extend(
        [
            ("__syscode", "size", "24"),
            ("__syscode", "unique", False),
            ("__syscode", "indexed", False),
        ]
    )
    for name, key, value in wrong:
        cfg = SqlDatabaseConfig()
        table = (
            cfg.source.db("bad", implementation=dialect)
            .packages()
            .package("app")
            .table("items", pkey="id")
        )
        table.column(name, **{key: value})
        table.options().sysFields(draft=True, syscode=True)
        try:
            prepare_source(cfg)
        except ValueError as exc:
            assert f"app.items.{name}: conflicts with sysFields {key}" == str(exc)
            yield {"source": cfg.source.to_tytx(), "errors": [str(exc)]}
        else:
            raise AssertionError((name, key, value))
