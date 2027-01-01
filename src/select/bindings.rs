//! Python _sql_bindings: text bindings for the hierarchical compiler,
//! independent of SQL aliases.
//!
//! The allocator and scope inheritance retain the established binding rules;
//! substitution skips SQL literals, quoted identifiers and comments.
use crate::{
    sql_parameters::{parameter_matches, substitute_parameters},
    Dialect, Error,
};
use indexmap::IndexMap;
use serde_json::Value;
use std::{
    cell::{Ref, RefCell, RefMut},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

const INTERNAL: &str = "__asq_";

fn check_name(name: &str) -> Result<(), Error> {
    if name.starts_with(INTERNAL) {
        return Err(Error::Query(format!(
            "Parameter prefix '{INTERNAL}' is reserved for the compiler: {name}"
        )));
    }
    Ok(())
}

/// Python `state`: one allocator shared by every scope of a compilation.
#[derive(Default)]
pub(super) struct State {
    // Rendered in the owner scope, opaque until the child's binding pass.
    owner_expressions: BTreeMap<String, String>,
    pub counter: usize,
    host_calls: BTreeMap<(String, String), usize>,
    /// Recursive CTEs that the complete statement must declare, by quoted name.
    pub recursions: BTreeMap<String, String>,
    pub names: BTreeSet<String>,
    pub generated: BTreeSet<String>,
    pub calendar_dates: BTreeSet<String>,
    pub context_keys: BTreeSet<crate::environment::ContextKey>,
}

/// The attributes each Python SqlBindings object owns.
pub(super) struct Scope {
    pub available: IndexMap<String, Value>,
    pub inputs: BTreeSet<String>,
    pub names: BTreeMap<String, String>,
    pub embed_values: IndexMap<String, Value>,
    pub namespace: String,
}

/// Python SqlBindings.identity: a stable key for a bound placeholder.
#[allow(
    dead_code,
    reason = "used by the subquery registry and PostgreSQL correlations"
)]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Identity {
    // The JSON variant carries the Python type of the value.
    Constant(String),
    Parameter(String),
}

/// Python SqlBindings. A clone is the same Python object: the attributes
/// shared with the parent (params, state, consumed, constants) and the own
/// attributes (`Scope`) are reference counted.
#[derive(Clone)]
pub(super) struct SqlBindings {
    pub dialect: Dialect,
    pub params: Rc<RefCell<IndexMap<String, Value>>>,
    state: Rc<RefCell<State>>,
    pub consumed: Rc<RefCell<BTreeSet<String>>>,
    constants: Rc<RefCell<BTreeMap<String, Value>>>,
    scope: Rc<RefCell<Scope>>,
}

impl SqlBindings {
    pub fn new(
        values: &IndexMap<String, Value>,
        parent: Option<&SqlBindings>,
        prefix: &str,
        dialect: Dialect,
    ) -> Result<Self, Error> {
        let dialect = parent.map_or(dialect, |parent| parent.dialect);
        let mut available = parent.map_or_else(IndexMap::new, |p| p.scope().available.clone());
        available.extend(values.iter().map(|(k, v)| (k.clone(), v.clone())));
        let params = parent.map_or_else(
            || Rc::new(RefCell::new(values.clone())),
            |p| Rc::clone(&p.params),
        );
        let state = parent.map_or_else(Default::default, |p| Rc::clone(&p.state));
        for name in values.keys() {
            check_name(name)?;
        }
        state.borrow_mut().names.extend(values.keys().cloned());
        let consumed = parent.map_or_else(Default::default, |p| Rc::clone(&p.consumed));
        let inputs = match parent {
            Some(p) => p
                .scope()
                .inputs
                .iter()
                .filter(|name| !values.contains_key(*name))
                .cloned()
                .collect(),
            None => values.keys().cloned().collect(),
        };
        let constants = parent.map_or_else(Default::default, |p| Rc::clone(&p.constants));
        let mut names = parent.map_or_else(BTreeMap::new, |p| p.scope().names.clone());
        let mut embed_values =
            parent.map_or_else(IndexMap::new, |p| p.scope().embed_values.clone());
        for name in values.keys() {
            embed_values.shift_remove(name);
        }
        if prefix != "f" {
            embed_values.extend(values.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let mut namespace = format!("{INTERNAL}p0_");
        if parent.is_some() {
            let mut state = state.borrow_mut();
            state.counter += 1;
            namespace = format!("{INTERNAL}{prefix}{}_", state.counter);
            for (name, value) in values {
                let mut bound = format!("{namespace}{name}");
                while state.names.contains(&bound) {
                    bound.insert(0, '_');
                }
                state.names.insert(bound.clone());
                names.insert(name.clone(), bound.clone());
                if matches!(prefix, "s" | "f") {
                    constants.borrow_mut().insert(bound.clone(), value.clone());
                }
                state.generated.insert(bound);
            }
        } else {
            names.extend(values.keys().map(|name| (name.clone(), name.clone())));
        }
        Ok(Self {
            dialect,
            params,
            state,
            consumed,
            constants,
            scope: Rc::new(RefCell::new(Scope {
                available,
                inputs,
                names,
                embed_values,
                namespace,
            })),
        })
    }

    pub fn scope(&self) -> Ref<'_, Scope> {
        self.scope.borrow()
    }

    pub fn scope_mut(&self) -> RefMut<'_, Scope> {
        self.scope.borrow_mut()
    }

    pub fn track_context(&self, keys: impl IntoIterator<Item = String>) {
        self.state
            .borrow_mut()
            .context_keys
            .extend(keys.into_iter().map(crate::environment::ContextKey::Live));
    }
    pub fn track_literals(&self, keys: impl IntoIterator<Item = String>) {
        self.state.borrow_mut().context_keys.extend(
            keys.into_iter()
                .map(crate::environment::ContextKey::Literal),
        );
    }

    pub fn next_host_call(&self, table: &str, method: &str) -> usize {
        let mut state = self.state.borrow_mut();
        let n = state
            .host_calls
            .entry((table.into(), method.into()))
            .or_default();
        *n += 1;
        *n
    }

    pub fn state(&self) -> Ref<'_, State> {
        self.state.borrow()
    }

    /// Check authored placeholders before any internal names are inserted.
    pub fn check_sql(&self, clauses: &[Option<&str>]) -> Result<(), Error> {
        for clause in clauses.iter().flatten() {
            if clause.contains(INTERNAL) {
                for m in parameter_matches(clause, self.dialect, None) {
                    check_name(&clause[m.start + 1..m.end])?;
                }
            }
        }
        Ok(())
    }

    pub fn child(&self, values: &IndexMap<String, Value>, prefix: &str) -> Result<Self, Error> {
        Self::new(values, Some(self), prefix, self.dialect)
    }

    /// Only immutable model locals are eligible. Never infer identity from
    /// request values, which may change independently on the next fetch.
    pub fn constant_slots(&self) -> BTreeMap<String, String> {
        let mut first = BTreeMap::new();
        let mut slots = BTreeMap::new();
        for name in &self.state.borrow().generated {
            if let Identity::Constant(value) = self.identity(name) {
                let representative = first.entry(value).or_insert_with(|| name.clone());
                slots.insert(name.clone(), representative.clone());
            }
        }
        slots
    }

    /// Stable key for a bound placeholder. Caller inputs can change at fetch.
    #[allow(
        dead_code,
        reason = "used by the subquery registry and PostgreSQL correlations"
    )]
    pub fn identity(&self, bound: &str) -> Identity {
        if let Some(value) = self.constants.borrow().get(bound) {
            // Python accepts str, int, bool, date, bytes and None. A date
            // reaches Rust as a string; bytes and Decimal have no JSON form.
            let constant = match value {
                Value::String(_) | Value::Bool(_) | Value::Null => true,
                Value::Number(n) => n.is_i64() || n.is_u64(),
                _ => false,
            };
            if constant {
                return Identity::Constant(value.to_string());
            }
        }
        // Includes environment inputs and opaque locals (unique allocated name).
        Identity::Parameter(bound.to_owned())
    }

    /// Existing allocator for policy/period values, outside caller inputs.
    pub fn add_calendar_date(&self, name: &str, value: Value) -> String {
        let slot = self.add(name, value);
        self.state.borrow_mut().calendar_dates.insert(slot.clone());
        slot
    }

    pub fn add(&self, name: &str, value: Value) -> String {
        let mut scope = self.scope_mut();
        let mut name = format!("{}{name}", scope.namespace);
        let mut state = self.state.borrow_mut();
        while state.names.contains(&name) {
            name.insert(0, '_');
        }
        state.names.insert(name.clone());
        state.generated.insert(name.clone());
        scope.available.insert(name.clone(), value.clone());
        scope.names.insert(name.clone(), name.clone());
        self.params.borrow_mut().insert(name.clone(), value);
        name
    }

    pub fn bind_owner_expression(&self, name: String, expression: String) {
        self.params.borrow_mut().shift_remove(&name);
        self.state
            .borrow_mut()
            .owner_expressions
            .insert(name, expression);
    }

    /// Allocate a slot for SQL rendered in the scope of the owner.
    pub fn owner_slot(&self, name: &str, expression: String) -> Result<String, Error> {
        let values = IndexMap::from([(name.to_owned(), Value::Null)]);
        let bound = self.child(&values, "w")?.scope().names[name].clone();
        self.bind_owner_expression(bound.clone(), expression);
        Ok(bound)
    }

    pub fn declare_recursion(&self, name: String, definition: String) {
        self.state.borrow_mut().recursions.insert(name, definition);
    }

    pub fn check_derived_predicate(&self, sql: &str) -> Result<(), Error> {
        // A projected virtual relation combines its already checked declaration
        // with a caller predicate. Only allocated owner slots are internal.
        for region in parameter_matches(sql, self.dialect, None) {
            let name = &sql[region.start + 1..region.end];
            if !self.state().owner_expressions.contains_key(name) {
                check_name(name)?;
            }
        }
        Ok(())
    }

    pub fn substitute(&self, sql: &str) -> String {
        let scope = self.scope();
        let replace = |whole: &str| {
            let name = &whole[1..];
            let Some(bound) = scope.names.get(name) else {
                if name.starts_with(INTERNAL) {
                    if let Some(sql) = self.state().owner_expressions.get(name) {
                        return format!("({sql})");
                    }
                }
                return whole.to_owned();
            };
            if scope.inputs.contains(name) {
                self.consumed.borrow_mut().insert(name.to_owned());
            }
            self.params
                .borrow_mut()
                .insert(bound.clone(), scope.available[name].clone());
            format!(":{bound}")
        };
        substitute_parameters(sql, replace, self.dialect)
    }
}
