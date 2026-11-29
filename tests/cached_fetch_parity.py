"""Run with the sibling Asqueel Python test environment and ASQUEEL_TEST_DSN."""
import asyncio
import errno
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

import psycopg
from psycopg.conninfo import make_conninfo

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT.parent / "asqueel"))
from tests.cached_fetch.test_fetch import GROUPS, declare, enable, fill
from tests.option_tables_support import migrated_db


async def measured_create(command, env, info):
    """Count server-to-client bytes on the native driver's connection, including startup."""
    finished = asyncio.get_running_loop().create_future()

    async def relay(reader, writer):
        transferred = 0
        while chunk := await reader.read(65536):
            writer.write(chunk)
            await writer.drain()
            transferred += len(chunk)
        if writer.can_write_eof():
            try:
                writer.write_eof()
            except OSError as error:
                if error.errno != errno.ENOTCONN:
                    raise
        return transferred

    async def forward(reader, writer):
        try:
            if info.host.startswith("/"):
                upstream, outgoing = await asyncio.open_unix_connection(
                    f"{info.host}/.s.PGSQL.{info.port}")
            else:
                upstream, outgoing = await asyncio.open_connection(info.host, info.port)
            try:
                _, received = await asyncio.gather(relay(reader, outgoing), relay(upstream, writer))
                finished.set_result(received)
            finally:
                outgoing.close()
        except Exception as error:
            finished.set_exception(error)
        finally:
            writer.close()

    with TemporaryDirectory(dir="/tmp") as proxy_dir:
        proxy = await asyncio.start_unix_server(forward, path=f"{proxy_dir}/.s.PGSQL.{info.port}")
        async with proxy:
            dsn = make_conninfo(env["ASQUEEL_PG_DSN"], host=proxy_dir, port=info.port)
            proc = await asyncio.create_subprocess_exec(
                *command, env={**env, "ASQUEEL_PG_DSN": dsn}, stdout=asyncio.subprocess.PIPE)
            output, _ = await proc.communicate()
            if proc.returncode:
                raise RuntimeError(f"Rust cached fetch exited with {proc.returncode}")
            return json.loads(output), await asyncio.wait_for(finished, 10)


def check():
    subprocess.run(["cargo", "build", "--offline", "--quiet", "--example", "cached_fetch"],
                   cwd=PROJECT, check=True)
    target = Path(os.environ.get("CARGO_TARGET_DIR", PROJECT / "target"))
    program = str((PROJECT / target / "debug/examples/cached_fetch").resolve())
    with TemporaryDirectory() as tmp, migrated_db("postgres", Path(tmp), declare, declare_db=enable) as db:
        fill(db, 500_000)
        table = db.table("app.item")
        schema = table.model.sqlschema
        count = table.query(columns="$id, $grp").fetch(destinationName="python:all")

        with psycopg.connect(db.conninfo) as conn:
            info = conn.info
            dsn = make_conninfo(db.conninfo, host=info.host, port=info.port, user=info.user)
            env = {**os.environ, "ASQUEEL_PG_DSN": dsn}
            command = [program, schema, "rust:all", "create"]
            native_count, received = asyncio.run(measured_create(command, env, info))
            assert native_count == count == 500_000
            assert received < 65536, f"{received} bytes received during materialization"
            cache = conn.execute("""
                SELECT c.relpersistence, k.rowcount, (SELECT count(*) FROM _asql_.prust_all)
                FROM _asql_._asql_cached_fetch k JOIN pg_class c
                ON c.oid = to_regclass(format('%I.%I', k.sqlschema, k.sqltable))
                WHERE k.id = 'rust:all'
            """).fetchone()
            assert cache == ("u", 500_000, 500_000), cache

        # The creating Rust process has exited. Reopen each snapshot from both clients.
        expected = [{"id": i, "grp": GROUPS[i % len(GROUPS)], "_rowidx": i}
                    for i in range(499_990, 500_000)]
        for key in ("python:all", "rust:all"):
            python = [dict(r) for r in table.cached(key).query(start=499_990, count=30).fetch()]
            rust = json.loads(subprocess.check_output([program, schema, key, "page"], env=env))
            assert rust == python == expected, (rust, python)
        print(f"PostgreSQL: {count:,} rows in both snapshots, {received:,} bytes received by Rust "
              "during creation; both clients read the same final 10 rows from both snapshots.")


if __name__ == "__main__":
    check()
