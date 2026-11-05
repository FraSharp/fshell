// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Compiled patterns, cached by their source text: a pattern evaluated in a
//! loop or a `filter` stage is compiled once, not on every evaluation.

use fshell_core::RwLock;
use fshell_hash::FxHashMap;
use std::sync::{Arc, LazyLock};

/// Distinct patterns kept per kind before a cache starts over, so patterns
/// built from data cannot grow it without bound.
const CAPACITY: usize = 256;

/// Compiled patterns are shared, not copied: a copied `Regex` starts with an
/// empty pool of match scratch space instead of the warm one.
type Cache<T> = LazyLock<RwLock<FxHashMap<Box<str>, Arc<T>>>>;

static REGEXES: Cache<regex::Regex> = LazyLock::new(Default::default);

fn cached<T, E>(
    cache: &Cache<T>,
    source: &str,
    compile: impl FnOnce(&str) -> Result<T, E>,
) -> Result<Arc<T>, E> {
    if let Some(compiled) = cache.read().get(source) {
        return Ok(Arc::clone(compiled));
    }
    let compiled = Arc::new(compile(source)?);
    let mut cache = cache.write();
    if cache.len() >= CAPACITY {
        cache.clear();
    }
    cache.insert(source.into(), Arc::clone(&compiled));
    Ok(compiled)
}

pub(crate) fn regex(pattern: &str) -> Result<Arc<regex::Regex>, regex::Error> {
    cached(&REGEXES, pattern, regex::Regex::new)
}
