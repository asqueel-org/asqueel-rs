//! WHERE #PERIOD expansion, before row policies and field discovery.
use super::SelectContext;
use crate::policies::{truthy, Env};
use crate::Error;
use genro_toolbox::dates::{parse_period, Date};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
fn decode(value: &Value, snapshot: &Env) -> Result<genro_toolbox::dates::DatePeriod, Error> {
    if !snapshot.contains_key("workdate") || !snapshot.contains_key("locale") {
        return Err(Error::Query(
            "#PERIOD requires workdate and locale in the compilation environment".into(),
        ));
    }
    let text = if truthy(value) {
        value
            .as_str()
            .ok_or_else(|| Error::Query("#PERIOD requires a string or an empty period".into()))?
    } else {
        ""
    };
    let workdate = snapshot["workdate"]
        .as_str()
        .and_then(|s| s.parse::<Date>().ok())
        .ok_or_else(|| Error::Query("#PERIOD requires an ISO workdate".into()))?;
    let locale = snapshot["locale"]
        .as_str()
        .ok_or_else(|| Error::Query("#PERIOD requires a locale".into()))?;
    parse_period(&text.replace(',', ";"), workdate, locale).map_err(|e| Error::Query(e.to_string()))
}

impl SelectContext<'_> {
    pub(super) fn period_sql(
        &self,
        field: &str,
        name: &str,
        keys: &mut BTreeSet<String>,
        periods: &mut BTreeMap<String, (Option<String>, Option<String>)>,
    ) -> Result<String, Error> {
        if !periods.contains_key(name) {
            // Python expand_period: caller inputs, then the env_ fallback.
            if self.bindings.scope().inputs.contains(name) {
                self.bindings.consumed.borrow_mut().insert(name.to_owned());
            }
            if !self.bindings.scope().available.contains_key(name) {
                if let Some(key) = name.strip_prefix("env_") {
                    keys.insert(key.to_owned());
                    if let Some(value) = self.snapshot.get(key) {
                        self.bindings
                            .scope_mut()
                            .available
                            .insert(name.to_owned(), value.clone());
                    }
                }
            }
            let value = self
                .bindings
                .scope()
                .available
                .get(name)
                .cloned()
                .ok_or_else(|| Error::Query(format!("Missing query parameter: {name}")))?;
            keys.extend(["workdate".into(), "locale".into()]);
            let period = decode(&value, self.snapshot)?;
            let bind = |suffix: &str, date: Date| {
                format!(
                    ":{}",
                    self.bindings
                        .add_calendar_date(&format!("{name}_{suffix}"), date.to_string().into())
                )
            };
            let lower = period.start.map(|d| bind("from", d));
            let upper = if period.start == period.end {
                lower.clone()
            } else {
                period.end.map(|d| bind("to", d))
            };
            periods.insert(name.to_owned(), (lower, upper));
        }
        Ok(match &periods[name] {
            (None, None) => " true ".into(),
            (Some(a), Some(b)) if a == b => format!(" {field} = {a} "),
            (Some(a), Some(b)) => format!(" ({field} BETWEEN {a} AND {b}) "),
            (Some(a), None) => format!(" {field} >= {a} "),
            (None, Some(b)) => format!(" {field} <= {b} "),
        })
    }
}
