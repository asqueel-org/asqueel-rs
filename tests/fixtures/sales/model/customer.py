from copy import deepcopy


class Table:
    def config_db(self, pkg):
        customer = pkg.table('customer', pkey='id')
        customer.column('id', dtype='I')
        customer.column('name', dtype='T', onInserting='trimName', onUpdating='trimName',
                        onUpdated='nameUpdated', onDeleting='nameDeleting', onDeleted='nameDeleted')

    def trace(self, event, record, field=None, old_record=None, table=None):
        self.events.append([event, table or self.fullname, field, record['name'], deepcopy(old_record)])

    def trigger_trimName(self, record, fldname, tblname, old_record=None):
        self.trace('trimName', record, fldname, old_record, tblname)
        record[fldname] = record[fldname].strip()

    def customer_name(self, name):
        if not name:
            raise ValueError('customer name is empty')
        return name.upper()

    def trigger_onInserting(self, record):
        self.trace('onInserting', record)
        record['name'] = self.customer_name(record['name'])

    def trigger_onUpdating(self, record, old_record=None):
        self.trace('onUpdating', record, old_record=old_record)
        record['name'] = self.customer_name(record['name'])

    def trigger_nameUpdated(self, record, fldname, tblname, old_record=None):
        self.trace('nameUpdated', record, fldname, old_record, tblname)

    def trigger_onUpdated(self, record, old_record=None):
        self.trace('onUpdated', record, old_record=old_record)

    def protect_delete(self, record):
        self.trace('protect_delete', record)

    def trigger_nameDeleting(self, record, fldname, tblname):
        self.trace('nameDeleting', record, fldname, table=tblname)

    def trigger_onDeleting(self, record):
        self.trace('onDeleting', record)
        record['id'] = 2

    def trigger_nameDeleted(self, record, fldname, tblname):
        self.trace('nameDeleted', record, fldname, table=tblname)

    def trigger_onDeleted(self, record):
        self.trace('onDeleted', record)
        if record['name'] == 'FAIL_DELETE':
            raise ValueError('post-delete hook failure')

    def trigger_releaseCounters(self, record):
        self.trace('releaseCounters', record)
