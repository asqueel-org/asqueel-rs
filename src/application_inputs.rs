//! Optional, trusted model declarations supplied by the application for one
//! environment snapshot. Neither callback execution nor a SQL compiler is
//! required from the application at query execution time.
use super::{symbol, Error, Formula, Table, TableModel};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Results of application table methods, indexed by fully qualified table
/// and method. Treat these declarations as trusted model code, never as
/// request parameters. Rebuild the table for a different snapshot.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApplicationInputs {
    /// Each dynamic column has the attributes of a formulaColumn, including name.
    pub columns: BTreeMap<String, Vec<Map<String, Value>>>,
    /// sql_formula_* returns the updated attributes including sql_formula,
    /// subquery_* returns a query mapping and env_* a model expression.
    pub methods: BTreeMap<String, BTreeMap<String, Value>>,
}

fn formula(mut attrs: Map<String, Value>, label: &str) -> Result<Formula, Error> {
    let sql = attrs.remove("sql_formula");
    let direct = ["select", "exists"]
        .iter()
        .filter(|k| attrs.get(**k).is_some_and(|v| !v.is_null()))
        .count();
    let text = match sql {
        Some(Value::Bool(true)) if direct == 0 => return Ok(Formula::Method),
        Some(Value::String(s)) if !s.trim().is_empty() && direct == 0 => s,
        None | Some(Value::Null) if direct == 1 => "#default".to_owned(),
        _ => {
            return Err(Error::InvalidModel(format!(
                "{label}: specify exactly one of sql_formula, select, exists"
            )))
        }
    };
    attrs.retain(|k, v| {
        (matches!(k.as_str(), "select" | "exists") && !v.is_null())
            || k.starts_with("select_")
            || k.starts_with("exists_")
            || k.starts_with("var_")
    });
    Ok(Formula::Sql(Some(text), attrs))
}

impl TableModel {
    fn add_dynamic(&mut self, attrs: Map<String, Value>) -> Result<(), Error> {
        let mut attrs =
            crate::declaration::dynamic_attributes(attrs).map_err(Error::InvalidModel)?;
        let name = attrs
            .remove("name")
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| symbol(s))
            .ok_or_else(|| Error::InvalidModel("Dynamic formula requires a valid name".into()))?;
        let label = format!("{}.{name}", self.fullname);
        if self.columns.contains_key(&name) || self.formulas.contains_key(&name) {
            return Err(Error::InvalidModel(format!(
                "{label}: dynamic formula redefines a declared column"
            )));
        }
        let dtype = attrs.get("dtype").and_then(Value::as_str);
        if dtype.is_none() {
            self.undeclared.insert(name.clone());
        }
        self.virtual_dtypes
            .insert(name.clone(), dtype.unwrap_or("A").into());
        for key in ["name_long", "name_short"] {
            if let Some(s) = attrs.get(key).and_then(Value::as_str) {
                self.labels
                    .entry(name.clone())
                    .or_default()
                    .insert(key.into(), s.into());
            }
        }
        if attrs.get("static") == Some(&Value::Bool(true)) {
            self.star_columns.push(name.clone());
            self.all_columns.push(name.clone());
        }
        self.formulas.insert(name, formula(attrs, &label)?);
        Ok(())
    }
}

impl Table {
    // A host may defer dynamic definitions until Rust actually resolves the
    // target. No SQL or relation syntax needs to be interpreted in the host.
    pub(crate) fn require_columns(&self, table: &str) -> Result<(), Error> {
        if self
            .methods
            .as_ref()
            .and_then(|all| all.get(table))
            .is_some_and(|m| m.contains_key("@pending_columns"))
        {
            return Err(Error::MissingModelInput {
                table: table.into(),
                method: "@columns".into(),
                reason: Box::new(Error::Query("Dynamic columns are pending".into())),
            });
        }
        Ok(())
    }

    /// Attach explicit model inputs. Missing method values are reported with
    /// their exact scope, so a host can supply only the declarations in use.
    pub fn with_application_inputs(mut self, inputs: ApplicationInputs) -> Result<Self, Error> {
        for (table, columns) in inputs.columns {
            let model = if table == self.model.fullname {
                &mut self.model
            } else {
                self.related
                    .get_mut(&table)
                    .ok_or_else(|| Error::UnknownTable(table.clone()))?
                    .as_mut()
                    .map_err(|why| Error::Relation(why.clone()))?
            };
            for attrs in columns {
                model.add_dynamic(attrs)?;
            }
        }
        self.methods = Some(inputs.methods);
        Ok(self)
    }
    pub(crate) fn application_value(
        &self,
        table: &str,
        method: &str,
        missing: Error,
    ) -> Result<&Value, Error> {
        let Some(methods) = &self.methods else {
            return Err(missing);
        };
        methods
            .get(table)
            .and_then(|values| values.get(method))
            .ok_or_else(|| Error::MissingModelInput {
                table: table.into(),
                method: method.into(),
                reason: Box::new(missing),
            })
    }
    pub(crate) fn application_formula(
        &self,
        table: &str,
        name: &str,
    ) -> Result<(String, Map<String, Value>), Error> {
        let method = format!("sql_formula_{name}");
        let label = format!("{table}.{name}");
        let value = self.application_value(
            table,
            &method,
            Error::UnsupportedFeature(format!("{label}: missing table method {method}(attr)")),
        )?;
        let invalid = || Error::Query(format!("{label}: {method}(attr) must return nonempty SQL"));
        let attrs = value.as_object().ok_or_else(invalid)?;
        if attrs
            .get("sql_formula")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        {
            return Err(invalid());
        }
        match formula(attrs.clone(), &label)? {
            Formula::Sql(Some(text), attrs) => Ok((text, attrs)),
            _ => Err(invalid()),
        }
    }
}
