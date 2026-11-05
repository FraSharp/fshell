// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::lock::{Mutex, RwLock};
use fshell_hash::FxHashMap;
use std::sync::Arc;

use crate::{
    AsyncBuiltinHandler, AsyncFallbackHandler, BuiltinHandler, FallbackHandler, Stmt, Val,
};
use fshell_core::Param;
use ustr::Ustr;

/// A native function definition. Calls share it, so none copies the body.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FnDef {
    pub params: Vec<Param>,
    pub ret_type: Option<String>,
    pub body: Vec<Stmt>,
}

/// The native functions of a shell, by name.
pub type FnTable = FxHashMap<String, Arc<FnDef>>;

pub type ConfigTuiHandler = Arc<dyn Fn(&crate::Env) -> Result<(), String> + Send + Sync>;

/// The bindings of one lexical frame, in declaration order.
///
/// A frame holds a handful of names — a function's parameters, a loop
/// variable, a pattern's captures — so it is a flat list scanned in place:
/// building one is a single allocation and finding a name compares a few short
/// strings, where a hash table would allocate buckets and hash every lookup.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    bindings: Vec<(Ustr, Val)>,
}

impl Frame {
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty frame with room for `capacity` bindings.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            bindings: Vec::with_capacity(capacity),
        }
    }

    /// A frame holding exactly `name`.
    pub fn single(name: &str, val: Val) -> Self {
        Self {
            bindings: vec![(Ustr::from(name), val)],
        }
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.bindings
            .iter()
            .position(|(bound, _)| bound.as_str() == name)
    }

    pub fn get(&self, name: &str) -> Option<&Val> {
        self.position(name).map(|index| &self.bindings[index].1)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Val> {
        self.position(name).map(|index| &mut self.bindings[index].1)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.position(name).is_some()
    }

    /// Bind `name`, replacing an existing binding of the same name.
    pub fn bind(&mut self, name: &str, val: Val) {
        match self.get_mut(name) {
            Some(slot) => *slot = val,
            None => self.bindings.push((Ustr::from(name), val)),
        }
    }

    pub fn remove(&mut self, name: &str) -> Option<Val> {
        self.position(name)
            .map(|index| self.bindings.swap_remove(index).1)
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Val)> {
        self.bindings.iter().map(|(name, val)| (name.as_str(), val))
    }
}

impl<N: AsRef<str>> FromIterator<(N, Val)> for Frame {
    fn from_iter<I: IntoIterator<Item = (N, Val)>>(iter: I) -> Self {
        let mut frame = Frame::new();
        for (name, val) in iter {
            frame.bind(name.as_ref(), val);
        }
        frame
    }
}

/// A lexical frame of local variables, linked to its enclosing frame.
///
/// Lookups walk outward through the chain, so a loop body or a pipeline stage
/// still sees the function parameters of the scope it runs in. Writes update the
/// innermost frame that already holds the name, which keeps a parameter mutated
/// inside a block visible after the block.
#[derive(Debug)]
pub struct LocalScope {
    frame: RwLock<Frame>,
    parent: Option<Arc<LocalScope>>,
}

impl LocalScope {
    /// A root frame with no enclosing scope.
    pub fn new(frame: Frame) -> Self {
        Self {
            frame: RwLock::new(frame),
            parent: None,
        }
    }

    /// A frame nested inside `parent`.
    pub fn child(frame: Frame, parent: Arc<LocalScope>) -> Self {
        Self {
            frame: RwLock::new(frame),
            parent: Some(parent),
        }
    }

    /// The innermost frame, where declarations land.
    pub fn frame(&self) -> &RwLock<Frame> {
        &self.frame
    }

    /// Look up a binding, walking outward through enclosing frames.
    pub fn get(&self, name: &str) -> Option<Val> {
        if let Some(v) = self.frame.read().get(name) {
            return Some(v.clone());
        }
        self.parent.as_ref().and_then(|p| p.get(name))
    }

    /// Whether any frame holds `name`.
    pub fn contains(&self, name: &str) -> bool {
        let here = self.frame.read().contains(name);
        here || self.parent.as_ref().is_some_and(|p| p.contains(name))
    }

    /// Update the innermost frame that already holds `name`. Returns `false` if
    /// no frame holds it.
    pub fn update(&self, name: &str, val: Val) -> bool {
        let mut val = Some(val);
        self.with_binding_mut(name, |slot| {
            *slot = val.take().expect("the binding is replaced once");
        })
        .is_some()
    }

    /// Run `f` on the binding of `name` in the innermost frame that holds it,
    /// in place. `None` if no frame holds it.
    pub fn with_binding_mut<R>(&self, name: &str, f: impl FnOnce(&mut Val) -> R) -> Option<R> {
        if let Some(slot) = self.frame.write().get_mut(name) {
            return Some(f(slot));
        }
        self.parent.as_ref()?.with_binding_mut(name, f)
    }

    /// Flatten the whole chain outermost-first, so inner bindings win when
    /// inserted into a map.
    pub fn flatten(&self) -> Vec<(String, Val)> {
        let mut out = Vec::new();
        self.collect_into(&mut out);
        out
    }

    fn collect_into(&self, out: &mut Vec<(String, Val)>) {
        if let Some(p) = &self.parent {
            p.collect_into(out);
        }
        for (k, v) in self.frame.read().iter() {
            out.push((k.to_string(), v.clone()));
        }
    }

    /// Declare `name` in the innermost frame (shadows any outer binding).
    pub fn declare(&self, name: &str, val: Val) {
        self.frame.write().bind(name, val);
    }

    /// Remove `name` from the innermost frame that holds it.
    pub fn remove(&self, name: &str) -> bool {
        if self.frame.write().remove(name).is_some() {
            true
        } else if let Some(p) = &self.parent {
            p.remove(name)
        } else {
            false
        }
    }
}

/// Variables, functions, builtins, aliases, fallback handler, and interactive config TUI handler.
#[derive(Clone)]
pub struct Scope {
    pub vars: Arc<RwLock<FxHashMap<String, Val>>>,
    pub fns: Arc<RwLock<FnTable>>,
    pub builtins: Arc<RwLock<FxHashMap<String, BuiltinHandler>>>,
    pub command_contracts: Arc<RwLock<FxHashMap<String, crate::BuiltinContract>>>,
    pub async_builtins: Arc<RwLock<FxHashMap<String, AsyncBuiltinHandler>>>,
    pub aliases: Arc<RwLock<indexmap::IndexMap<String, String>>>,
    pub fallback: Arc<RwLock<Option<FallbackHandler>>>,
    pub async_fallback: Arc<RwLock<Option<AsyncFallbackHandler>>>,
    pub config_tui_handler: Arc<RwLock<Option<ConfigTuiHandler>>>,
    pub local_vars: Option<Arc<LocalScope>>,
    pub builtins_cache: Arc<Mutex<Option<Vec<String>>>>,
    pub cwd: Arc<RwLock<std::path::PathBuf>>,
}

impl Scope {
    pub(crate) fn new(cwd: std::path::PathBuf) -> Self {
        Self {
            vars: Arc::new(RwLock::new(FxHashMap::default())),
            fns: Arc::new(RwLock::new(FxHashMap::default())),
            builtins: Arc::new(RwLock::new(FxHashMap::default())),
            command_contracts: Arc::new(RwLock::new(FxHashMap::default())),
            async_builtins: Arc::new(RwLock::new(FxHashMap::default())),
            aliases: Arc::new(RwLock::new(indexmap::IndexMap::new())),
            fallback: Arc::new(RwLock::new(None)),
            async_fallback: Arc::new(RwLock::new(None)),
            config_tui_handler: Arc::new(RwLock::new(None)),
            builtins_cache: Arc::new(Mutex::new(None)),
            local_vars: None,
            cwd: Arc::new(RwLock::new(cwd)),
        }
    }
}

impl std::fmt::Debug for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scope")
            .field("vars", &self.vars)
            .field("fns", &self.fns)
            .field("builtins_cache", &self.builtins_cache)
            .field("local_vars", &self.local_vars)
            .field("cwd", &self.cwd)
            .finish()
    }
}
