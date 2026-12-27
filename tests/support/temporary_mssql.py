"""SQL Server for internal fixtures. Never connect to a pre-existing instance."""

import os
import secrets
import subprocess
import time
from contextlib import ExitStack, closing, contextmanager

IMAGE = "mcr.microsoft.com/mssql/server:2025-latest"


class _StartupTimeout(RuntimeError):
    pass


@contextmanager
def temporary_mssql(*, pytest_env=False):
    # Retry only a failed login during startup, never a fixture or a query.
    with ExitStack() as stack:
        for attempt in range(2):
            try:
                connection = stack.enter_context(_instance(pytest_env))
                break
            except _StartupTimeout:
                if attempt:
                    raise
                print(
                    "SQL Server startup failed, retrying in a fresh container",
                    flush=True,
                )
        yield connection


@contextmanager
def _instance(pytest_env):
    import pymssql

    if os.environ.get("ASQUEEL_TEST_MSSQL") != "1":
        raise RuntimeError(
            "Enable the disposable SQL Server Developer container explicitly"
        )
    password = "aZ9!" + secrets.token_urlsafe(27)
    container = subprocess.check_output(
        [
            "docker",
            "run",
            "--pull=never",
            "--platform=linux/amd64",
            "--detach",
            "-p",
            "127.0.0.1::1433",
            "-e",
            "ACCEPT_EULA=Y",
            "-e",
            "MSSQL_PID=Developer",
            "-e",
            "MSSQL_SA_PASSWORD",
            IMAGE,
        ],
        env=dict(os.environ, MSSQL_SA_PASSWORD=password),
        text=True,
    ).strip()
    try:
        addr = subprocess.check_output(
            ["docker", "port", container, "1433/tcp"], text=True
        ).strip()
        host, port = addr.split(":")
        assert host == "127.0.0.1" and port.isdigit()
        deadline = time.monotonic() + 120
        while True:
            try:
                db = pymssql.connect(
                    server=host,
                    port=port,
                    user="sa",
                    password=password,
                    login_timeout=3,
                    timeout=30,
                    autocommit=True,
                )
                break
            except pymssql.Error as exc:
                running = subprocess.check_output(
                    ["docker", "inspect", "-f", "{{.State.Running}}", container],
                    text=True,
                ).strip()
                if running != "true" or time.monotonic() >= deadline:
                    raise _StartupTimeout("SQL Server unavailable at startup") from exc
                time.sleep(1)
        with closing(db):
            with closing(db.cursor()) as c:
                c.execute("SELECT SERVERPROPERTY('ProductVersion')")
                print("SQL Server ready", c.fetchone()[0], flush=True)
                c.execute("CREATE DATABASE asqueel_fixture")
                c.execute("USE asqueel_fixture")
                c.execute("SET QUOTED_IDENTIFIER ON")
            if pytest_env:
                yield dict(
                    os.environ,
                    GNR_TEST_MSSQL_HOST=host,
                    GNR_TEST_MSSQL_PORT=port,
                    GNR_TEST_MSSQL_USER="sa",
                    GNR_TEST_MSSQL_PASSWORD=password,
                )
            else:
                yield db
    finally:
        subprocess.run(
            ["docker", "rm", "-fv", container], check=True, stdout=subprocess.DEVNULL
        )
        print("SQL Server container removed", flush=True)
