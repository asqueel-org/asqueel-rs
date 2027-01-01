//! Selection terminals use the same SELECT options and physical record hooks.
use super::{Source, SqlQuery};
use crate::hooks::{Record, SelectionDriver, WriteError, WriteHooks};
use crate::{kw, Session};
use serde_json::Value;

impl SqlQuery<'_> {
    pub(super) fn selection_rows<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        lock: bool,
    ) -> Result<Vec<Record>, WriteError> {
        let (mut rows, plan) = session.write(|session| {
            if self.table.dialect != D::DIALECT {
                return Err(WriteError::Model(
                    "Query and session dialects differ".into(),
                ));
            }
            let mut query = self.clone();
            if lock {
                if !matches!(self.source, Source::Table)
                    || self.options.iter().any(|(k, _)| {
                        matches!(
                            *k,
                            "group_by" | "having" | "rollup" | "cube" | "grouping_sets"
                        )
                    })
                {
                    return Err(WriteError::Model(
                        "Composed or grouped queries are read-only".into(),
                    ));
                }
                query
                    .options
                    .retain(|(k, _)| !matches!(*k, "columns" | "for_update" | "bagFields"));
                let columns = self
                    .table
                    .model
                    .columns
                    .keys()
                    .map(|name| format!("${name}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let extra: crate::Kwargs<crate::query::QueryArg> =
                    kw! {columns:columns, for_update:true, bagFields:true};
                query.options.extend(extra);
            }
            let (compiled, plan) = query.compile_application(false)?;
            let rows = session
                .execution()?
                .selection_records(compiled.for_execution()?.as_ref())?;
            Ok((rows, plan))
        })?;
        if !lock {
            session.apply_columns(&self.table.model.fullname, plan.as_ref(), &mut rows)?;
        }
        Ok(rows)
    }

    pub fn fetch(
        &self,
        session: &mut Session<impl SelectionDriver>,
    ) -> Result<Vec<Record>, WriteError> {
        self.selection_rows(session, false)
    }

    /// Test whether the selected page contains at least one row.
    pub fn exists<D: SelectionDriver>(&self, session: &mut Session<D>) -> Result<bool, WriteError> {
        let mut q = self.clone();
        if matches!(q.source, Source::Table) && !q.options.iter().any(|(k, _)| *k == "limit") {
            q.options.push(("limit", 1.into()));
        }
        Ok(!q.selection_rows(session, false)?.is_empty())
    }

    /// Primary keys from this projection in query order.
    pub fn fetch_pkeys<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
    ) -> Result<Vec<Value>, WriteError> {
        let key = self.table.model.pkey.as_deref().unwrap_or("pkey");
        self.selection_rows(session, false)?
            .into_iter()
            .map(|row| {
                row.get("pkey")
                    .or_else(|| row.get(key))
                    .cloned()
                    .ok_or_else(|| {
                        WriteError::Model(format!(
                            "Select the primary key {key} or use addPkeyColumn"
                        ))
                    })
            })
            .collect()
    }

    /// Apply the same patch through the ordinary update hooks of every selected row.
    pub fn update_values<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        hooks: &mut WriteHooks<'_, Session<D>>,
        values: &Record,
    ) -> Result<Vec<Value>, WriteError> {
        self.update(session, hooks, |row| {
            row.extend(values.clone());
            Ok(())
        })
    }

    /// Apply a record transformation to every locked row and return its resulting key.
    pub fn update<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        hooks: &mut WriteHooks<'_, Session<D>>,
        mut change: impl FnMut(&mut Record) -> Result<(), WriteError>,
    ) -> Result<Vec<Value>, WriteError> {
        let name = &self.table.model.fullname;
        let key = self
            .table
            .model
            .pkey
            .as_deref()
            .ok_or_else(|| WriteError::Model(format!("{name}: missing primary key")))?;
        let mut keys = Vec::new();
        for mut old in self.selection_rows(session, true)? {
            let mut row = old.clone();
            session.write(|_| change(&mut row))?;
            let saved = hooks.update(session, name, row, Some(&mut old), None)?;
            keys.push(
                saved
                    .get(key)
                    .cloned()
                    .ok_or_else(|| WriteError::Model(format!("{name}: missing key {key}")))?,
            );
        }
        Ok(keys)
    }

    /// Delete locked physical rows through the application write cycle.
    pub fn delete<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        hooks: &mut WriteHooks<'_, Session<D>>,
    ) -> Result<Vec<Record>, WriteError> {
        let rows = self.selection_rows(session, true)?;
        for row in &rows {
            hooks.delete(session, &self.table.model.fullname, row.clone())?;
        }
        Ok(rows)
    }
}

impl SqlQuery<'_> {
    /// Return one row. Explicit ordering selects the first of several matches.
    pub fn fetch_record<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        ignore_missing: bool,
    ) -> Result<Option<Record>, WriteError> {
        let mut rows = self.selection_rows(session, false)?.into_iter();
        let first = rows.next();
        if first.is_none() && !ignore_missing {
            return Err(WriteError::Model("No matching record".into()));
        }
        if rows.next().is_some()
            && !self.options.iter().any(|(key, value)| {
                *key == "order_by"
                    && matches!(value, super::QueryArg::Json(v) if crate::policies::truthy(v))
            })
        {
            return Err(WriteError::Model("Multiple matching records".into()));
        }
        Ok(first)
    }

    pub fn fetch_as_json<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
    ) -> Result<String, WriteError> {
        serde_json::to_string(&self.selection_rows(session, false)?)
            .map_err(|e| WriteError::Model(e.to_string()))
    }

    fn result_key(&self, row: &Record, key: Option<&str>) -> Result<Value, WriteError> {
        let key = match key {
            Some(field) => field,
            None if row.contains_key("pkey") => "pkey",
            None => self.table.model.pkey.as_deref().unwrap_or("pkey"),
        };
        row.get(key)
            .cloned()
            .ok_or_else(|| WriteError::Model(format!("Missing result field {key}")))
    }

    pub fn fetch_as_dict<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        key: Option<&str>,
        pkey_only: bool,
    ) -> Result<indexmap::IndexMap<Value, Value>, WriteError> {
        let mut result = indexmap::IndexMap::new();
        for row in self.selection_rows(session, false)? {
            let k = self.result_key(&row, key)?;
            let v = if pkey_only {
                self.result_key(&row, None)?
            } else {
                Value::Object(row)
            };
            result.insert(k, v);
        }
        Ok(result)
    }

    pub fn fetch_grouped<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        key: Option<&str>,
    ) -> Result<indexmap::IndexMap<Value, Vec<Record>>, WriteError> {
        let mut result = indexmap::IndexMap::new();
        for row in self.selection_rows(session, false)? {
            result
                .entry(self.result_key(&row, key)?)
                .or_insert_with(Vec::new)
                .push(row);
        }
        Ok(result)
    }

    /// Keep all rows of a group together, in first occurrence order.
    pub fn fetch_grouped_bag<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        key: Option<&str>,
    ) -> Result<genro_bag::Bag, WriteError> {
        let mut bag = genro_bag::Bag::new();
        let mut labels = std::collections::HashSet::new();
        for (k, rows) in self.fetch_grouped(session, key)? {
            let label = match k {
                Value::String(s) => s,
                _ => k.to_string(),
            };
            if !labels.insert(label.clone()) {
                return Err(WriteError::Model("Ambiguous Bag group label".into()));
            }
            let values = rows.into_iter().map(Value::Object).collect();
            bag.append_node(genro_bag::BagNode::new(label, Value::Array(values)));
        }
        Ok(bag)
    }

    pub fn fetch_as_bag<D: SelectionDriver>(
        &self,
        session: &mut Session<D>,
        key: Option<&str>,
    ) -> Result<genro_bag::Bag, WriteError> {
        use genro_bag::{Bag, BagNode};
        let mut rows = self.fetch_as_dict(session, key, false)?;
        rows.sort_by(|a, _, b, _| match (a.as_i64(), b.as_i64()) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => a.to_string().cmp(&b.to_string()),
        });
        let mut result = Bag::new();
        for (k, v) in rows {
            let label = match k {
                Value::String(s) => s,
                _ => k.to_string(),
            };
            let mut node = BagNode::new(label, genro_bag::Value::default());
            if let Value::Object(attrs) = v {
                node.attrs = attrs.into_iter().map(|(k, v)| (k, v.into())).collect();
            }
            result.append_node(node);
        }
        Ok(result)
    }
}

impl SqlQuery<'_> {
    /// Update the selected keys with a single statement, without invoking record hooks.
    pub fn sql_update<D: crate::hooks::WriteDriver>(
        &self,
        session: &mut Session<D>,
        hooks: &mut WriteHooks<'_, Session<D>>,
        values: Record,
        options: crate::Kwargs<bool>,
    ) -> Result<u64, WriteError> {
        self.direct_write(session, hooks, Some(values), options)
    }
    /// Delete the selected keys with a single statement, without invoking record hooks.
    pub fn sql_delete<D: crate::hooks::WriteDriver>(
        &self,
        session: &mut Session<D>,
        hooks: &mut WriteHooks<'_, Session<D>>,
        options: crate::Kwargs<bool>,
    ) -> Result<u64, WriteError> {
        self.direct_write(session, hooks, None, options)
    }
    fn direct_write<D: crate::hooks::WriteDriver>(
        &self,
        session: &mut Session<D>,
        hooks: &mut WriteHooks<'_, Session<D>>,
        values: Option<Record>,
        options: crate::Kwargs<bool>,
    ) -> Result<u64, WriteError> {
        if self.table.dialect != D::DIALECT {
            return Err(WriteError::Model(
                "Query and session dialects differ".into(),
            ));
        }
        let (plan, predicate) = self.selection_keys()?;
        hooks.write_selection(
            session,
            &self.table.model.fullname,
            plan,
            predicate,
            values,
            options,
        )
    }
}
