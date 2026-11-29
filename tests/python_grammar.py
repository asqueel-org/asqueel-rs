"""Check the Rust builder's schema against SqlDatabaseConfig in the reference checkout."""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory

from asqueel import SqlDatabaseConfig


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--update", action="store_true")
    args = parser.parse_args()
    target = Path(__file__).resolve().parents[1] / "grammar" / "configuration-grammar.json"
    with TemporaryDirectory() as directory:
        reference = Path(directory) / target.name
        SqlDatabaseConfig.to_grammar(reference)
        if args.update:
            target.parent.mkdir(exist_ok=True)
            target.write_bytes(reference.read_bytes())
        assert target.read_bytes() == reference.read_bytes(), "regenerate with --update and review the diff"
    print("SqlDatabaseConfig grammar matches the Python export byte for byte.")
