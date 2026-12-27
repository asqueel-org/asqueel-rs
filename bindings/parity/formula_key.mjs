// Run from the sibling JS checkout by formula_key.py.
import assert from 'node:assert/strict';
import {defineModel} from '@asqueel/asqueel-js';
import {openNodePostgres} from '@asqueel/asqueel-js/adapters/postgres';

const [select, {table, ...options}, optimized] = JSON.parse(process.env.FORMULA_KEY);
const model = defineModel(root => {
    const pkg = root.db({name:'sales', implementation:'postgres'}).packages()
        .package({name:'shop', sqlschema:'shop', sqlprefix:false});
    const add = name => {
        const t = pkg.table({name, pkey:'id'});
        t.column({name:'id', dtype:'I'});
        return t;
    };
    const customer = add('customer');
    customer.formulaColumn({name:'best_product_id', select})
        .relation({related_column:'shop.product.id', relation_name:'best_for'});
    add('invoice').column({name:'customer_id', dtype:'I'})
        .relation({related_column:'shop.customer.id', relation_name:'invoices'});
    add('product').column({name:'description', dtype:'T'});
    const line = add('line');
    line.column({name:'invoice_id', dtype:'I'})
        .relation({related_column:'shop.invoice.id', relation_name:'lines'});
    line.column({name:'product_id', dtype:'I'})
        .relation({related_column:'shop.product.id', relation_name:'lines'});
    line.column({name:'amount', dtype:'I'});
});
const adapter = await openNodePostgres({connectionString:process.env.PARITY_DSN});
try {
    const db = model.queries(adapter);
    const q = db.table(table).query(options);
    const rows = await q.fetch();
    assert.equal(db.readCompiler.nativeCalls, 1);
    assert.equal(q.compiled.sql.match(/LIMIT 1/g).length, 2);
    const names = Object.keys(rows[0]);
    const arrays = records => records.map(row => {
        assert.deepEqual(Object.keys(row), names);
        return names.map(key => row[key]);
    });
    // The JS binding compiles raw SQL. Check the optimized plan on the same connection.
    console.log(JSON.stringify({names, rows:arrays(rows), optimized:arrays(await adapter.query(optimized))}));
} finally {
    await adapter.close();
}
