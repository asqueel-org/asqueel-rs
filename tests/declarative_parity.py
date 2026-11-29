"""Compare the customer source of three independent native declarations."""

import json
from pathlib import Path
import subprocess

from asqueel import SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]
JS = PROJECT.parent / "asqueel-js"


def python_source(database):
    model = SqlDatabaseConfig()
    db = model.source.db("gallery_customers", implementation="sqlite")
    db.connection("main", database=database)
    customer = db.packages().package("app", sqlschema="main", sqlprefix=False).table("customer", pkey="id")
    customer.column("id", size=":22")
    customer.column("name", notnull=True)
    customer.column("email", notnull=True, unique=True)
    return model.source.to_tytx()


def payload(wire):
    body, suffix = wire.strip().rsplit("::", 1)
    assert suffix == "X"
    return json.loads(body)


def check():
    database = "customers.sqlite"
    rust = subprocess.check_output(["cargo", "run", "--quiet", "--example", "customer_model", "--", database],
                                   cwd=PROJECT, text=True)
    js = subprocess.check_output(["node", "--input-type=module", "-", database, rust.strip()], cwd=JS, text=True, input="""
import {SqlDatabaseConfig, SqlBuilder} from './src/index.js';
const model = new SqlDatabaseConfig();
const db = model.root.db({name:'gallery_customers', implementation:'sqlite'});
db.connection({name:'main', database:process.argv[2]});
const table = db.packages().package({name:'app',sqlschema:'main',sqlprefix:false}).table({name:'customer',pkey:'id'});
table.column({name:'id',size:':22'});
table.column({name:'name',notnull:true});
table.column({name:'email',notnull:true,unique:true});
console.log(JSON.stringify([model.toTytx(), SqlBuilder.fromTytx(process.argv[3]).toTytx()]));
""")
    reference = payload(python_source(database))
    assert reference["__cls"] == "SqlSourceBag"
    assert len(reference["rows"]) == 10
    for source in [rust, *json.loads(js)]:
        assert payload(source) == reference
    print("Python, JavaScript and Rust agree on all 10 ordered SqlSourceBag nodes; JS reopens the Rust source.")


if __name__ == "__main__":
    check()
