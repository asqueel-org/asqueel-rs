"""Disposable databases for internal SQL parity tests."""

import os
import re
import sqlite3
from contextlib import closing, contextmanager


@contextmanager
def connection(engine, root):
    if engine == "sqlite":
        with closing(sqlite3.connect(":memory:")) as db:
            yield db
    elif engine == "duckdb":
        import duckdb

        with duckdb.connect() as db:
            yield db
    elif engine == "mssql":
        if __package__:
            from .temporary_mssql import temporary_mssql
        else:
            from temporary_mssql import temporary_mssql

        with temporary_mssql() as db:
            yield db
    elif engine == "mysql":
        import pymysql

        schema = (root / "schema").read_text().strip()
        assert re.fullmatch("asq_[0-9a-f]{32}", schema)
        with (
            pymysql.connect(
                host="127.0.0.1",
                port=int(os.environ["ASQUEEL_MYSQL_PORT"]),
                user="root",
                password=os.environ["ASQUEEL_MYSQL_PASSWORD"],
                sql_mode="ANSI_QUOTES,PIPES_AS_CONCAT,NO_BACKSLASH_ESCAPES",
            ) as db,
            db.cursor() as c,
        ):
            c.execute(f"CREATE DATABASE {schema}")
            try:
                db.select_db(schema)
                yield db
            finally:
                c.execute(f"DROP DATABASE {schema}")
    else:
        raise ValueError(engine)
