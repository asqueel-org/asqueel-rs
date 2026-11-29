"""Compare the authored billing recipes and their later reference checks."""

import json
import subprocess

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.configuration import compose_recipe
from asqueel.validators import SqlModelValidationError

from declarative_parity import JS, PROJECT, payload


def python_model(target, columns):
    model = SqlDatabaseConfig()
    db = model.source.db("billing", implementation="sqlite")
    app = db.packages().package("app")
    invoice = app.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("customer_id", dtype="I").relation(target)
    invoice.index(columns)
    app.table("customer", pkey="id").column("id", dtype="I")
    return compose_recipe(model)


def js_models(target, columns, rust_source):
    # Exercise the same compose/resolve boundary as asqueel-js/test/model-cases.js.
    result = subprocess.check_output(
        ["node", "--input-type=module", "-", target, columns, rust_source],
        cwd=JS, text=True, input="""
import {SqlBuilder, SqlDatabaseConfig, composeModels} from './src/index.js';
const [target, columns, wire] = process.argv.slice(2);
const model = new SqlDatabaseConfig();
const app = model.root.db({name:'billing', implementation:'sqlite'}).packages().package({name:'app'});
const invoice = app.table({name:'invoice', pkey:'id'});
invoice.column({name:'id', dtype:'I'});
invoice.column({name:'customer_id', dtype:'I'}).relation({related_column:target});
invoice.index({columns});
app.table({name:'customer', pkey:'id'}).column({name:'id', dtype:'I'});
function check(builder) {
    const recipe = composeModels(builder);
    const source = recipe.toTytx();
    try { recipe.resolve(); }
    catch (error) { return [source, error.message]; }
    return [source, null];
}
console.log(JSON.stringify([check(model), check(SqlBuilder.fromTytx(wire))]));
""")
    return json.loads(result)


def check(target, columns, bad_ref=None, error_path=None):
    model = python_model(target, columns)
    reference = payload(model.source.to_tytx())
    assert reference["__cls"] == "SqlSourceBag"
    rust = subprocess.run(
        ["cargo", "run", "--quiet", "--example", "invoice_model", "--", target, columns],
        cwd=PROJECT, text=True, capture_output=True)
    assert rust.stdout.strip(), rust.stderr
    assert payload(rust.stdout) == reference
    try:
        AsqueelDb(model)
        python_error = None
    except SqlModelValidationError as error:
        python_error = str(error)
    for wire, js_error in js_models(target, columns, rust.stdout.strip()):
        assert payload(wire) == reference
        if bad_ref is None:
            assert js_error is None, js_error
        else:
            assert js_error and bad_ref in js_error, js_error
    if bad_ref is None:
        assert python_error is None, python_error
        assert rust.returncode == 0, rust.stderr
    else:
        assert rust.returncode != 0
        for message in (python_error, rust.stderr):
            assert message and error_path in message and bad_ref in message, message
    return len(reference["rows"])


if __name__ == "__main__":
    count = check("app.customer.id", "customer_id,id")
    check("app.customer.missing", "customer_id,id", "missing", "invoice.columns.customer_id.relation_0")
    check("app.customer.id", "customer_id,missing", "missing", "invoice.indexes.invoice_customer_id_missing_key")
    print(f"All three languages agree on {count} ordered billing nodes and reject both broken references after declaration.")
