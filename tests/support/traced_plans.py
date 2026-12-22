"""Capture each labelled raw Rust plan and its own Parol reductions."""

import json
import os
import re
import subprocess
from decimal import Decimal


def compile_traced(path, data):
    path.write_text(json.dumps(data))
    result = subprocess.run(
        [
            "cargo",
            "test",
            "--offline",
            "--test",
            "virtual_parity",
            "python_virtual_plans",
            "--",
            "--ignored",
            "--nocapture",
        ],
        env=dict(
            os.environ,
            ASQUEEL_RAW_SQL="1",
            ASQUEEL_VIRTUAL=str(path),
            ASQUEEL_PAROL_TRACE="1",
        ),
        text=True,
        stderr=subprocess.PIPE,
        check=False,
    )
    if result.returncode:
        raise AssertionError(result.stderr[-2000:])
    chunks = re.split(r"^probe (\w+)\n", result.stderr, flags=re.MULTILINE)
    assert chunks[1::2] == [
        case["trace_label"] for item in data for case in item["cases"]
    ]
    return json.loads(path.read_text()), iter(chunks[2::2])


def encode(value):
    # MySQL SUM(int) returns Decimal. The cursor type stays in columns.
    if isinstance(value, Decimal) and value == value.to_integral_value():
        return int(value)
    raise TypeError(type(value))
