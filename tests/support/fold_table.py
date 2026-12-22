"""Export the result-name comparison data for the Python 3.12 reference."""

import sys
import unicodedata
from pathlib import Path

TABLE = Path(__file__).resolve().parents[2] / "src" / "casefold.txt"


def export():
    if unicodedata.unidata_version != "15.0.0":
        raise SystemExit("Use Python 3.12 with Unicode 15.0.0 to check casefold.txt")
    # ASCII is handled directly. No mapping is needed for unchanged scalars.
    return "".join(
        f"{c}{c.casefold()}\n"
        for c in map(chr, range(128, sys.maxunicode + 1))
        if c != c.casefold()
    ).encode()


if __name__ == "__main__":
    data = export()
    if sys.argv[1:] == ["--write"]:
        TABLE.write_bytes(data)
    if TABLE.read_bytes() != data:
        raise SystemExit(
            "Regenerate src/casefold.txt with tests/support/fold_table.py --write"
        )
    print(len(data.splitlines()), "non-ASCII casefold mappings verified")
