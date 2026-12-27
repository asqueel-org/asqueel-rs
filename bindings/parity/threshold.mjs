// Invoked from the sibling JS checkout by threshold.py, with a read-only driver.
import assert from 'node:assert/strict';
import {defineModel} from '@asqueel/asqueel-js';
import {openNodePostgres} from '@asqueel/asqueel-js/adapters/postgres';

const [condition, {table, ...options}, optimized] = JSON.parse(process.env.THRESHOLD);
const model = defineModel(root => {
    const pkg = root.db({name:'sales', implementation:'postgres'}).packages()
        .package({name:'invc', sqlschema:'invc'});
    const customer = pkg.table({name:'customer', pkey:'id'});
    customer.column({name:'id', dtype:'I'});
    customer.formulaColumn({name:'avg_total', sql_formula:'@invoices.avg($total)'});
    customer.virtualRelation({name:'large_invoices', relation:'@invoices',
        condition:'$total > :var_limit', var_limit:'$avg_total'});
    customer.virtualRelation({name:'large_invoices_2025', relation:'@large_invoices', condition});
    const invoice = pkg.table({name:'invoice', pkey:'id'});
    invoice.column({name:'id', dtype:'I'});
    invoice.column({name:'customer_id', dtype:'I'})
        .relation({related_column:'invc.customer.id', relation_name:'invoices'});
    invoice.column({name:'date', dtype:'D'});
    invoice.column({name:'total', dtype:'I'});
});
const adapter = await openNodePostgres({connectionString:process.env.PARITY_DSN});
try {
    const db = model.queries(adapter);
    const q = db.table(table).query(options);
    const rows = await q.fetch();
    assert.equal(db.readCompiler.nativeCalls, 1);
    assert.equal(q.compiled.sql.match(/AVG\(/g).length, 4);
    // JS currently compiles raw SQL. Also verify the optimized SQL with its driver.
    const names = Object.keys(rows[0]);
    const arrays = records => records.map(row => {
        assert.deepEqual(Object.keys(row), names);
        return names.map(key => row[key] === null ? null : Number(row[key]));
    });
    console.log(JSON.stringify({names, rows:arrays(rows), optimized:arrays(await adapter.query(optimized))}));
} finally {
    await adapter.close();
}
