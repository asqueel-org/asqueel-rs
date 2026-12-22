"""SQL Server for internal fixtures. Never connect to a pre-existing instance."""

import os
import secrets
import subprocess
import time
from contextlib import closing, contextmanager

IMAGE = "mcr.microsoft.com/mssql/server:2022-latest"


@contextmanager
def temporary_mssql(*, pytest_env=False):
    import pymssql

    if os.environ.get("ASQUEEL_TEST_MSSQL") != "1":
        raise RuntimeError(
            "Enable the disposable SQL Server Developer container explicitly"
        )
    password = secrets.token_urlsafe(27) + "aZ9!"
    container = subprocess.check_output(
        [
            "docker",
            "run",
            "--pull=never",
            "--platform=linux/amd64",
            "--detach",
            "--rm",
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
            except pymssql.Error:
                if time.monotonic() >= deadline:
                    raise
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
            ["docker", "rm", "-f", container], check=True, stdout=subprocess.DEVNULL
        )
        print("SQL Server container removed", flush=True)
