// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Compiled patterns, cached by their source text: a pattern evaluated in a
//! loop or a `filter` stage is compiled once, not on every evaluation.

use fshell_core::RwLock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

/// Distinct patterns kept per kind before a cache starts over, so patterns
/// built from data cannot grow it without bound.
const CAPACITY: usize = 256;

type Cache<T> = LazyLock<RwLock<HashMap<String, T>>>;

static REGEXES: Cache<regex::Regex> = LazyLock::new(Default::default);
static GLOBS: Cache<Arc<globset::GlobMatcher>> = LazyLock::new(Default::default);

fn cached<T: Clone, E>(
    cache: &Cache<T>,
    source: &str,
    compile: impl FnOnce(&str) -> Result<T, E>,
) -> Result<T, E> {
    if let Some(compiled) = cache.read().get(source) {
        return Ok(compiled.clone());
    }
    let compiled = compile(source)?;
    let mut cache = cache.write();
    if cache.len() >= CAPACITY {
        cache.clear();
    }
    cache.insert(source.to_string(), compiled.clone());
    Ok(compiled)
}

pub(crate) fn regex(pattern: &str) -> Result<regex::Regex, regex::Error> {
    cached(&REGEXES, pattern, regex::Regex::new)
}

pub(crate) fn glob(pattern: &str) -> Result<Arc<globset::GlobMatcher>, globset::Error> {
    cached(&GLOBS, pattern, |pattern| {
        globset::Glob::new(pattern).map(|glob| Arc::new(glob.compile_matcher()))
    })
}
