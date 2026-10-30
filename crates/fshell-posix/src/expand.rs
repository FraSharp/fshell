// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use brush_parser::{
    ParserOptions,
    word::{self, Parameter, SpecialParameter, WordPiece},
};
use fshell_core::Val;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

/// A word's parsed pieces, shared by every expansion of that word.
type Pieces = Arc<[word::WordPieceWithSource]>;

/// Distinct words the parse cache holds before it starts over. A script's
/// words are few and repeat; generated ones (`eval` in a loop) must not grow
/// it without bound.
const WORD_CACHE_CAPACITY: usize = 4096;

static WORD_CACHE: LazyLock<fshell_core::RwLock<HashMap<String, Pieces>>> =
    LazyLock::new(Default::default);

/// Parse a word once: a loop body expands the same words on every iteration,
/// and each expansion reads the shared pieces instead of reparsing the text.
fn parse_word(word_str: &str) -> Option<Pieces> {
    if let Some(pieces) = WORD_CACHE.read().get(word_str) {
        return Some(Arc::clone(pieces));
    }
    let opts = ParserOptions {
        enable_extended_globbing: false,
        posix_mode: true,
        sh_mode: false,
        tilde_expansion_at_word_start: true,
        tilde_expansion_after_colon: true,
        ..Default::default()
    };
    let pieces: Pieces = word::parse(word_str, &opts).ok()?.into();
    let mut cache = WORD_CACHE.write();
    if cache.len() >= WORD_CACHE_CAPACITY {
        cache.clear();
    }
    cache.insert(word_str.to_string(), Arc::clone(&pieces));
    Some(pieces)
}

/// Configuration for word expansion.
#[derive(Debug, Clone)]
pub struct ExpansionConfig {
    /// IFS value — used for field splitting. `None` means default `" \t\n"`.
    pub ifs: Option<String>,
    /// Whether to perform pathname (glob) expansion.
    pub do_glob: bool,
}

impl Default for ExpansionConfig {
    fn default() -> Self {
        Self {
            ifs: None,
            do_glob: true,
        }
    }
}

/// The home directory of `user`, from the password database.
///
/// POSIX `~user` names *that* user's home directory; only an unqualified `~`
/// means the current shell's. A user with no entry leaves the caller to fall
/// back to `$HOME`.
fn user_home(user: &str) -> Option<String> {
    let name = std::ffi::CString::new(user).ok()?;
    // SAFETY: `getpwnam` returns a pointer into a static buffer that stays valid
    // until the next lookup, and the home directory is copied out immediately.
    unsafe {
        let pwd = libc::getpwnam(name.as_ptr());
        if pwd.is_null() {
            return None;
        }
        let dir = (*pwd).pw_dir;
        if dir.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr(dir).to_string_lossy().into_owned())
    }
}

fn effective_ifs(cfg: &ExpansionConfig, env: &fshell_engine::Env) -> String {
    if let Some(s) = &cfg.ifs {
        return s.clone();
    }
    // Check $IFS in env.vars
    if let Some(v) = env.vars.read().get("IFS") {
        return match v {
            Val::String(s) => s.clone(),
            other => other.to_text(),
        };
    }
    " \t\n".to_string()
}

/// Split a string according to POSIX $IFS rules.
///
/// IFS whitespace chars (space, tab, newline) and non-whitespace IFS chars
/// have distinct collapsing semantics.
pub fn split_ifs(s: &str, ifs: &str) -> Vec<String> {
    if ifs.is_empty() {
        return vec![s.to_string()];
    }
    let ifs_ws: Vec<char> = ifs
        .chars()
        .filter(|c| *c == ' ' || *c == '\t' || *c == '\n')
        .collect();
    let ifs_nws: Vec<char> = ifs
        .chars()
        .filter(|c| !(*c == ' ' || *c == '\t' || *c == '\n'))
        .collect();

    // Fast path: default IFS whitespace
    if ifs_nws.is_empty() {
        // Sequences of IFS whitespace collapse to one delimiter; leading/trailing trimmed.
        let parts: Vec<String> = s
            .split(|c| ifs_ws.contains(&c))
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        return parts;
    }

    // POSIX 2.6.5 Mixed IFS splitting:
    // IFS whitespace is ignored at the beginning and end of input.
    // Each non-whitespace IFS char, along with any adjacent IFS whitespace, delimits a field.
    let mut fields: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();

    // 1. Skip leading IFS whitespace
    while matches!(chars.peek(), Some(&c) if ifs_ws.contains(&c)) {
        chars.next();
    }

    while let Some(c) = chars.next() {
        if ifs_nws.contains(&c) {
            // Non-whitespace IFS delimiter: push current field
            fields.push(std::mem::take(&mut cur));
            // Skip any following IFS whitespace adjacent to this delimiter
            while matches!(chars.peek(), Some(&nc) if ifs_ws.contains(&nc)) {
                chars.next();
            }
        } else if ifs_ws.contains(&c) {
            // IFS whitespace: skip additional whitespace
            while matches!(chars.peek(), Some(&nc) if ifs_ws.contains(&nc)) {
                chars.next();
            }
            // If immediately followed by a non-whitespace IFS delimiter,
            // that delimiter will handle the split; otherwise this whitespace is a delimiter.
            if matches!(chars.peek(), Some(&nc) if ifs_nws.contains(&nc)) {
                // let next iteration handle the nws delimiter
            } else if chars.peek().is_some() {
                // Not trailing whitespace -> delimits field
                fields.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }

    // A delimiter terminates its preceding field, not an extra final field.
    if !cur.is_empty() {
        fields.push(cur);
    }

    fields
}

pub(crate) fn get_effective_positional(
    env: &fshell_engine::Env,
    fallback: &[String],
) -> Vec<String> {
    if let Some(Val::List(items)) = env.vars.read().get("@") {
        return items.iter().map(|v| v.to_text()).collect();
    }
    fallback.to_vec()
}

/// Look up a variable's value, consulting the inherited environment.
///
/// `env.vars` holds the shell's own variables, while the process environment is
/// imported into a nested map under the key `"env"` (`Env::ensure_env_populated`).
/// Expansion has to see both: an inherited variable that the shell has not
/// explicitly assigned is still readable. Without this, `FOO=abc fsh --posix -c
/// 'echo "$FOO"'` prints nothing even though child processes do receive `FOO`,
/// which is silently wrong for anything driven by the calling environment.
///
/// Precedence is the shell's own variables first, then the imported environment.
/// `Env::unset_var` removes from both stores, so an unset variable does not
/// resurface through this fallback.
pub(crate) fn lookup_var(env: &fshell_engine::Env, name: &str) -> Option<Val> {
    if let Some(locals) = &env.local_vars
        && let Some(value) = locals.get(name)
    {
        return Some(value);
    }
    let vars = env.vars.read();
    if let Some(val) = vars.get(name) {
        return Some(val.clone());
    }
    match vars.get("env") {
        Some(Val::Map(environment)) => environment.get(&ustr::ustr(name)).cloned(),
        _ => None,
    }
}

/// Expand an assignment value, preserving array structure.
///
/// Scalars and indexed arrays are expanded word by word with assignment rules
/// (no field splitting, no pathname expansion). An element with a key is an
/// associative array entry and becomes a map.
pub(crate) fn expand_assignment_value(
    assign: &brush_parser::ast::Assignment,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<Val, fshell_engine::EngineError> {
    use brush_parser::ast::AssignmentValue;

    match &assign.value {
        AssignmentValue::Scalar(word) => Ok(Val::String(expand_assignment_word(
            &word.value,
            env,
            positional,
        )?)),
        AssignmentValue::Array(elements) => {
            let associative = elements.iter().any(|(key, _)| key.is_some());
            if associative {
                let mut map = fshell_core::FxIndexMap::default();
                for (key, word) in elements {
                    let Some(key) = key else { continue };
                    let key = expand_assignment_word(&key.value, env, positional)?;
                    let value = expand_assignment_word(&word.value, env, positional)?;
                    map.insert(ustr::ustr(&key), Val::String(value));
                }
                Ok(Val::Map(map))
            } else {
                let mut items = Vec::new();
                for (_, word) in elements {
                    let expanded = if env.options.read().noglob {
                        vec![expand_assignment_word(&word.value, env, positional)?]
                    } else {
                        expand_word(&word.value, env, &ExpansionConfig::default(), positional)?
                    };
                    items.extend(expanded.into_iter().map(Val::String));
                }
                Ok(Val::List(items))
            }
        }
    }
}

/// The string elements of an array-like value, in index order.
fn array_values(value: &Val) -> Vec<String> {
    match value {
        Val::List(items) => items.iter().map(Val::to_text).collect(),
        Val::Map(map) => map.values().map(Val::to_text).collect(),
        other => vec![other.to_text()],
    }
}

/// Resolve one array element.
///
/// A map is associative: its index is a string key, expanded as a word. A list
/// is indexed arithmetically, including bash's negative indices. A scalar is a
/// one-element indexed array.
fn array_element(
    value: &Val,
    _name: &str,
    index: &str,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Option<String> {
    match value {
        Val::Map(map) => {
            let key = expand_assignment_word(index, env, positional).ok()?;
            map.get(&ustr::ustr(&key)).map(Val::to_text)
        }
        Val::List(items) => {
            let index: i64 = eval_arithmetic(index, env, positional).ok()?.parse().ok()?;
            let length = items.len() as i64;
            let index = if index < 0 { length + index } else { index };
            if index < 0 {
                return None;
            }
            items.get(index as usize).map(Val::to_text)
        }
        other => {
            let index: i64 = eval_arithmetic(index, env, positional).ok()?.parse().ok()?;
            (index == 0).then(|| other.to_text())
        }
    }
}

/// Resolve a Parameter to its string value from Env.
fn resolve_parameter_with_presence(
    param: &Parameter,
    env: &fshell_engine::Env,
    positional: &[String],
) -> (String, bool) {
    let eff_pos = get_effective_positional(env, positional);
    match param {
        Parameter::Positional(n) => {
            if *n == 0 {
                // $0 is shell name; expose as "fsh"
                ("fsh".to_string(), true)
            } else {
                let value = eff_pos
                    .get((*n as usize).saturating_sub(1))
                    .cloned()
                    .unwrap_or_default();
                let is_set = (*n as usize).saturating_sub(1) < eff_pos.len();
                (value, is_set)
            }
        }
        Parameter::Special(sp) => match sp {
            SpecialParameter::AllPositionalParameters { .. } => (eff_pos.join(" "), true),
            SpecialParameter::PositionalParameterCount => (eff_pos.len().to_string(), true),
            SpecialParameter::LastExitStatus => (env.exit_code().to_string(), true),
            SpecialParameter::CurrentOptionFlags => {
                let options = env.options.read();
                let mut flags = String::from("hB");
                if options.interactive {
                    flags.push('i');
                }
                if options.errexit {
                    flags.push('e');
                }
                if env.posix_nounset.load(std::sync::atomic::Ordering::Relaxed) {
                    flags.push('u');
                }
                if options.xtrace {
                    flags.push('x');
                }
                if options.verbose {
                    flags.push('v');
                }
                if options.noglob {
                    flags.push('f');
                }
                (flags, true)
            }
            SpecialParameter::ProcessId => {
                (fshell_engine::background::shell_pid().to_string(), true)
            }
            SpecialParameter::LastBackgroundProcessId => {
                // `$!` is the pid of the most recent background job. It must
                // never be "0": `kill -9 $!` would then signal the whole
                // process group. Unset when there is no background job.
                let pid = env.last_bg_pid.load(std::sync::atomic::Ordering::Relaxed);
                if pid > 0 {
                    (pid.to_string(), true)
                } else {
                    (String::new(), false)
                }
            }
            SpecialParameter::ShellName => ("fsh".to_string(), true),
        },
        Parameter::Named(name) => {
            // Check special vars first
            if let Some(v) = env.special_vars.resolve(name) {
                return (v.to_text(), true);
            }
            if let Some(ref locals) = env.local_vars
                && let Some(val) = locals.get(name.as_str())
            {
                return (val.to_text(), true);
            }
            lookup_var(env, name.as_str())
                .map(|value| match value {
                    // A scalar array name expands its first element, exactly as
                    // bash treats `$array`.
                    Val::List(items) => items
                        .first()
                        .map(|item| (item.to_text(), true))
                        .unwrap_or_default(),
                    other => (other.to_text(), true),
                })
                .unwrap_or_else(|| (String::new(), false))
        }
        Parameter::NamedWithIndex { name, index } => lookup_var(env, name.as_str())
            .and_then(|value| array_element(&value, name, index, env, positional))
            .map(|value| (value, true))
            .unwrap_or_else(|| (String::new(), false)),
        Parameter::NamedWithAllIndices { name, concatenate } => {
            let Some(value) = lookup_var(env, name.as_str()) else {
                return (String::new(), false);
            };
            let values = array_values(&value);
            let joined = if *concatenate {
                let ifs = env
                    .vars
                    .read()
                    .get("IFS")
                    .and_then(|ifs| match ifs {
                        Val::String(text) => text.chars().next(),
                        _ => None,
                    })
                    .unwrap_or(' ');
                values.join(&ifs.to_string())
            } else {
                values.join(" ")
            };
            (joined, true)
        }
    }
}

fn resolve_parameter(param: &Parameter, env: &fshell_engine::Env, positional: &[String]) -> String {
    resolve_parameter_with_presence(param, env, positional).0
}

/// Resolve a plain `$parameter`, honouring `set -u`.
///
/// POSIX exempts only `$@` and `$*`, which expand to nothing when there are no
/// positional parameters. Every other unset parameter — including `$!` with no
/// background job and a positional parameter beyond the arguments — makes the
/// expansion fail.
fn resolve_parameter_checked(
    param: &Parameter,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<String, fshell_engine::EngineError> {
    let (value, is_set) = resolve_parameter_with_presence(param, env, positional);
    if !is_set
        && env.posix_nounset.load(std::sync::atomic::Ordering::Relaxed)
        && !matches!(
            param,
            Parameter::Special(SpecialParameter::AllPositionalParameters { .. })
        )
    {
        return Err(fshell_engine::EngineError::ParameterExpansion {
            parameter: param.to_string(),
            message: format!("parameter {} is unset", param),
            span: None,
        });
    }
    Ok(value)
}

/// Expand a single POSIX word into zero or more expanded strings.
///
/// Implements the 4-phase expansion:
///   1. tilde / parameter / command substitution / arithmetic
///   2. field splitting (IFS)
///   3. pathname expansion (glob)
///   4. quote removal (handled by brush-parser word pieces)
pub fn expand_word(
    word_str: &str,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
) -> Result<Vec<String>, fshell_engine::EngineError> {
    let mut fields = Vec::new();
    for word in brace_expand(word_str) {
        fields.extend(expand_word_internal(
            &word, env, cfg, positional, true, false,
        )?);
    }
    Ok(fields)
}

/// Expand unquoted brace groups into the words they produce.
///
/// Brace expansion is textual and happens before every other expansion, so it
/// works on the raw source word. Quoted and escaped braces are literal. A group
/// expands only when it contains a top-level comma or a `..` range; `{word}`
/// stays as written. Prefixes, suffixes and nested groups compose as a
/// Cartesian product.
fn brace_expand(word: &str) -> Vec<String> {
    if !word.contains('{') {
        return vec![word.to_string()];
    }
    let chars: Vec<char> = word.chars().collect();
    let Some((prefix, alternatives, suffix)) = first_brace_group(&chars) else {
        return vec![word.to_string()];
    };
    let mut words = Vec::new();
    for alternative in alternatives {
        let candidate = format!("{prefix}{alternative}{suffix}");
        words.extend(brace_expand(&candidate));
    }
    words
}

/// The first expandable brace group as `(prefix, alternatives, suffix)`.
fn first_brace_group(chars: &[char]) -> Option<(String, Vec<String>, String)> {
    let mut index = 0usize;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                index += 2;
                continue;
            }
            '\'' => {
                index += 1;
                while index < chars.len() && chars[index] != '\'' {
                    index += 1;
                }
                index += 1;
                continue;
            }
            '"' => {
                index += 1;
                while index < chars.len() && chars[index] != '"' {
                    if chars[index] == '\\' {
                        index += 1;
                    }
                    index += 1;
                }
                index += 1;
                continue;
            }
            '{' => {}
            _ => {
                index += 1;
                continue;
            }
        }

        let start = index;
        let mut depth = 0usize;
        let mut end = None;
        let mut quote = None;
        let mut position = start;
        while position < chars.len() {
            let ch = chars[position];
            if let Some(active) = quote {
                if ch == '\\' && active == '"' {
                    position += 2;
                    continue;
                }
                if ch == active {
                    quote = None;
                }
                position += 1;
                continue;
            }
            match ch {
                '\\' => {
                    position += 2;
                    continue;
                }
                '\'' | '"' => quote = Some(ch),
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(position);
                        break;
                    }
                }
                _ => {}
            }
            position += 1;
        }
        let end = end?;
        let content: String = chars[start + 1..end].iter().collect();
        let alternatives = brace_alternatives(&content);
        if !alternatives.is_empty() {
            let prefix: String = chars[..start].iter().collect();
            let suffix: String = chars[end + 1..].iter().collect();
            return Some((prefix, alternatives, suffix));
        }
        index = end + 1;
    }
    None
}

fn brace_alternatives(content: &str) -> Vec<String> {
    let chars: Vec<char> = content.chars().collect();
    let mut depth = 0usize;
    let mut quote = None;
    let mut commas = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                index += 2;
                continue;
            }
            if ch == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        match ch {
            '\\' => index += 2,
            '\'' | '"' => {
                quote = Some(ch);
                index += 1;
            }
            '{' => {
                depth += 1;
                index += 1;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            ',' if depth == 0 => {
                commas.push(index);
                index += 1;
            }
            _ => index += 1,
        }
    }
    if !commas.is_empty() {
        let mut alternatives = Vec::new();
        let mut start = 0usize;
        for comma in commas {
            alternatives.push(chars[start..comma].iter().collect());
            start = comma + 1;
        }
        alternatives.push(chars[start..].iter().collect());
        return alternatives;
    }
    brace_range(content)
}

fn brace_range(content: &str) -> Vec<String> {
    let parts: Vec<&str> = content.split("..").collect();
    if parts.len() != 2 && parts.len() != 3 {
        return Vec::new();
    }
    if parts.iter().any(|part| part.is_empty()) {
        return Vec::new();
    }
    let step = parts
        .get(2)
        .and_then(|part| part.parse::<i64>().ok())
        .unwrap_or(1);
    if step == 0 {
        return Vec::new();
    }

    if let (Ok(start), Ok(end)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
        let padded = parts[0].len() > 1 && parts[0].starts_with('0')
            || parts[1].len() > 1 && parts[1].starts_with('0');
        let width = parts[0].len().max(parts[1].len());
        let step = step.abs();
        let mut values = Vec::new();
        let mut value = start;
        if start <= end {
            while value <= end {
                values.push(if padded {
                    format!("{value:0width$}")
                } else {
                    value.to_string()
                });
                value += step;
            }
        } else {
            while value >= end {
                values.push(if padded {
                    format!("{value:0width$}")
                } else {
                    value.to_string()
                });
                value -= step;
            }
        }
        return values;
    }

    let mut start_chars = parts[0].chars();
    let mut end_chars = parts[1].chars();
    if let (Some(start), None, Some(end), None) = (
        start_chars.next(),
        start_chars.next(),
        end_chars.next(),
        end_chars.next(),
    ) {
        let step = step.unsigned_abs() as i64;
        let start = start as i64;
        let end = end as i64;
        let mut values = Vec::new();
        let mut current = start;
        while (start <= end && current <= end) || (start > end && current >= end) {
            if let Some(ch) = char::from_u32(current as u32) {
                values.push(ch.to_string());
            }
            if start <= end {
                current += step;
            } else {
                current -= step;
            }
        }
        return values;
    }
    Vec::new()
}

/// Expand a shell assignment value. POSIX assignment values do not undergo
/// field splitting or pathname expansion, even when their expansions contain
/// IFS whitespace or glob characters.
pub(crate) fn expand_assignment_word(
    word_str: &str,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<String, fshell_engine::EngineError> {
    let values = expand_word_internal(
        word_str,
        env,
        &ExpansionConfig {
            do_glob: false,
            ..Default::default()
        },
        positional,
        false,
        false,
    )?;
    Ok(values.join(" "))
}

/// Expand a shell word for a `case` pattern.  Quoted and escaped wildcard
/// characters are retained as literal glob syntax (for example `[*]`) so the
/// pattern matcher cannot accidentally turn them back into wildcards.
pub(crate) fn expand_word_as_pattern(
    word_str: &str,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
) -> Result<Vec<String>, fshell_engine::EngineError> {
    expand_word_internal(word_str, env, cfg, positional, false, true)
}

/// Expand a word that is exactly an array expansion.
///
/// `"${a[@]}"` is the one shell expansion that produces several words from a
/// single parameter. Handling it only inside the single-string parameter path
/// would join the elements and force the caller to split them again, losing
/// element boundaries. Words with prefixes or suffixes still take the normal
/// string path.
fn expand_array_word(
    word_str: &str,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
) -> Option<Result<Vec<String>, fshell_engine::EngineError>> {
    use word::ParameterExpr as PE;

    let pieces = parse_word(word_str)?;
    let (expr, quoted) = match &pieces[..] {
        [
            word::WordPieceWithSource {
                piece: WordPiece::ParameterExpansion(expr),
                ..
            },
        ] => (expr, false),
        [
            word::WordPieceWithSource {
                piece: WordPiece::DoubleQuotedSequence(sequence),
                ..
            },
        ] if sequence.len() == 1 => match &sequence[0].piece {
            WordPiece::ParameterExpansion(expr) => (expr, true),
            _ => return None,
        },
        _ => return None,
    };
    match expr {
        PE::Parameter {
            parameter: Parameter::NamedWithAllIndices { name, concatenate },
            indirect: false,
        } => Some(array_expansion_fields(
            name,
            *concatenate,
            quoted,
            env,
            cfg,
            positional,
        )),
        PE::ParameterLength {
            parameter: Parameter::NamedWithAllIndices { name, .. },
            ..
        } => Some(Ok(vec![
            lookup_var(env, name)
                .map(|value| array_values(&value).len())
                .unwrap_or(0)
                .to_string(),
        ])),
        PE::Substring {
            parameter: Parameter::NamedWithAllIndices { name, concatenate },
            indirect: false,
            offset,
            length,
        } => Some(array_slice_fields(
            name,
            *concatenate,
            offset,
            length.as_ref(),
            quoted,
            env,
            cfg,
            positional,
        )),
        _ => None,
    }
}

fn split_and_glob(value: &str, env: &fshell_engine::Env, cfg: &ExpansionConfig) -> Vec<String> {
    let ifs = effective_ifs(cfg, env);
    let mut fields = Vec::new();
    for field in split_ifs(value, &ifs) {
        if cfg.do_glob && field.contains(['*', '?', '[']) {
            fields.extend(expand_glob(
                &field,
                &field,
                &env.cwd(),
                env.options.read().nullglob,
                env.options.read().globstar,
            ));
        } else {
            fields.push(field);
        }
    }
    fields
}

fn array_expansion_fields(
    name: &str,
    concatenate: bool,
    quoted: bool,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
) -> Result<Vec<String>, fshell_engine::EngineError> {
    let _ = positional;
    let Some(value) = lookup_var(env, name) else {
        return Ok(if concatenate {
            vec![String::new()]
        } else {
            Vec::new()
        });
    };
    let values = array_values(&value);
    if concatenate {
        let ifs = effective_ifs(cfg, env);
        let separator = ifs.chars().next().unwrap_or(' ').to_string();
        let joined = values.join(&separator);
        return Ok(if quoted {
            vec![joined]
        } else {
            split_and_glob(&joined, env, cfg)
        });
    }
    if quoted {
        return Ok(values);
    }
    let mut fields = Vec::new();
    for value in values {
        fields.extend(split_and_glob(&value, env, cfg));
    }
    Ok(fields)
}

#[allow(clippy::too_many_arguments)]
fn array_slice_fields(
    name: &str,
    concatenate: bool,
    offset: &brush_parser::ast::UnexpandedArithmeticExpr,
    length: Option<&brush_parser::ast::UnexpandedArithmeticExpr>,
    quoted: bool,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
) -> Result<Vec<String>, fshell_engine::EngineError> {
    use std::cmp::min;

    let mut values = lookup_var(env, name)
        .map(|value| array_values(&value))
        .unwrap_or_default();
    let length_of = values.len() as i64;
    let offset: i64 = eval_arithmetic(&offset.value, env, positional)?
        .parse()
        .unwrap_or(0);
    let start = if offset < 0 {
        (length_of + offset).max(0)
    } else {
        min(offset, length_of)
    } as usize;
    let end = match length {
        Some(length) => {
            let length: i64 = eval_arithmetic(&length.value, env, positional)?
                .parse()
                .unwrap_or(0);
            min(start as i64 + length.max(0), length_of) as usize
        }
        None => values.len(),
    };
    values = values.get(start..end).unwrap_or_default().to_vec();

    if concatenate {
        let ifs = effective_ifs(cfg, env);
        let separator = ifs.chars().next().unwrap_or(' ').to_string();
        let joined = values.join(&separator);
        return Ok(if quoted {
            vec![joined]
        } else {
            split_and_glob(&joined, env, cfg)
        });
    }
    if quoted {
        return Ok(values);
    }
    let mut fields = Vec::new();
    for value in values {
        fields.extend(split_and_glob(&value, env, cfg));
    }
    Ok(fields)
}

fn expand_word_internal(
    word_str: &str,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
    do_field_split: bool,
    preserve_pattern_quoting: bool,
) -> Result<Vec<String>, fshell_engine::EngineError> {
    if let Some(fields) = expand_array_word(word_str, env, cfg, positional) {
        return fields;
    }
    if word_str == "\"$@\"" || (word_str == "$@" && !do_field_split) {
        return Ok(get_effective_positional(env, positional));
    }
    if word_str == "$@" {
        let ifs = effective_ifs(cfg, env);
        let mut fields = Vec::new();
        for arg in get_effective_positional(env, positional) {
            if arg.is_empty() {
                continue;
            }
            for field in split_ifs(&arg, &ifs) {
                if cfg.do_glob && field.contains(['*', '?', '[']) {
                    fields.extend(expand_glob(
                        &field,
                        &field,
                        &env.cwd(),
                        env.options.read().nullglob,
                        env.options.read().globstar,
                    ));
                } else {
                    fields.push(field);
                }
            }
        }
        return Ok(fields);
    }

    let Some(pieces) = parse_word(word_str) else {
        return Ok(vec![word_str.to_string()]);
    };

    // Phase 1: build the expanded value and a parallel glob pattern.  The
    // value is what the command receives; the pattern escapes wildcard
    // characters originating in quotes or backslash escapes, while leaving
    // unquoted text and unquoted expansions eligible for pathname expansion.
    let mut expanded = String::new();
    let mut glob_pattern = String::new();
    let mut has_glob = false;
    let mut had_quoted = false;

    for wp in pieces.iter() {
        match &wp.piece {
            WordPiece::Text(t) => {
                append_unquoted(&mut expanded, &mut glob_pattern, &mut has_glob, t)
            }
            WordPiece::SingleQuotedText(t) => {
                append_literal(
                    &mut expanded,
                    &mut glob_pattern,
                    t,
                    preserve_pattern_quoting,
                );
                had_quoted = true;
            }
            WordPiece::DoubleQuotedSequence(seq) => {
                had_quoted = true;
                for inner in seq {
                    match &inner.piece {
                        WordPiece::Text(t) => append_literal(
                            &mut expanded,
                            &mut glob_pattern,
                            t,
                            preserve_pattern_quoting,
                        ),
                        WordPiece::ParameterExpansion(pe) => {
                            let val = eval_parameter_expr(pe, env, positional)?;
                            append_literal(
                                &mut expanded,
                                &mut glob_pattern,
                                &val,
                                preserve_pattern_quoting,
                            );
                        }
                        WordPiece::CommandSubstitution(cmd)
                        | WordPiece::BackquotedCommandSubstitution(cmd) => {
                            let out = run_command_subst(cmd, env)?;
                            append_literal(
                                &mut expanded,
                                &mut glob_pattern,
                                &out,
                                preserve_pattern_quoting,
                            );
                        }
                        WordPiece::ArithmeticExpression(expr) => {
                            let out = eval_arithmetic(&expr.value, env, positional)?;
                            append_literal(
                                &mut expanded,
                                &mut glob_pattern,
                                &out,
                                preserve_pattern_quoting,
                            );
                        }
                        WordPiece::EscapeSequence(s) => append_literal(
                            &mut expanded,
                            &mut glob_pattern,
                            unescape_word_piece(s),
                            preserve_pattern_quoting,
                        ),
                        // Nothing else is expanded inside double quotes: these
                        // are literal text there, spelled as written.
                        WordPiece::SingleQuotedText(t) => append_literal(
                            &mut expanded,
                            &mut glob_pattern,
                            &format!("'{t}'"),
                            preserve_pattern_quoting,
                        ),
                        WordPiece::AnsiCQuotedText(t) => append_literal(
                            &mut expanded,
                            &mut glob_pattern,
                            &format!("$'{t}'"),
                            preserve_pattern_quoting,
                        ),
                        WordPiece::TildeExpansion(te) => {
                            let text = match te {
                                word::TildeExpr::Home => "~".to_string(),
                                word::TildeExpr::UserHome(user) => format!("~{user}"),
                                word::TildeExpr::WorkingDir => "~+".to_string(),
                                word::TildeExpr::OldWorkingDir => "~-".to_string(),
                                word::TildeExpr::NthDirFromTopOfDirStack { n, plus_used } => {
                                    format!("~{}{n}", if *plus_used { "+" } else { "" })
                                }
                                word::TildeExpr::NthDirFromBottomOfDirStack { n } => {
                                    format!("~-{n}")
                                }
                            };
                            append_literal(
                                &mut expanded,
                                &mut glob_pattern,
                                &text,
                                preserve_pattern_quoting,
                            );
                        }
                        WordPiece::DoubleQuotedSequence(_)
                        | WordPiece::GettextDoubleQuotedSequence(_) => {
                            return Err(fshell_engine::EngineError::Generic {
                                message: "double quotes cannot nest directly".to_string(),
                                span: None,
                            });
                        }
                    }
                }
            }
            WordPiece::ParameterExpansion(pe) => {
                let val = eval_parameter_expr(pe, env, positional)?;
                append_unquoted(&mut expanded, &mut glob_pattern, &mut has_glob, &val);
            }
            WordPiece::TildeExpansion(te) => {
                let home = match te {
                    // POSIX: `~user` is that user's home directory, not the current
                    // shell's, and a user with no entry leaves the word untouched.
                    word::TildeExpr::UserHome(user) => match user_home(user) {
                        Some(home) => home,
                        None => format!("~{user}"),
                    },
                    _ => env.home_dir().to_string_lossy().into_owned(),
                };
                append_literal(
                    &mut expanded,
                    &mut glob_pattern,
                    &home,
                    preserve_pattern_quoting,
                );
            }
            WordPiece::CommandSubstitution(cmd) => {
                let out = run_command_subst(cmd, env)?;
                append_unquoted(&mut expanded, &mut glob_pattern, &mut has_glob, &out);
            }
            WordPiece::BackquotedCommandSubstitution(cmd) => {
                let out = run_command_subst(cmd, env)?;
                append_unquoted(&mut expanded, &mut glob_pattern, &mut has_glob, &out);
            }
            WordPiece::ArithmeticExpression(expr) => {
                let out = eval_arithmetic(&expr.value, env, positional)?;
                append_unquoted(&mut expanded, &mut glob_pattern, &mut has_glob, &out);
            }
            WordPiece::AnsiCQuotedText(t) => {
                let value = unescape_ansi_c(t);
                append_literal(
                    &mut expanded,
                    &mut glob_pattern,
                    &value,
                    preserve_pattern_quoting,
                );
                had_quoted = true;
            }
            WordPiece::EscapeSequence(s) => append_literal(
                &mut expanded,
                &mut glob_pattern,
                unescape_word_piece(s),
                preserve_pattern_quoting,
            ),
            _ => {}
        }
    }

    // Phase 2: field splitting (only if not quoted)
    let fields = if had_quoted {
        vec![expanded.clone()]
    } else {
        let ifs = effective_ifs(cfg, env);
        // If expansion came from unquoted parameter/command substitution, split.
        // For simplicity, split the whole word — quoted segments already guarded.
        // The pieces-level quoted tracking is coarse; this matches common POSIX behavior.
        let contains_expansion = pieces.iter().any(|wp| {
            matches!(
                wp.piece,
                WordPiece::ParameterExpansion(_)
                    | WordPiece::CommandSubstitution(_)
                    | WordPiece::BackquotedCommandSubstitution(_)
            )
        });
        if contains_expansion && do_field_split {
            if expanded.is_empty() {
                Vec::new()
            } else {
                split_ifs(&expanded, &ifs)
            }
        } else if expanded.contains(' ') || expanded.contains('\t') || expanded.contains('\n') {
            // No expansion but word contains IFS whitespace? Don't split bare words like "hello world" from quoted source — but unquoted "a  b" should? Keep as single field to avoid breaking simple args.
            vec![expanded.clone()]
        } else {
            vec![expanded.clone()]
        }
    };

    // Phase 3: pathname expansion
    if cfg.do_glob && has_glob {
        let mut result = Vec::new();
        if fields.len() == 1 {
            result.extend(expand_glob(
                &glob_pattern,
                &expanded,
                &env.cwd(),
                env.options.read().nullglob,
                env.options.read().globstar,
            ));
        } else {
            // Unquoted field splitting can produce multiple independent
            // pathname patterns.  Expand only fields that still contain
            // wildcard syntax.
            for field in fields {
                if field.contains('*') || field.contains('?') || field.contains('[') {
                    result.extend(expand_glob(
                        &field,
                        &field,
                        &env.cwd(),
                        env.options.read().nullglob,
                        env.options.read().globstar,
                    ));
                } else {
                    result.push(field);
                }
            }
        }
        Ok(result)
    } else {
        Ok(fields)
    }
}

fn append_literal(
    expanded: &mut String,
    glob_pattern: &mut String,
    value: &str,
    preserve_pattern_quoting: bool,
) {
    let escaped = glob::Pattern::escape(value);
    if preserve_pattern_quoting {
        expanded.push_str(&escaped);
    } else {
        expanded.push_str(value);
    }
    glob_pattern.push_str(&escaped);
}

fn append_unquoted(
    expanded: &mut String,
    glob_pattern: &mut String,
    has_glob: &mut bool,
    value: &str,
) {
    expanded.push_str(value);
    glob_pattern.push_str(value);
    *has_glob |= value.contains('*') || value.contains('?') || value.contains('[');
}

fn unescape_word_piece(value: &str) -> &str {
    value.strip_prefix('\\').unwrap_or(value)
}

fn eval_parameter_expr(
    expr: &word::ParameterExpr,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<String, fshell_engine::EngineError> {
    use word::ParameterExpr as PE;
    let value = match expr {
        PE::Parameter { parameter, .. } => resolve_parameter_checked(parameter, env, positional)?,
        PE::ParameterLength { parameter, .. } => match parameter {
            Parameter::NamedWithAllIndices { name, .. } => lookup_var(env, name.as_str())
                .map(|value| array_values(&value).len())
                .unwrap_or(0)
                .to_string(),
            Parameter::NamedWithIndex { name, index } => lookup_var(env, name.as_str())
                .and_then(|value| array_element(&value, name, index, env, positional))
                .map(|value| value.chars().count())
                .unwrap_or(0)
                .to_string(),
            _ => {
                let val = resolve_parameter_checked(parameter, env, positional)?;
                val.chars().count().to_string()
            }
        },
        PE::UseDefaultValues {
            parameter,
            default_value,
            test_type,
            ..
        } => {
            let (val, is_set) = resolve_parameter_with_presence(parameter, env, positional);
            let should_use_default = match test_type {
                word::ParameterTestType::UnsetOrNull => !is_set || val.is_empty(),
                word::ParameterTestType::Unset => !is_set,
            };
            if should_use_default {
                default_value.clone().unwrap_or_default()
            } else {
                val
            }
        }
        PE::AssignDefaultValues {
            parameter,
            default_value,
            test_type,
            ..
        } => {
            let (val, is_set) = resolve_parameter_with_presence(parameter, env, positional);
            let should_assign = match test_type {
                word::ParameterTestType::UnsetOrNull => !is_set || val.is_empty(),
                word::ParameterTestType::Unset => !is_set,
            };
            if should_assign {
                let default = default_value.clone().unwrap_or_default();
                if let Parameter::Named(name) = parameter {
                    env.vars
                        .write()
                        .insert(name.clone(), Val::String(default.clone()));
                }
                default
            } else {
                val
            }
        }
        PE::IndicateErrorIfNullOrUnset {
            parameter,
            error_message,
            test_type,
            ..
        } => {
            let (val, is_set) = resolve_parameter_with_presence(parameter, env, positional);
            let should_error = match test_type {
                word::ParameterTestType::UnsetOrNull => !is_set || val.is_empty(),
                word::ParameterTestType::Unset => !is_set,
            };
            if should_error {
                let message = match error_message {
                    Some(raw) => expand_word_internal(
                        raw,
                        env,
                        &ExpansionConfig {
                            do_glob: false,
                            ..Default::default()
                        },
                        positional,
                        false,
                        false,
                    )?
                    .join(""),
                    None => match test_type {
                        word::ParameterTestType::UnsetOrNull => {
                            format!("parameter {parameter} is unset or null")
                        }
                        word::ParameterTestType::Unset => {
                            format!("parameter {parameter} is unset")
                        }
                    },
                };
                return Err(fshell_engine::EngineError::ParameterExpansion {
                    parameter: parameter.to_string(),
                    message,
                    span: None,
                });
            }
            val
        }
        PE::UseAlternativeValue {
            parameter,
            alternative_value,
            test_type,
            ..
        } => {
            let (val, is_set) = resolve_parameter_with_presence(parameter, env, positional);
            let should_use_alternative = match test_type {
                word::ParameterTestType::UnsetOrNull => !is_set || val.is_empty(),
                word::ParameterTestType::Unset => !is_set,
            };
            if should_use_alternative {
                String::new()
            } else {
                alternative_value.clone().unwrap_or_default()
            }
        }
        PE::RemoveSmallestPrefixPattern {
            parameter, pattern, ..
        } => {
            let val = resolve_parameter(parameter, env, positional);
            if let Some(pat) = pattern {
                let no_glob_cfg = ExpansionConfig {
                    do_glob: false,
                    ..Default::default()
                };
                let pat_expanded =
                    expand_word_internal(pat, env, &no_glob_cfg, positional, false, false)?
                        .join("");
                if let Ok(g) = globset::Glob::new(&pat_expanded) {
                    let matcher = g.compile_matcher();
                    for (idx, _) in val.char_indices() {
                        let prefix = &val[..idx];
                        if matcher.is_match(prefix) {
                            return Ok(val[idx..].to_string());
                        }
                    }
                    if matcher.is_match(&val) {
                        return Ok(String::new());
                    }
                }
                val
            } else {
                val
            }
        }
        PE::RemoveLargestPrefixPattern {
            parameter, pattern, ..
        } => {
            let val = resolve_parameter(parameter, env, positional);
            if let Some(pat) = pattern {
                let no_glob_cfg = ExpansionConfig {
                    do_glob: false,
                    ..Default::default()
                };
                let pat_expanded =
                    expand_word_internal(pat, env, &no_glob_cfg, positional, false, false)?
                        .join("");
                if let Ok(g) = globset::Glob::new(&pat_expanded) {
                    let matcher = g.compile_matcher();
                    if matcher.is_match(&val) {
                        return Ok(String::new());
                    }
                    for (idx, _) in val.char_indices().rev() {
                        let prefix = &val[..idx];
                        if matcher.is_match(prefix) {
                            return Ok(val[idx..].to_string());
                        }
                    }
                }
                val
            } else {
                val
            }
        }
        PE::RemoveSmallestSuffixPattern {
            parameter, pattern, ..
        } => {
            let val = resolve_parameter(parameter, env, positional);
            if let Some(pat) = pattern {
                let no_glob_cfg = ExpansionConfig {
                    do_glob: false,
                    ..Default::default()
                };
                let pat_expanded =
                    expand_word_internal(pat, env, &no_glob_cfg, positional, false, false)?
                        .join("");
                if let Ok(g) = globset::Glob::new(&pat_expanded) {
                    let matcher = g.compile_matcher();
                    for (idx, _) in val.char_indices().rev() {
                        let suffix = &val[idx..];
                        if matcher.is_match(suffix) {
                            return Ok(val[..idx].to_string());
                        }
                    }
                    if matcher.is_match(&val) {
                        return Ok(String::new());
                    }
                }
                val
            } else {
                val
            }
        }
        PE::RemoveLargestSuffixPattern {
            parameter, pattern, ..
        } => {
            let val = resolve_parameter(parameter, env, positional);
            if let Some(pat) = pattern {
                let no_glob_cfg = ExpansionConfig {
                    do_glob: false,
                    ..Default::default()
                };
                let pat_expanded =
                    expand_word_internal(pat, env, &no_glob_cfg, positional, false, false)?
                        .join("");
                if let Ok(g) = globset::Glob::new(&pat_expanded) {
                    let matcher = g.compile_matcher();
                    if matcher.is_match(&val) {
                        return Ok(String::new());
                    }
                    for (idx, _) in val.char_indices() {
                        let suffix = &val[idx..];
                        if matcher.is_match(suffix) {
                            return Ok(val[..idx].to_string());
                        }
                    }
                }
                val
            } else {
                val
            }
        }
        PE::Substring {
            parameter,
            offset,
            length,
            ..
        } => {
            let val = resolve_parameter(parameter, env, positional);
            let no_glob_cfg = ExpansionConfig {
                do_glob: false,
                ..Default::default()
            };
            let offset_str =
                expand_word_internal(&offset.value, env, &no_glob_cfg, positional, false, false)?
                    .join("");
            let off = crate::arithmetic::eval_arithmetic_expr(offset_str.trim(), env)
                .map_err(crate::arithmetic::to_engine_error)?;
            let chars: Vec<char> = val.chars().collect();
            let len = chars.len() as i64;
            let start = if off < 0 {
                (len + off).max(0) as usize
            } else {
                usize::try_from(off).unwrap_or(usize::MAX).min(chars.len())
            };
            let end = if let Some(len_expr) = length {
                let len_str = expand_word_internal(
                    &len_expr.value,
                    env,
                    &no_glob_cfg,
                    positional,
                    false,
                    false,
                )?
                .join("");
                let l = crate::arithmetic::eval_arithmetic_expr(len_str.trim(), env)
                    .map_err(crate::arithmetic::to_engine_error)?;
                if l < 0 {
                    return Err(fshell_engine::EngineError::Generic {
                        message: "substring expression < 0".to_string(),
                        span: None,
                    });
                } else {
                    start
                        .saturating_add(usize::try_from(l).unwrap_or(usize::MAX))
                        .min(chars.len())
                }
            } else {
                chars.len()
            };
            chars[start..end.min(chars.len())].iter().collect()
        }
        PE::ReplaceSubstring {
            parameter,
            pattern,
            replacement,
            match_kind,
            ..
        } => {
            let val = resolve_parameter(parameter, env, positional);
            let no_glob_cfg = ExpansionConfig {
                do_glob: false,
                ..Default::default()
            };
            let pat = expand_word_internal(pattern, env, &no_glob_cfg, positional, false, false)?
                .join("");
            let repl = replacement.clone().unwrap_or_default();
            match match_kind {
                word::SubstringMatchKind::FirstOccurrence => {
                    if let Some(pos) = val.find(&pat) {
                        format!("{}{}{}", &val[..pos], repl, &val[pos + pat.len()..])
                    } else {
                        val
                    }
                }
                word::SubstringMatchKind::Anywhere => val.replace(&pat, &repl),
                word::SubstringMatchKind::Prefix => {
                    if val.starts_with(&pat) {
                        format!("{}{}", repl, &val[pat.len()..])
                    } else {
                        val
                    }
                }
                word::SubstringMatchKind::Suffix => {
                    if val.ends_with(&pat) {
                        format!("{}{}", &val[..val.len() - pat.len()], repl)
                    } else {
                        val
                    }
                }
            }
        }
        PE::UppercaseFirstChar { parameter, .. } => {
            let mut val = resolve_parameter(parameter, env, positional);
            if let Some(first) = val.get_mut(0..1) {
                first.make_ascii_uppercase();
            } else {
                let mut chars = val.chars();
                if let Some(c) = chars.next() {
                    val = c.to_uppercase().to_string() + chars.as_str();
                }
            }
            val
        }
        PE::UppercasePattern { parameter, .. } => {
            resolve_parameter(parameter, env, positional).to_uppercase()
        }
        PE::LowercaseFirstChar { parameter, .. } => {
            let mut val = resolve_parameter(parameter, env, positional);
            if let Some(first) = val.get_mut(0..1) {
                first.make_ascii_lowercase();
            } else {
                let mut chars = val.chars();
                if let Some(c) = chars.next() {
                    val = c.to_lowercase().to_string() + chars.as_str();
                }
            }
            val
        }
        PE::LowercasePattern { parameter, .. } => {
            resolve_parameter(parameter, env, positional).to_lowercase()
        }
        PE::Transform { parameter, op, .. } => {
            let val = resolve_parameter(parameter, env, positional);
            match op {
                word::ParameterTransformOp::ToUpperCase => val.to_uppercase(),
                word::ParameterTransformOp::ToLowerCase => val.to_lowercase(),
                _ => val,
            }
        }
        // Unhandled parameter-expression forms resolve to empty rather than
        // being misinterpreted as a variable name.
        _ => String::new(),
    };
    Ok(value)
}

/// Expand a POSIX pathname pattern against an explicit logical cwd.
///
/// The `glob` crate is used as the filesystem traversal engine rather than
/// walking a bounded portion of the cwd.  The old implementation treated all
/// slash-containing patterns as relative to the process cwd and capped the
/// traversal depth, which made absolute paths and deeper directory trees
/// silently fail to expand.  Building an absolute search pattern from the
/// shell's logical cwd keeps this function correct for both ordinary commands
/// and environments whose cwd differs from the process cwd.
fn expand_glob(
    pattern: &str,
    fallback: &str,
    cwd: &std::path::Path,
    nullglob: bool,
    globstar: bool,
) -> Vec<String> {
    // Without globstar, `**` is two stars and therefore one run of any
    // characters, exactly like `*`.
    let normalized: String = if globstar {
        pattern.to_string()
    } else {
        pattern
            .split('/')
            .map(|component| if component == "**" { "*" } else { component })
            .collect::<Vec<_>>()
            .join("/")
    };
    let is_absolute = std::path::Path::new(fallback).is_absolute();
    let matches = fshell_core::glob_utils::expand_glob_checked_at(
        &normalized,
        // Let the caller supply the spelling of an unmatched pattern: it is the
        // word after quote removal, not the escaped glob form.
        true,
        false,
        cwd,
        &mut |_| Ok(()),
    )
    .unwrap_or_default();
    if matches.is_empty() {
        if nullglob {
            return Vec::new();
        }
        // POSIX leaves an unmatched pathname pattern unchanged.
        return vec![fallback.to_string()];
    }
    let mut rendered: Vec<String> = matches
        .into_iter()
        .map(|matched| {
            let trailing_separator = matched.ends_with('/');
            let rendered = if is_absolute {
                matched
            } else {
                // Matches are joined onto the logical cwd; strip it to keep the
                // spelling the user gave (`./x`, `../x`). `Path` drops a trailing
                // separator, so put it back: `d*/` expands to `d1/ d2/`.
                std::path::Path::new(&matched)
                    .strip_prefix(cwd)
                    .map(|relative| relative.to_string_lossy().into_owned())
                    .unwrap_or(matched)
            };
            if trailing_separator && !rendered.ends_with('/') {
                format!("{rendered}/")
            } else {
                rendered
            }
        })
        .collect();
    rendered.sort();
    rendered
}

thread_local! {
    static LAST_SUBSTITUTION: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}

/// Run `expand` and report the status of the last command substitution it
/// performed, if any. Expansion is synchronous and a substitution records its
/// status on the expanding thread, so nothing else can interleave.
pub(crate) fn tracking_substitutions<T>(expand: impl FnOnce() -> T) -> (T, Option<i32>) {
    let outer = LAST_SUBSTITUTION.with(|cell| cell.replace(None));
    let value = expand();
    let status = LAST_SUBSTITUTION.with(|cell| cell.replace(outer));
    (value, status)
}

fn run_command_subst(
    cmd: &str,
    env: &fshell_engine::Env,
) -> Result<String, fshell_engine::EngineError> {
    let child_env = crate::bridge::fork_env_for_subshell(env);
    let parsed = crate::parser::parse_posix_script(cmd)?;
    let (code, bytes) = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| fshell_engine::EngineError::Generic {
                        message: format!("command substitution runtime failed: {error}"),
                        span: None,
                    })?;
                runtime.block_on(async {
                    crate::eval::eval_source_stream(
                        &parsed,
                        &child_env,
                        &crate::eval::EvalConfig::default(),
                        true,
                    )
                    .await
                })
            })
            .join()
            .map_err(|_| fshell_engine::EngineError::Generic {
                message: "command substitution task panicked".to_string(),
                span: None,
            })?
    })?;

    // POSIX: a substitution's status is the status of the command it ran, and that
    // is what `$?` reports afterwards. A command *containing* the substitution
    // records its own status once it finishes expanding, so this cannot leak into
    // it; an assignment that is nothing but the substitution takes it, which is the
    // whole point (`out=$(cmd); rc=$?`).
    env.set_exit_code(code as i64);
    LAST_SUBSTITUTION.with(|cell| cell.set(Some(code)));

    let bytes = bytes.unwrap_or_default();
    let mut output = String::from_utf8_lossy(&bytes).into_owned();
    while output.ends_with('\n') {
        output.pop();
    }
    Ok(output)
}

/// `$(( … ))`: the body is expanded as if double-quoted — parameters,
/// command substitutions, quote removal — and the result evaluated.
pub(crate) fn eval_arithmetic(
    expr: &str,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<String, fshell_engine::EngineError> {
    let expanded;
    let expr = if expr.contains(['$', '`', '\\', '"', '\'']) {
        let quoted = format!("\"{}\"", expr.replace('"', "\\\""));
        let config = ExpansionConfig {
            do_glob: false,
            ..Default::default()
        };
        expanded = expand_word(&quoted, env, &config, positional)?.join(" ");
        expanded.as_str()
    } else {
        expr
    };
    crate::arithmetic::eval_arithmetic_expr(expr, env)
        .map(|value| value.to_string())
        .map_err(crate::arithmetic::to_engine_error)
}

fn unescape_ansi_c(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some('"') => out.push('"'),
                Some('a') => out.push('\x07'),
                Some('b') => out.push('\x08'),
                Some('f') => out.push('\x0C'),
                Some('v') => out.push('\x0B'),
                Some('0') => out.push('\0'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    #[test]
    fn test_split_ifs_default() {
        assert_eq!(split_ifs("a  b\tc\n", " \t\n"), vec!["a", "b", "c"]);
        assert_eq!(split_ifs("  a  ", " \t\n"), vec!["a"]);
        assert_eq!(split_ifs("", " \t\n"), Vec::<String>::new());
    }

    #[test]
    fn test_split_ifs_colon() {
        assert_eq!(split_ifs("a:b::c", ":"), vec!["a", "b", "", "c"]);
    }

    #[test]
    fn test_split_ifs_empty() {
        assert_eq!(split_ifs("a b c", ""), vec!["a b c"]);
    }

    #[test]
    fn test_glob_no_match() {
        let r = expand_glob(
            "no_such_file_zzz_12345",
            "no_such_file_zzz_12345",
            std::path::Path::new("."),
            false,
            false,
        );
        assert_eq!(r, vec!["no_such_file_zzz_12345"]);
    }

    #[test]
    fn test_glob_expands_absolute_and_deep_logical_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let mut nested = tmp.path().to_path_buf();
        for component in ["one", "two", "three", "four", "five", "six", "seven"] {
            nested.push(component);
        }
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("result.txt");
        std::fs::write(&file, b"ok").unwrap();

        let env = fshell_engine::Env::for_command();
        env.set_cwd(tmp.path().to_path_buf());
        let cfg = ExpansionConfig::default();
        let relative =
            expand_word("one/two/three/four/five/six/seven/*.txt", &env, &cfg, &[]).unwrap();
        assert_eq!(
            relative,
            vec!["one/two/three/four/five/six/seven/result.txt"]
        );

        let absolute_pattern = format!("{}/*.txt", nested.display());
        let absolute = expand_word(&absolute_pattern, &env, &cfg, &[]).unwrap();
        assert_eq!(absolute, vec![file.to_string_lossy().into_owned()]);
    }

    #[test]
    fn test_glob_preserves_dotfile_rules_and_unmatched_patterns() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("visible.txt"), b"ok").unwrap();
        std::fs::write(tmp.path().join(".hidden.txt"), b"ok").unwrap();
        std::fs::write(tmp.path().join("literal-visible.txt"), b"ok").unwrap();

        let env = fshell_engine::Env::for_command();
        env.set_cwd(tmp.path().to_path_buf());
        let cfg = ExpansionConfig::default();
        assert_eq!(
            expand_word("*.txt", &env, &cfg, &[]).unwrap(),
            vec!["literal-visible.txt", "visible.txt"]
        );
        assert_eq!(
            expand_word(".*.txt", &env, &cfg, &[]).unwrap(),
            vec![".hidden.txt"]
        );
        assert_eq!(
            expand_word("missing-*.txt", &env, &cfg, &[]).unwrap(),
            vec!["missing-*.txt"]
        );
        assert_eq!(
            expand_word(r#""*.txt""#, &env, &cfg, &[]).unwrap(),
            vec!["*.txt"]
        );
        assert_eq!(
            expand_word(r"\*.txt", &env, &cfg, &[]).unwrap(),
            vec!["*.txt"]
        );
        assert_eq!(
            expand_word("literal-*.txt", &env, &cfg, &[]).unwrap(),
            vec!["literal-visible.txt"]
        );
    }

    #[test]
    fn test_expand_simple_word() {
        let env = fshell_engine::Env::for_command();
        let cfg = ExpansionConfig::default();
        let r = expand_word("hello", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["hello"]);
    }

    #[test]
    fn test_expand_parameter() {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("FOO".to_string(), Val::String("bar".to_string()));
        let cfg = ExpansionConfig::default();
        let r = expand_word("$FOO", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["bar"]);
    }

    #[test]
    fn test_expand_default_value() {
        let env = fshell_engine::Env::for_command();
        let cfg = ExpansionConfig::default();
        let r = expand_word("${UNSET:-default}", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["default"]);
    }

    #[test]
    fn test_expand_length() {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("FOO".to_string(), Val::String("hello".to_string()));
        let cfg = ExpansionConfig::default();
        let r = expand_word("${#FOO}", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["5"]);
    }

    #[test]
    fn test_expand_substring() {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("FOO".to_string(), Val::String("hello".to_string()));
        let cfg = ExpansionConfig::default();
        let r = expand_word("${FOO:1:3}", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["ell"]);
    }

    #[test]
    fn test_expand_prefix_removal() {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("FOO".to_string(), Val::String("hello".to_string()));
        let cfg = ExpansionConfig::default();
        let r = expand_word("${FOO#hel}", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["lo"]);
    }

    #[test]
    fn test_expand_suffix_removal() {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("FOO".to_string(), Val::String("hello".to_string()));
        let cfg = ExpansionConfig::default();
        let r = expand_word("${FOO%lo}", &env, &cfg, &[]).unwrap();
        assert_eq!(r, vec!["hel"]);
    }
}

#[cfg(test)]
mod field_boundaries {
    use super::*;

    #[test]
    fn nonwhitespace_delimiters_do_not_add_a_final_null_field() {
        for (input, expected) in [
            ("", vec![]),
            (":", vec![""]),
            ("::", vec!["", ""]),
            ("a:", vec!["a"]),
            (":a", vec!["", "a"]),
            ("a::b", vec!["a", "", "b"]),
            ("a::", vec!["a", ""]),
        ] {
            assert_eq!(split_ifs(input, ":"), expected, "{input:?}");
        }
    }

    #[test]
    fn mixed_delimiters_keep_only_explicit_null_fields() {
        assert_eq!(
            split_ifs("\t: alpha :: beta: \t", ": \t"),
            ["", "alpha", "", "beta"]
        );
    }

    #[test]
    fn empty_ifs_does_not_preserve_an_unquoted_null_argument() {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("value".into(), Val::String(String::new()));
        let cfg = ExpansionConfig {
            ifs: Some(String::new()),
            do_glob: false,
        };
        assert!(
            expand_word("$value", &env, &cfg, &[])
                .expect("unquoted value")
                .is_empty()
        );
        assert_eq!(
            expand_word("\"$value\"", &env, &cfg, &[]).expect("quoted value"),
            [""]
        );
    }

    #[test]
    fn unquoted_positional_arguments_split_individually() {
        let env = fshell_engine::Env::for_command();
        let args = vec!["a b".into(), String::new(), " c ".into()];
        let mut cfg = ExpansionConfig {
            ifs: Some(" \t\n".into()),
            do_glob: false,
        };
        assert_eq!(
            expand_word("$@", &env, &cfg, &args).expect("unquoted args"),
            ["a", "b", "c"]
        );
        assert_eq!(
            expand_word("\"$@\"", &env, &cfg, &args).expect("quoted args"),
            args
        );
        cfg.ifs = Some(String::new());
        assert_eq!(
            expand_word("$@", &env, &cfg, &args).expect("unsplit args"),
            ["a b", " c "]
        );
    }
}

#[cfg(test)]
mod substitution_bytes {
    use super::*;

    #[test]
    fn trailing_carriage_returns_are_not_newline_terminators() {
        let env = fshell_engine::Env::for_command();
        assert_eq!(
            run_command_subst("printf 'a\\r\\n\\n'", &env).expect("substitution"),
            "a\r"
        );
        assert_eq!(
            run_command_subst("printf '\\r'", &env).expect("carriage return"),
            "\r"
        );
    }

    #[test]
    fn embedded_newlines_survive_removal_of_all_trailing_newlines() {
        let env = fshell_engine::Env::for_command();
        assert_eq!(
            run_command_subst("printf 'a\\nb\\n\\n'", &env).expect("substitution"),
            "a\nb"
        );
    }
}
