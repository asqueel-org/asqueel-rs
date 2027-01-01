//! A deferred single record and its transaction-bound relation readers.
use crate::{
    hooks::{Record, SelectionDriver, WriteError},
    kw, Session, Table,
};
use genro_bag::{Bag, BagNode};
use serde_json::Value;

type Authorize<'a> = &'a dyn Fn(&str, Option<&str>) -> bool;

pub struct DeferredRecord<'a> {
    table: &'a Table,
    key: Value,
    ignore_missing: bool,
    authorize: Option<Authorize<'a>>,
    conditions: std::collections::BTreeMap<String, (String, Record)>,
}

/// The session borrow prevents a resolver being routed to a different connection.
pub struct RecordBag<'a, D: SelectionDriver> {
    pub bag: Bag,
    table: Table,
    session: &'a mut Session<D>,
    authorize: Option<Authorize<'a>>,
    conditions: std::collections::BTreeMap<String, (String, Record)>,
}
impl Table {
    pub fn record(&self, key: impl Into<Value>) -> DeferredRecord<'_> {
        DeferredRecord {
            table: self,
            key: key.into(),
            ignore_missing: false,
            authorize: None,
            conditions: Default::default(),
        }
    }
}
impl<'a> DeferredRecord<'a> {
    /// Attach an application filter to a resolver without modifying the model.
    pub fn join_condition(
        mut self,
        relation: &str,
        expression: &str,
        params: Record,
    ) -> Result<Self, WriteError> {
        let name = relation.trim_start_matches('@');
        self.table
            .relations
            .lookup(&self.table.model.fullname, name)?;
        if expression.trim().is_empty()
            || params
                .keys()
                .any(|k| k.starts_with("record_key_") || k.starts_with("env_"))
        {
            return Err(WriteError::Model(
                "Invalid join condition or reserved parameter".into(),
            ));
        }
        self.conditions
            .insert(name.to_owned(), (expression.to_owned(), params));
        Ok(self)
    }
    pub fn ignore_missing(mut self, ignore: bool) -> Self {
        self.ignore_missing = ignore;
        self
    }
    pub fn authorize(mut self, check: Authorize<'a>) -> Self {
        self.authorize = Some(check);
        self
    }
    pub fn output<D: SelectionDriver>(
        self,
        session: &'a mut Session<D>,
        mode: &str,
    ) -> Result<RecordBag<'a, D>, WriteError> {
        if mode != "bag" {
            return Err(WriteError::Model(
                "record supports output('bag') only".into(),
            ));
        }
        let keys = &self.table.model.physical_keys;
        let values = if keys.len() == 1 {
            vec![self.key]
        } else {
            serde_json::from_str::<Vec<Value>>(self.key.as_str().unwrap_or_default())
                .map_err(|_| WriteError::Model("Expected serialized composite key".into()))?
        };
        let mut result = RecordBag {
            bag: Bag::new(),
            table: self.table.clone(),
            session,
            authorize: self.authorize,
            conditions: self.conditions,
        };
        result.read(keys, values, None, false, self.ignore_missing)?;
        Ok(result)
    }
}
impl<D: SelectionDriver> RecordBag<'_, D> {
    fn read(
        &mut self,
        keys: &[String],
        values: Vec<Value>,
        via: Option<&str>,
        many: bool,
        ignore: bool,
    ) -> Result<(), WriteError> {
        let table = &self.table;
        let name = &table.model.fullname;
        if keys.is_empty() || keys.len() != values.len() {
            return Err(WriteError::Model("Invalid record key".into()));
        }
        if table.model.remote_store
            || [
                table.environment.snapshot().get("storename"),
                self.session.current_env().get("storename"),
            ]
            .into_iter()
            .flatten()
            .any(|v| !v.is_null() && v != false && v != "_main_db")
        {
            return Err(WriteError::Model(
                "Named database stores are not available".into(),
            ));
        }
        if self.authorize.is_some_and(|check| !check(name, via)) {
            return Err(WriteError::Model(format!("Read denied for {name}")));
        }
        if via.is_some() && values.iter().any(Value::is_null) {
            return Ok(());
        }
        let mut params = Record::new();
        let predicate = keys
            .iter()
            .zip(values)
            .enumerate()
            .map(|(i, (key, value))| {
                params.insert(format!("record_key_{i}"), value);
                format!("${key}=:record_key_{i}")
            })
            .collect::<Vec<_>>()
            .join(" AND ");
        let predicate = if let Some((condition, bindings)) =
            via.and_then(|label| self.conditions.remove(label.trim_start_matches('@')))
        {
            params.extend(bindings);
            format!("({predicate}) AND ({condition})")
        } else {
            predicate
        };
        if many {
            let order = table
                .model
                .physical_keys
                .iter()
                .map(|k| format!("${k}"))
                .collect::<Vec<_>>()
                .join(",");
            if order.is_empty() {
                return Err(WriteError::Model("Selection requires a primary key".into()));
            }
            let q = table.sql_query(
                kw! {columns:"*",where:predicate,sqlparams:Value::Object(params),order_by:order},
            );
            self.bag = q.fetch_as_bag(self.session, None)?;
            return Ok(());
        }
        let query=table.sql_query(kw!{columns:"*",where:predicate,sqlparams:Value::Object(params),ignore_partition:true,exclude_draft:false,exclude_logical_deleted:false});
        let Some(row) = query.fetch_record(self.session, ignore)? else {
            return Ok(());
        };
        for (k, v) in row {
            self.bag.append_node(BagNode::new(k, v));
        }
        for label in table.relations.names(name) {
            let edge = table.relations.lookup(name, label)?;
            let mut node = BagNode::new(format!("@{label}"), genro_bag::Value::default());
            for (key, value) in [
                ("mode", if edge.forward { "O" } else { "M" }.to_owned()),
                (
                    "_from_fld",
                    format!("{}.{}", edge.origin.table, edge.origin.column),
                ),
                (
                    "_target_fld",
                    format!("{}.{}", edge.target.table, edge.target.column),
                ),
            ] {
                node.attrs.insert(key.into(), value.into());
            }
            self.bag.append_node(node);
        }
        Ok(())
    }

    pub fn resolve(&mut self, label: &str) -> Result<RecordBag<'_, D>, WriteError> {
        let table = &self.table;
        let edge = table
            .relations
            .lookup(&table.model.fullname, label.trim_start_matches('@'))?;
        if edge.switches_store
            || edge.custom_condition.is_some()
            || edge.condition.is_some()
            || edge.insensitive
        {
            return Err(WriteError::Model(format!(
                "Unsupported record relation {label}"
            )));
        }
        let values = edge
            .origin
            .keys()
            .iter()
            .map(|key| {
                self.bag
                    .get_node_segments(&[key])
                    .and_then(|n| crate::declaration::json_data(&n.value))
                    .ok_or_else(|| WriteError::Model(format!("Missing key {key}")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut target = table.clone();
        if edge.target.table != table.model.fullname {
            target.model = table.relation_target(&edge.target.table)?.clone();
            target.related.remove(&edge.target.table);
            target
                .related
                .insert(table.model.fullname.clone(), Ok(table.model.clone()));
        }
        let mut result = RecordBag {
            bag: Bag::new(),
            table: target,
            session: self.session,
            authorize: self.authorize,
            conditions: self
                .conditions
                .get(label.trim_start_matches('@'))
                .map(|v| (label.trim_start_matches('@').to_owned(), v.clone()))
                .into_iter()
                .collect(),
        };
        result.read(edge.target.keys(), values, Some(label), edge.many, true)?;
        Ok(result)
    }
}
