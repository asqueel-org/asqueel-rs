//! Per-connection commit queues (application.py: _defer and _drain_deferred).
use crate::{hooks::Record, policies::truthy, Kwargs, SessionError, SqliteSession};
use genro_bag::genro_tytx::Value as TytxValue;
use genro_bag::{Bag, Value as BagValue};

/// The callback id stored in the deferred queue.
fn stored_id(id: &TytxValue) -> Option<u64> {
    match id {
        TytxValue::Int(i) => u64::try_from(*i).ok(),
        _ => None,
    }
}
use serde_json::Value;
use std::collections::HashMap;
use std::{
    error::Error,
    sync::{Arc, Mutex},
};

pub type CallbackError = Box<dyn Error + Send + Sync>;
pub type CallbackResult = Result<(), CallbackError>;
/// Repeated registration with the same key returns the original arguments.
pub type DeferredArgs = Arc<Mutex<Record>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CommitStage {
    Before,
    After,
}

type Callback<S> = dyn Fn(&mut S, &DeferredCallback<S>, Record) -> CallbackResult + Send + Sync;

/// Cloning the handle preserves callback identity, including during re-registration.
pub struct DeferredCallback<S = SqliteSession> {
    run: Arc<Callback<S>>,
    recursive: bool,
}

impl<S> Clone for DeferredCallback<S> {
    fn clone(&self) -> Self {
        Self {
            run: self.run.clone(),
            recursive: self.recursive,
        }
    }
}
impl DeferredCallback<SqliteSession> {
    pub fn new(
        f: impl Fn(&mut SqliteSession, &Self, Record) -> CallbackResult + Send + Sync + 'static,
    ) -> Self {
        Self::for_session(f)
    }
}
impl<S> DeferredCallback<S> {
    /// Construct a callback for a concrete session type such as PostgresSession.
    pub fn for_session(
        f: impl Fn(&mut S, &DeferredCallback<S>, Record) -> CallbackResult + Send + Sync + 'static,
    ) -> Self {
        Self {
            run: Arc::new(f),
            recursive: false,
        }
    }
    pub fn allow_recursion(mut self) -> Self {
        self.recursive = true;
        self
    }
}

struct Call<S> {
    callback: DeferredCallback<S>,
    args: DeferredArgs,
}
// A Bag determines path lookup and iteration, just as in Python. A leaf
// holds an index into the Rust calls because native closures are not Bag values.
struct Blocks<S> {
    tree: Bag,
    calls: HashMap<u64, Call<S>>,
    next: u64,
}

impl<S> Default for Blocks<S> {
    fn default() -> Self {
        Self {
            tree: Bag::new(),
            calls: HashMap::new(),
            next: 0,
        }
    }
}
impl<S> Blocks<S> {
    fn entries(&mut self, block: &str) -> Result<&mut Bag, SessionError> {
        self.tree
            .get_node_mut(block)
            .and_then(|node| node.value.as_bag_mut())
            .ok_or_else(|| SessionError::DeferredQueue(format!("invalid callback block {block:?}")))
    }

    fn register(
        &mut self,
        block: &str,
        key: &str,
        callback: &DeferredCallback<S>,
        args: Record,
    ) -> Result<DeferredArgs, SessionError> {
        if !self.tree.contains(block) {
            self.tree.set_item(block, Bag::new())?;
        }
        let entries = self.entries(block)?;
        if entries.contains(key) {
            if let Some(BagValue::Scalar(id)) = entries.get_item_static(key) {
                if let Some(call) = stored_id(&id).and_then(|id| self.calls.get(&id)) {
                    return Ok(Arc::clone(&call.args));
                }
            }
            return Err(SessionError::DeferredQueue(
                "invalid stored callback arguments".into(),
            ));
        }
        self.next += 1;
        let id = self.next;
        self.entries(block)?.set_item(key, id)?;
        let args = Arc::new(Mutex::new(args));
        self.calls.insert(
            id,
            Call {
                callback: callback.clone(),
                args: Arc::clone(&args),
            },
        );
        Ok(args)
    }

    fn remove(&mut self, block: &str, key: &str) -> Result<Option<Call<S>>, SessionError> {
        let entry = self.entries(block)?.pop(key);
        match entry {
            None => Ok(None),
            Some(BagValue::Scalar(id)) => Ok(stored_id(&id).and_then(|id| self.calls.remove(&id))),
            // A dotted Bag path yielded a subtree instead of Python's (callback,args,kwargs).
            Some(BagValue::Bag(nested)) => {
                for (_, leaf) in nested.get_leaves_static() {
                    if let BagValue::Scalar(id) = leaf {
                        if let Some(id) = stored_id(id) {
                            self.calls.remove(&id);
                        }
                    }
                }
                let count = nested.len();
                let message = match count {
                    0..=2 => format!("not enough values to unpack (expected 3, got {count})"),
                    3 => "'BagNode' object is not callable".into(),
                    _ => "too many values to unpack (expected 3)".into(),
                };
                Err(SessionError::DeferredQueue(message))
            }
            _ => Err(SessionError::DeferredQueue("invalid callback entry".into())),
        }
    }

    fn pop_first(&mut self, block: &str) -> Result<Option<(String, Call<S>)>, SessionError> {
        let key = self.entries(block)?.keys().next().map(str::to_owned);
        match key {
            Some(key) => Ok(self.remove(block, &key)?.map(|call| (key, call))),
            None => Ok(None),
        }
    }
}

type Queue<S> = Option<Arc<Mutex<Blocks<S>>>>;

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|error| error.into_inner())
}

pub struct DeferredCalls<S = SqliteSession> {
    before: Queue<S>,
    after: Queue<S>,
    pub(crate) exceptions: Vec<CallbackError>,
}

impl<S> Default for DeferredCalls<S> {
    fn default() -> Self {
        Self {
            before: None,
            after: None,
            exceptions: Vec::new(),
        }
    }
}
impl<S> DeferredCalls<S> {
    pub(crate) fn has_pending_work(&self) -> bool {
        !self.exceptions.is_empty()
            || [&self.before, &self.after]
                .into_iter()
                .flatten()
                .any(|q| !lock(q).calls.is_empty())
    }

    fn queue(&mut self, stage: CommitStage) -> &mut Queue<S> {
        match stage {
            CommitStage::Before => &mut self.before,
            CommitStage::After => &mut self.after,
        }
    }

    /// Register a reusable callable with Python's _deferredBlock and _deferredId keywords.
    pub fn defer(
        &mut self,
        stage: CommitStage,
        callback: &DeferredCallback<S>,
        kwargs: Kwargs<Value>,
    ) -> Result<DeferredArgs, SessionError> {
        let mut args: Record = kwargs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        let block = match args.shift_remove("_deferredBlock").filter(truthy) {
            None => "_base_".into(),
            Some(Value::String(label)) => label,
            Some(Value::Object(path)) => path.keys().cloned().collect::<Vec<_>>().join("."),
            Some(Value::Array(path)) => path
                .iter()
                .map(|v| {
                    v.as_str().ok_or_else(|| {
                        SessionError::DeferredQueue("expected a string in the block path".into())
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("."),
            Some(value) => {
                let kind = match value {
                    Value::Bool(_) => "bool",
                    Value::Number(ref n) if n.is_f64() => "float",
                    Value::Number(_) => "int",
                    _ => "dict",
                };
                return Err(SessionError::DeferredQueue(format!(
                    "'{kind}' object is not iterable"
                )));
            }
        };
        let id = args
            .shift_remove("_deferredId")
            .filter(truthy)
            .map(python_label)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        let identity = Arc::as_ptr(&callback.run) as *const () as usize;
        lock(self.queue(stage).get_or_insert_with(Default::default)).register(
            &block,
            &format!("{identity}/{id}"),
            callback,
            args,
        )
    }

    pub fn defer_to_commit(
        &mut self,
        f: impl Fn(&mut S) -> CallbackResult + Send + Sync + 'static,
    ) -> Result<(), SessionError> {
        self.defer(
            CommitStage::Before,
            &DeferredCallback::for_session(move |db, _, _| f(db)),
            Vec::new(),
        )
        .map(drop)
    }
    pub fn defer_after_commit(
        &mut self,
        f: impl Fn(&mut S) -> CallbackResult + Send + Sync + 'static,
    ) -> Result<(), SessionError> {
        self.defer(
            CommitStage::After,
            &DeferredCallback::for_session(move |db, _, _| f(db)),
            Vec::new(),
        )
        .map(drop)
    }
    pub fn deferred_raise(&mut self, error: impl Into<CallbackError>) {
        self.exceptions.push(error.into());
    }
}

// _deferredId is interpolated into a Python string. For containers Python
// uses repr for each element, so JSON serialization would give a different key.
pub(crate) fn python_label(value: Value) -> String {
    if let Value::String(s) = value {
        return s;
    }
    python_repr(&value)
}

pub(crate) fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::String(s) => {
            let quote = if s.contains('\'') && !s.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut text = String::from(quote);
            for c in s.chars() {
                match c {
                    '\n' => text.push_str("\\n"),
                    '\r' => text.push_str("\\r"),
                    '\t' => text.push_str("\\t"),
                    c if c == quote || c == '\\' => {
                        text.push('\\');
                        text.push(c);
                    }
                    c if c.is_control() && (c as u32) < 256 => {
                        text.push_str(&format!("\\x{:02x}", c as u32))
                    }
                    c => text.push(c),
                }
            }
            text.push(quote);
            text
        }
        Value::Array(array) => format!(
            "[{}]",
            array.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!(
                    "{}: {}",
                    python_repr(&Value::String(k.clone())),
                    python_repr(v)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(n) if n.is_f64() => {
            let text = format!("{:?}", n.as_f64().unwrap());
            if let Some((mantissa, exponent)) = text.split_once('e') {
                let exponent: i32 = exponent.parse().expect("formatted float exponent");
                format!("{mantissa}e{exponent:+03}")
            } else {
                text
            }
        }
        Value::Number(n) => n.to_string(),
    }
}

impl<D: crate::session::SessionDriver> crate::Session<D> {
    pub fn deferred_calls(&mut self) -> Result<&mut DeferredCalls<Self>, SessionError> {
        self.check_usable()?;
        Ok(&mut self.deferred)
    }
    pub fn defer_to_commit(
        &mut self,
        f: impl Fn(&mut Self) -> CallbackResult + Send + Sync + 'static,
    ) -> Result<(), SessionError> {
        self.deferred_calls()?.defer_to_commit(f)
    }
    pub fn defer_after_commit(
        &mut self,
        f: impl Fn(&mut Self) -> CallbackResult + Send + Sync + 'static,
    ) -> Result<(), SessionError> {
        self.deferred_calls()?.defer_after_commit(f)
    }
    pub fn deferred_raise(&mut self, error: impl Into<CallbackError>) -> Result<(), SessionError> {
        self.deferred_calls()?.deferred_raise(error);
        Ok(())
    }

    pub(crate) fn drain(&mut self, stage: CommitStage) -> Result<(), SessionError> {
        // Python holds the Bag it started draining. Clearing currentEnv from a
        // callback detaches that Bag; registrations then target a fresh queue.
        let Some(blocks) = self.deferred.queue(stage).clone() else {
            return Ok(());
        };
        loop {
            let next = lock(&blocks)
                .tree
                .keys()
                .min_by_key(|name| name.to_lowercase())
                .map(str::to_owned);
            let Some(block) = next else {
                break;
            };
            loop {
                let next = lock(&blocks).pop_first(&block)?;
                let Some((key, call)) = next else {
                    break;
                };
                let args = lock(&call.args).clone();
                (call.callback.run)(self, &call.callback, args).map_err(|e| match e
                    .downcast::<SessionError>()
                {
                    Ok(e) => *e,
                    Err(e) => SessionError::Callback(e),
                })?;
                self.check_usable()?;
                if !call.callback.recursive {
                    lock(&blocks).remove(&block, &key)?;
                }
            }
            lock(&blocks).tree.pop(&block);
        }
        Ok(())
    }
}
