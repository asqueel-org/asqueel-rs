import {SqlBuilder, SqlDatabaseConfig} from '../../asqueel-js/src/index.js';
import {migrateSQLite} from '../../asqueel-js/src/sqlite.js';
import {nativeSQLite} from '../../asqueel-js/test/native-sqlite.js';

const model = new SqlDatabaseConfig();
const db = model.root.db({name: 'hooks', implementation: 'sqlite'});
db.connection({name: 'main', database: process.argv[3]});
// JS declares the effective package attributes directly.
const pkg = db.packages().package({name: 'sales', sqlschema: 'main', sqlprefix: false});
const customer = pkg.table({name: 'customer', pkey: 'id'});
customer.column({name: 'id', dtype: 'I'});
customer.column({name: 'name', dtype: 'T', onInserting: 'trimName', onUpdating: 'trimName', onUpdated: 'nameUpdated',
    onDeleting: 'nameDeleting', onDeleted: 'nameDeleted'});

function customerName(name) {
    if (!name) throw new Error('customer name is empty');
    return name.toUpperCase();
}

const events = [];
function trace(event, table, field, record, old) {
    events.push([event, table, field, record.name, structuredClone(old ?? null)]);
}
const hooks = {'sales.customer': {
    trigger_trimName(record, {fldname, tblname, old_record}) {
        trace('trimName', tblname, fldname, record, old_record);
        record[fldname] = record[fldname].trim();
    },
    trigger_onInserting(record) {
        trace('onInserting', this.fullname, null, record);
        record.name = customerName(record.name);
    },
    trigger_onUpdating(record, {old_record}) {
        trace('onUpdating', this.fullname, null, record, old_record);
        record.name = customerName(record.name);
    },
    trigger_nameUpdated(record, {fldname, tblname, old_record}) {
        trace('nameUpdated', tblname, fldname, record, old_record);
    },
    trigger_onUpdated(record, {old_record}) {
        trace('onUpdated', this.fullname, null, record, old_record);
    },
    protect_delete(record) {
        trace('protect_delete', this.fullname, null, record);
    },
    trigger_nameDeleting(record, {fldname, tblname}) {
        trace('nameDeleting', tblname, fldname, record);
    },
    trigger_onDeleting(record) {
        trace('onDeleting', this.fullname, null, record);
        record.id = 2;
    },
    trigger_nameDeleted(record, {fldname, tblname}) {
        trace('nameDeleted', tblname, fldname, record);
    },
    trigger_onDeleted(record) {
        trace('onDeleted', this.fullname, null, record);
        if (record.name === 'FAIL_DELETE') throw new Error('post-delete hook failure');
    },
    trigger_releaseCounters(record) {
        trace('releaseCounters', this.fullname, null, record);
    },
}};

const reopened = SqlBuilder.fromTytx(process.argv[2]);
const adapter = nativeSQLite(process.argv[3]);
try {
    await migrateSQLite(adapter, reopened.toMigration());
    const session = reopened.queries(adapter, {hooks});
    const cases = [];
    const table = session.table('sales.customer');
    let lastSaved;
    for (const [op, id, name, withOld] of [
        ['insert', 2, '   '], ['insert', 1, '  Ada  '], ['insert', 2, '   '],
        ['update', 1, '  Grace  ', true], ['update', 1, '  Eve  '], ['update', 1, '   ', true],
        ['insert', 2, 'fail_delete'], ['delete', 1, 'EVE'], ['delete', 2, 'FAIL_DELETE'],
    ]) {
        let record = null, error = null;
        try {
            record = (await table[op]({id, name}, withOld ? {old_record: structuredClone(lastSaved)} : {})) ?? null;
            lastSaved = record;
        }
        catch (err) { error = err.message; }
        const rows = await adapter.query('SELECT id, name FROM customer ORDER BY id');
        cases.push({record, error, events: events.splice(0), rows});
    }
    console.log(JSON.stringify({source: model.toTytx(), reopened: reopened.toTytx(), cases}));
} finally { await adapter.close(); }
