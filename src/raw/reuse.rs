//! Per immutable model. Match the request before parsing, admit a template
//! only after checking the resolved select tree and its binding contract.
use crate::{Kwargs, QueryArg, SelectPlan};
use serde_json::{Map, Value};
use std::collections::VecDeque;

const LIMIT: usize = 128;

#[derive(Default)]
pub(crate) struct Plans {
    entries: VecDeque<(Vec<u8>, Template)>,
    pub hits: u64,
}
#[derive(Clone)]
pub(crate) enum Template {
    Wire(Value),
    Native(Box<SelectPlan>),
}

pub(crate) struct Shape {
    key: Vec<u8>,
    values: Option<Map<String, Value>>,
}

impl Shape {
    pub fn new(req: &Value, native: bool) -> Option<Self> {
        let obj = req.as_object()?;
        if !matches!(
            req.get("operation").map(Value::as_str),
            None | Some(Some("select" | "count"))
        ) || obj.keys().any(|k| {
            !super::OPTIONS.contains(&k.as_str())
                && !matches!(
                    k.as_str(),
                    "operation"
                        | "dialect"
                        | "table"
                        | "environment"
                        | "application_inputs"
                        | "steps"
                )
        }) {
            return None;
        }
        // A mapping embeds filter values, unlike a predicate with named slots.
        if obj.get("where").is_some_and(Value::is_object) {
            return None;
        }
        if let Some(env) = obj.get("environment") {
            if env
                .as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "workdate" | "locale"))
            {
                return None;
            }
        }
        // Only host method discovery markers, never a resolved callback value.
        if let Some(inputs) = obj.get("application_inputs") {
            if native
                || inputs.as_object()?.len() != 2
                || !inputs.get("columns")?.as_object()?.is_empty()
                || !inputs.get("methods")?.as_object()?.values().all(|m| {
                    m.as_object().is_some_and(|o| {
                        o.len() == 1 && o.get("@per_call") == Some(&Value::Bool(true))
                    })
                })
            {
                return None;
            }
        }
        let mut key = vec![u8::from(native)];
        let values = if let Some(steps) = obj.get("steps") {
            // Nested scopes can remap names. Only parameter-free trees for now.
            for step in steps.as_array()? {
                if !matches!(
                    step.get("kind")?.as_str()?,
                    "table" | "derived" | "cte" | "set"
                ) {
                    return None;
                }
                if let Some(opts) = step.get("options") {
                    if opts.get("where").is_some_and(Value::is_object) {
                        return None;
                    }
                    if opts
                        .as_object()?
                        .keys()
                        .any(|k| !super::OPTIONS.contains(&k.as_str()))
                        || opts
                            .get("sqlparams")
                            .is_some_and(|p| !p.as_object().is_some_and(Map::is_empty))
                    {
                        return None;
                    }
                }
            }
            if obj.contains_key("sqlparams") {
                return None;
            }
            None
        } else {
            obj.get("sqlparams").and_then(Value::as_object)
        };
        for (k, v) in obj {
            serde_json::to_writer(&mut key, k).ok()?;
            if k == "sqlparams" {
                key.push(b'{');
                for (name, value) in v.as_object()? {
                    serde_json::to_writer(&mut key, name).ok()?;
                    key.push(match value {
                        Value::Bool(_) => b'B',
                        // Resolve possible field and relation references before they
                        // can hit a literal plan. An unknown name may still bind as text.
                        Value::String(s) if s.starts_with(['$', '@']) => return None,
                        Value::String(_) => b'T',
                        Value::Number(n) if n.is_f64() => b'F',
                        Value::Number(n) if i32::try_from(n.as_i64()?).is_ok() => b'I',
                        Value::Number(_) => b'L',
                        _ => return None,
                    });
                }
                key.push(b'}');
            } else {
                serde_json::to_writer(&mut key, v).ok()?
            }
            key.push(0);
            if key.len() > 16384 {
                return None;
            }
        }
        Some(Self {
            key,
            values: values.cloned(),
        })
    }

    pub fn admits(&self, p: &SelectPlan) -> bool {
        let d = &p.dependencies;
        !d.locked
            && p.for_update.is_none()
            && p.context.is_empty()
            && p.environment_keys.is_empty()
            && p.local_parameters.is_empty()
            && p.scoped.is_none()
            && p.warnings.is_empty()
            && p.evaluate_bag_columns.is_empty()
            && p.columns.iter().all(|c| c.computed.is_none())
            && p.sql.len() < 65536
            && p.params.len() == self.values.as_ref().map_or(0, Map::len)
            && p.input_parameters.len() == p.params.len()
            && p.params.iter().all(|(k, v)| {
                self.values.as_ref().and_then(|m| m.get(k)) == Some(v)
                    && p.input_parameters.contains(k)
                    && d.clauses.iter().any(|c| c.parameters.contains(k))
            })
    }
}
impl Plans {
    pub fn get(&mut self, shape: &Shape) -> Option<Template> {
        let i = self.entries.iter().position(|(key, _)| key == &shape.key)?;
        let entry = self.entries.remove(i)?;
        let mut hit = entry.1.clone();
        self.entries.push_front(entry);
        self.hits += 1;
        if let Some(values) = &shape.values {
            for (name, value) in values {
                match &mut hit {
                    Template::Native(p) => p.params[name.as_str()] = value.clone(),
                    Template::Wire(out) => out["params"][name] = value.clone(),
                }
            }
        }
        Some(hit)
    }
    pub fn put(&mut self, shape: Shape, mut template: Template) {
        match &mut template {
            Template::Native(p) => p.params.values_mut().for_each(|v| *v = Value::Null),
            Template::Wire(out) => out["params"]
                .as_object_mut()
                .unwrap()
                .values_mut()
                .for_each(|v| *v = Value::Null),
        }
        // Two callers may finish the same cold compilation concurrently.
        if let Some(pos) = self.entries.iter().position(|(key, _)| key == &shape.key) {
            self.entries.remove(pos);
        }
        self.entries.push_front((shape.key, template));
        self.entries.truncate(LIMIT);
    }
}

// Clones may be repurposed for another table, environment or relation path.
#[derive(Default)]
pub(crate) struct TablePlans(std::sync::Mutex<Plans>);
impl Clone for TablePlans {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl TablePlans {
    fn lock(&self) -> std::sync::MutexGuard<'_, Plans> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn get(&self, key: &Shape) -> Option<SelectPlan> {
        match self.lock().get(key)? {
            Template::Native(plan) => Some(*plan),
            Template::Wire(_) => unreachable!(),
        }
    }
    pub(crate) fn put(&self, key: Shape, plan: SelectPlan) {
        self.lock().put(key, Template::Native(Box::new(plan)));
    }
}
impl crate::Table {
    /// Number of automatic plan reuses by direct queries on this table.
    pub fn plan_hits(&self) -> u64 {
        self.read_plans.lock().hits
    }
}

impl Shape {
    pub(crate) fn table(
        options: &Kwargs<QueryArg>,
        count: bool,
        env: &crate::QueryEnvironment,
    ) -> Option<Self> {
        let mut req = Map::new();
        let mut args = Map::new();
        let mut names = Vec::new();
        for &(name, ref value) in options {
            if req.contains_key(name) {
                return None;
            }
            match value {
                QueryArg::Json(v) if super::OPTIONS.contains(&name) => {
                    req.insert(name.to_owned(), v.clone());
                }
                QueryArg::Bindings(bindings) if name == "sqlparams" => {
                    let mut params = Map::new();
                    for &(n, ref v) in bindings {
                        if params.insert(n.to_string(), v.clone()).is_some() {
                            return None;
                        }
                    }
                    req.insert(name.to_owned(), Value::Object(params));
                }
                QueryArg::Json(v) => {
                    if args.insert(name.to_owned(), v.clone()).is_some() {
                        return None;
                    }
                    names.push(name);
                }
                _ => return None,
            }
        }
        if !args.is_empty() {
            if req.contains_key("sqlparams") {
                return None;
            }
            req.insert("sqlparams".into(), Value::Object(args));
        }
        req.insert(
            "operation".into(),
            Value::from(if count { "count" } else { "select" }),
        );
        req.insert(
            "environment".into(),
            serde_json::to_value(env.snapshot()).ok()?,
        );
        let mut shape = Self::new(&Value::Object(req), true)?;
        // A direct keyword also undergoes option validation. It cannot share
        // a key with a binding of the same name supplied via sqlparams.
        serde_json::to_writer(&mut shape.key, &names).ok()?;
        Some(shape)
    }
}
