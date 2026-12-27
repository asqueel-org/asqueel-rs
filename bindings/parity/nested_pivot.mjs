// Run from the sibling JS checkout by nested_pivot.py.
import assert from 'node:assert/strict';
import {defineModel} from '@asqueel/asqueel-js';
import {openNodePostgres} from '@asqueel/asqueel-js/adapters/postgres';

const [layers, optimized] = JSON.parse(process.env.NESTED_PIVOT);
const model = defineModel(root => {
    const pkg = root.db({name:'sales', implementation:'postgres'}).packages()
        .package({name:'mix', sqlschema:'mix', sqlprefix:false});
    const customer = pkg.table({name:'customer', pkey:'id'});
    customer.column({name:'id', dtype:'I'});
    customer.column({name:'state', dtype:'T'});
    customer.column({name:'kind', dtype:'T'});
    const invoice = pkg.table({name:'invoice', pkey:'id'});
    invoice.column({name:'id', dtype:'I'});
    invoice.column({name:'customer_id', dtype:'I'})
        .relation({related_column:'mix.customer.id', relation_name:'invoices'});
    invoice.column({name:'issued', dtype:'D'});
    invoice.column({name:'total', dtype:'I'});
    invoice.formulaColumn({name:'year', sql_formula:'EXTRACT(YEAR FROM $issued)', dtype:'I'});
});
const adapter = await openNodePostgres({connectionString:process.env.PARITY_DSN});
try {
    const db = model.queries(adapter);
    const q = layers.reduce((parent, options) => parent.query(options), db.table('mix.customer'));
    const rows = await q.fetch();
    assert.ok(db.readCompiler.nativeCalls > 0);
    assert.equal(q.compiled.sql.split('FROM "mix"."invoice"').length, 6);
    const names = Object.keys(rows[0]);
    const arrays = records => records.map(row => {
        assert.deepEqual(Object.keys(row), names);
        return names.map((key, i) => i >= 3 && row[key] !== null ? Number(row[key]) : row[key]);
    });
    // The automatic JS path uses the raw entry point. Check optimized SQL separately.
    console.log(JSON.stringify({names, rows:arrays(rows), optimized:arrays(await adapter.query(optimized))}));
} finally {
    await adapter.close();
}
