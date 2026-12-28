// Run from the sibling JS checkout by pair_pivot.py.
import assert from 'node:assert/strict';
import {defineModel} from '@asqueel/asqueel-js';
import {openNodePostgres} from '@asqueel/asqueel-js/adapters/postgres';

const [layers, optimized] = JSON.parse(process.env.PAIR_PIVOT);
const model = defineModel(root => {
    const pkg = root.db({name:'sales', implementation:'postgres'}).packages()
        .package({name:'pairs', sqlschema:'pairs', sqlprefix:false});
    const invoice = pkg.table({name:'invoice', pkey:'id'});
    invoice.column({name:'id', dtype:'I'});
    invoice.column({name:'customer_id', dtype:'I'});
    invoice.column({name:'date', dtype:'D'});
    invoice.formulaColumn({name:'year', sql_formula:'EXTRACT(YEAR FROM $date)', dtype:'I'});
    const line = pkg.table({name:'line', pkey:'id'});
    for (const name of ['id','product_id','tot_price']) line.column({name, dtype:'I'});
    line.column({name:'invoice_id',dtype:'I'}).relation({related_column:'pairs.invoice.id',relation_name:'lines'});
    line.aliasColumn({name:'buyer',relation_path:'@invoice_id.customer_id'});
    line.aliasColumn({name:'year',relation_path:'@invoice_id.year'});
    line.formulaColumn({name:'amount',sql_formula:'COALESCE($tot_price,0)',dtype:'N'});
    line.virtualRelation({name:'purchases',table:'pairs.line',condition:'$product_id=:var_product AND $buyer=:var_buyer',
        var_product:'$product_id',var_buyer:'$buyer'});
});
const adapter = await openNodePostgres({connectionString:process.env.PARITY_DSN});
try {
    const db = model.queries(adapter);
    const q = layers.reduce((parent, options) => parent.query(options), db.table('pairs.line'));
    const rows = await q.fetch();
    assert.ok(db.readCompiler.nativeCalls > 0);
    assert.equal(q.compiled.sql.split('FROM "pairs"."line"').length, 4);
    const names = Object.keys(rows[0]);
    const arrays = records => records.map(row => {
        assert.deepEqual(Object.keys(row), names);
        return names.map((key, i) => i >= 2 && row[key] !== null ? Number(row[key]) : row[key]);
    });
    // The automatic JS path uses the raw entry point. Check optimized SQL separately.
    console.log(JSON.stringify({names, rows:arrays(rows), optimized:arrays(await adapter.query(optimized))}));
} finally {
    await adapter.close();
}
