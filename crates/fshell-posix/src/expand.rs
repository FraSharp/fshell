// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use brush_parser::{
    ParserOptions,
    word::{self, Parameter, SpecialParameter, WordPiece},
};
use fshell_core::Val;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

mod fields;

pub use fields::split_ifs;
use fields::{Field, Fields, Ifs};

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

/// The IFS a shell starts with, and the one in effect while IFS is unset.
const DEFAULT_IFS: &str = " \t\n";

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
                if options.allexport {
                    flags.push('a');
                }
                if options.noclobber {
                    flags.push('C');
                }
                if options.noexec {
                    flags.push('n');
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

/// Expand a single POSIX word into zero or more fields.
///
/// Brace expansion works on the source text first; each resulting word then
/// undergoes tilde, parameter, command and arithmetic expansion, field
/// splitting, pathname expansion and quote removal.
pub fn expand_word(
    word_str: &str,
    env: &fshell_engine::Env,
    cfg: &ExpansionConfig,
    positional: &[String],
) -> Result<Vec<String>, fshell_engine::EngineError> {
    let expander = Expander {
        env,
        cfg,
        positional,
    };
    let ifs = expander.ifs();
    let mut words = Vec::new();
    for word in brace_expand(word_str) {
        let mut fields = Fields::splitting(Ifs::new(ifs.as_deref().unwrap_or(DEFAULT_IFS)));
        expander.word(&word, Quoting::Word, &mut fields)?;
        for field in fields.finish() {
            words.extend(expander.pathnames(field));
        }
    }
    Ok(words)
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

/// Expand a word to one string with no field splitting or pathname
/// expansion: assignment values, `case` subjects, here-document words.
pub(crate) fn expand_assignment_word(
    word_str: &str,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<String, fshell_engine::EngineError> {
    Expander {
        env,
        cfg: &ExpansionConfig::default(),
        positional,
    }
    .text(word_str)
}

/// Expand a word to a shell pattern for `case`, `[[ == ]]` and the
/// `${x#pattern}` family: quoted characters match themselves.
pub(crate) fn expand_word_as_pattern(
    word_str: &str,
    env: &fshell_engine::Env,
    positional: &[String],
) -> Result<String, fshell_engine::EngineError> {
    Expander {
        env,
        cfg: &ExpansionConfig::default(),
        positional,
    }
    .pattern(word_str)
}

/// Whether `value` matches the shell pattern `pattern` as a whole.
pub(crate) fn pattern_matches(pattern: &str, value: &str) -> bool {
    fshell_core::shell_glob::component_matches(pattern, value, false)
}

/// The quoting a piece of a word is expanded under.
#[derive(Clone, Copy, PartialEq)]
enum Quoting {
    /// Unquoted text of the word itself: not split.
    Word,
    /// The unquoted word of `${x:-word}` and its kin: part of an expansion's
    /// result, so its text is split like the rest of it.
    Operand,
    /// Inside double quotes.
    Double,
}

struct Expander<'a> {
    env: &'a fshell_engine::Env,
    cfg: &'a ExpansionConfig,
    positional: &'a [String],
}

impl Expander<'_> {
    /// `$IFS` as the shell sees it, `None` when unset. The inherited
    /// environment is not consulted: a shell starts with the default IFS.
    fn ifs(&self) -> Option<String> {
        if let Some(ifs) = &self.cfg.ifs {
            return Some(ifs.clone());
        }
        if let Some(locals) = &self.env.local_vars
            && let Some(value) = locals.get("IFS")
        {
            return Some(value.to_text());
        }
        self.env.vars.read().get("IFS").map(Val::to_text)
    }

    /// The separator `"$*"` joins with: the first character of IFS, a space
    /// when IFS is unset, nothing when it is empty.
    fn join_separator(&self) -> String {
        match self.ifs() {
            Some(ifs) => ifs.chars().next().map(String::from).unwrap_or_default(),
            None => " ".to_string(),
        }
    }

    fn text(&self, word: &str) -> Result<String, fshell_engine::EngineError> {
        let mut fields = Fields::unsplit();
        self.word(word, Quoting::Word, &mut fields)?;
        Ok(fields
            .finish()
            .pop()
            .map(|field| field.text)
            .unwrap_or_default())
    }

    fn pattern(&self, word: &str) -> Result<String, fshell_engine::EngineError> {
        let mut fields = Fields::unsplit();
        self.word(word, Quoting::Word, &mut fields)?;
        Ok(fields
            .finish()
            .pop()
            .map(|field| field.pattern)
            .unwrap_or_default())
    }

    fn pathnames(&self, field: Field) -> Vec<String> {
        if !(self.cfg.do_glob && field.wildcard) {
            return vec![field.text];
        }
        let (nullglob, globstar) = {
            let options = self.env.options.read();
            (options.nullglob, options.globstar)
        };
        expand_glob(
            &field.pattern,
            &field.text,
            &self.env.cwd(),
            nullglob,
            globstar,
        )
    }

    /// Expand `word` into `out` with the quoting of its context: a default
    /// value inside double quotes is itself double-quoted.
    fn word(
        &self,
        word: &str,
        quoting: Quoting,
        out: &mut Fields,
    ) -> Result<(), fshell_engine::EngineError> {
        match parse_word(word) {
            Some(pieces) => self.pieces(&pieces, quoting, out),
            None if quoting == Quoting::Double => {
                out.quoted(word);
                Ok(())
            }
            None => {
                out.unquoted(word);
                Ok(())
            }
        }
    }

    fn pieces(
        &self,
        pieces: &[word::WordPieceWithSource],
        quoting: Quoting,
        out: &mut Fields,
    ) -> Result<(), fshell_engine::EngineError> {
        for piece in pieces {
            self.piece(&piece.piece, quoting, out)?;
        }
        Ok(())
    }

    fn piece(
        &self,
        piece: &WordPiece,
        quoting: Quoting,
        out: &mut Fields,
    ) -> Result<(), fshell_engine::EngineError> {
        let quoted = quoting == Quoting::Double;
        match piece {
            WordPiece::Text(text) if quoted => out.quoted(text),
            WordPiece::Text(text) if quoting == Quoting::Operand => out.expanded(text, false),
            WordPiece::Text(text) => out.unquoted(text),
            // Inside double quotes a single quote is an ordinary character.
            WordPiece::SingleQuotedText(text) if quoted => out.quoted(&format!("'{text}'")),
            WordPiece::SingleQuotedText(text) => out.quoted(text),
            WordPiece::AnsiCQuotedText(text) if quoted => out.quoted(&format!("$'{text}'")),
            WordPiece::AnsiCQuotedText(text) => out.quoted(&unescape_ansi_c(text)),
            WordPiece::DoubleQuotedSequence(sequence)
            | WordPiece::GettextDoubleQuotedSequence(sequence) => {
                // `""` is an empty field; `"$@"` with no parameters is none.
                if !sequence
                    .iter()
                    .any(|piece| expands_to_elements(&piece.piece))
                {
                    out.quoted("");
                }
                self.pieces(sequence, Quoting::Double, out)?;
            }
            WordPiece::EscapeSequence(sequence) => out.quoted(unescape(sequence, quoted)),
            WordPiece::TildeExpansion(tilde) => out.quoted(&self.tilde(tilde, quoted)),
            WordPiece::ParameterExpansion(expr) => self.parameter(expr, quoted, out)?,
            WordPiece::CommandSubstitution(command)
            | WordPiece::BackquotedCommandSubstitution(command) => {
                out.expanded(&run_command_subst(command, self.env)?, quoted)
            }
            WordPiece::ArithmeticExpression(expr) => out.expanded(
                &eval_arithmetic(&expr.value, self.env, self.positional)?,
                quoted,
            ),
        }
        Ok(())
    }

    fn tilde(&self, tilde: &word::TildeExpr, quoted: bool) -> String {
        let spelled = || match tilde {
            word::TildeExpr::Home => "~".to_string(),
            word::TildeExpr::UserHome(user) => format!("~{user}"),
            word::TildeExpr::WorkingDir => "~+".to_string(),
            word::TildeExpr::OldWorkingDir => "~-".to_string(),
            word::TildeExpr::NthDirFromTopOfDirStack { n, plus_used } => {
                format!("~{}{n}", if *plus_used { "+" } else { "" })
            }
            word::TildeExpr::NthDirFromBottomOfDirStack { n } => format!("~-{n}"),
        };
        if quoted {
            return spelled();
        }
        let variable = |name| lookup_var(self.env, name).map(|value| value.to_text());
        match tilde {
            word::TildeExpr::Home => Some(self.env.home_dir().to_string_lossy().into_owned()),
            // `~user` is that user's home; a user with no entry leaves the
            // word as written.
            word::TildeExpr::UserHome(user) => user_home(user),
            word::TildeExpr::WorkingDir => variable("PWD"),
            word::TildeExpr::OldWorkingDir => variable("OLDPWD"),
            _ => None,
        }
        .unwrap_or_else(spelled)
    }

    /// Append a parameter's value: an array or `$@` keeps its elements
    /// apart, anything else is one string.
    fn value(
        &self,
        parameter: &Parameter,
        value: String,
        quoted: bool,
        out: &mut Fields,
    ) -> Result<(), fshell_engine::EngineError> {
        match self.elements(parameter) {
            Some((elements, concatenate)) => {
                self.append_elements(elements, concatenate, quoted, out)
            }
            None => out.expanded(&value, quoted),
        }
        Ok(())
    }

    /// The elements of `$@`, `$*`, `${a[@]}` and `${a[*]}`, and whether the
    /// form joins them into one string when quoted.
    fn elements(&self, parameter: &Parameter) -> Option<(Vec<String>, bool)> {
        match parameter {
            Parameter::Special(SpecialParameter::AllPositionalParameters { concatenate }) => {
                Some((
                    get_effective_positional(self.env, self.positional),
                    *concatenate,
                ))
            }
            Parameter::NamedWithAllIndices { name, concatenate } => Some((
                lookup_var(self.env, name)
                    .map(|value| array_values(&value))
                    .unwrap_or_default(),
                *concatenate,
            )),
            _ => None,
        }
    }

    fn append_elements(
        &self,
        elements: Vec<String>,
        concatenate: bool,
        quoted: bool,
        out: &mut Fields,
    ) {
        if quoted && concatenate {
            return out.quoted(&elements.join(&self.join_separator()));
        }
        for (index, element) in elements.iter().enumerate() {
            if index > 0 {
                if quoted {
                    out.element_break();
                } else {
                    out.unquoted_element_break();
                }
            }
            out.expanded(element, quoted);
        }
    }

    /// The value a test-type operator inspects, and whether it counts as
    /// set: `:-` treats a null value as unset.
    fn tested(&self, parameter: &Parameter, test_type: &word::ParameterTestType) -> (String, bool) {
        let (value, is_set) = resolve_parameter_with_presence(parameter, self.env, self.positional);
        let present = match test_type {
            word::ParameterTestType::UnsetOrNull => is_set && !value.is_empty(),
            word::ParameterTestType::Unset => is_set,
        };
        (value, present)
    }

    fn parameter(
        &self,
        expr: &word::ParameterExpr,
        quoted: bool,
        out: &mut Fields,
    ) -> Result<(), fshell_engine::EngineError> {
        use word::ParameterExpr as PE;
        match expr {
            PE::Parameter { parameter, .. } => {
                let value = resolve_parameter_checked(parameter, self.env, self.positional)?;
                self.value(parameter, value, quoted, out)
            }
            PE::UseDefaultValues {
                parameter,
                test_type,
                default_value,
                ..
            } => match self.tested(parameter, test_type) {
                (value, true) => self.value(parameter, value, quoted, out),
                (_, false) => self.optional_word(default_value.as_deref(), quoted, out),
            },
            PE::AssignDefaultValues {
                parameter,
                test_type,
                default_value,
                ..
            } => match self.tested(parameter, test_type) {
                (value, true) => self.value(parameter, value, quoted, out),
                (_, false) => {
                    let Parameter::Named(name) = parameter else {
                        return Err(fshell_engine::EngineError::ParameterExpansion {
                            parameter: parameter.to_string(),
                            message: format!("{parameter}: cannot assign in this way"),
                            span: None,
                        });
                    };
                    let value = match default_value {
                        Some(word) => self.text(word)?,
                        None => String::new(),
                    };
                    crate::eval::store_assignment(
                        self.env,
                        name,
                        Val::String(value.clone()),
                        false,
                    )?;
                    out.expanded(&value, quoted);
                    Ok(())
                }
            },
            PE::UseAlternativeValue {
                parameter,
                test_type,
                alternative_value,
                ..
            } => match self.tested(parameter, test_type) {
                (_, true) => self.optional_word(alternative_value.as_deref(), quoted, out),
                (_, false) => Ok(()),
            },
            PE::IndicateErrorIfNullOrUnset {
                parameter,
                test_type,
                error_message,
                ..
            } => match self.tested(parameter, test_type) {
                (value, true) => self.value(parameter, value, quoted, out),
                (_, false) => {
                    let message = match error_message {
                        Some(word) => self.text(word)?,
                        None => match test_type {
                            word::ParameterTestType::UnsetOrNull => {
                                format!("parameter {parameter} is unset or null")
                            }
                            word::ParameterTestType::Unset => {
                                format!("parameter {parameter} is unset")
                            }
                        },
                    };
                    Err(fshell_engine::EngineError::ParameterExpansion {
                        parameter: parameter.to_string(),
                        message,
                        span: None,
                    })
                }
            },
            PE::Substring {
                parameter,
                offset,
                length,
                ..
            } => {
                if let Some((mut elements, concatenate)) = self.elements(parameter) {
                    // `${@:n}` counts from `$0`.
                    if matches!(
                        parameter,
                        Parameter::Special(SpecialParameter::AllPositionalParameters { .. })
                    ) {
                        let zero = Parameter::Positional(0);
                        elements.insert(0, resolve_parameter(&zero, self.env, self.positional));
                    }
                    let elements = self.slice(elements, offset, length.as_ref(), true)?;
                    self.append_elements(elements, concatenate, quoted, out);
                } else {
                    let value = resolve_parameter_checked(parameter, self.env, self.positional)?;
                    let chars: Vec<String> = value.chars().map(String::from).collect();
                    let sliced = self.slice(chars, offset, length.as_ref(), false)?;
                    out.expanded(&sliced.concat(), quoted);
                }
                Ok(())
            }
            other => {
                out.expanded(&self.scalar(other)?, quoted);
                Ok(())
            }
        }
    }

    /// Expand the word of `${x:-word}` and its kin in the context's quoting.
    fn optional_word(
        &self,
        word: Option<&str>,
        quoted: bool,
        out: &mut Fields,
    ) -> Result<(), fshell_engine::EngineError> {
        match word {
            Some(word) => {
                let quoting = if quoted {
                    Quoting::Double
                } else {
                    Quoting::Operand
                };
                self.word(word, quoting, out)
            }
            None => Ok(()),
        }
    }

    /// `${x:offset:length}` over characters or elements. A negative length
    /// counts back from the end for a string and is an error for elements.
    fn slice(
        &self,
        items: Vec<String>,
        offset: &brush_parser::ast::UnexpandedArithmeticExpr,
        length: Option<&brush_parser::ast::UnexpandedArithmeticExpr>,
        elements: bool,
    ) -> Result<Vec<String>, fshell_engine::EngineError> {
        let count = items.len() as i64;
        let arithmetic = |expr: &str| -> Result<i64, fshell_engine::EngineError> {
            Ok(eval_arithmetic(expr, self.env, self.positional)?
                .parse()
                .unwrap_or(0))
        };
        let offset = arithmetic(&offset.value)?;
        let start = if offset < 0 {
            (count + offset).max(0)
        } else {
            offset.min(count)
        };
        let end = match length {
            None => count,
            Some(length) => {
                let length = arithmetic(&length.value)?;
                if length >= 0 {
                    start.saturating_add(length).min(count)
                } else if elements {
                    return Err(fshell_engine::EngineError::Generic {
                        message: "substring expression < 0".to_string(),
                        span: None,
                    });
                } else {
                    (count + length).max(start)
                }
            }
        };
        Ok(items
            .into_iter()
            .skip(start as usize)
            .take((end - start).max(0) as usize)
            .collect())
    }

    /// Operators whose result is one string.
    fn scalar(&self, expr: &word::ParameterExpr) -> Result<String, fshell_engine::EngineError> {
        use word::ParameterExpr as PE;
        let value = |parameter| resolve_parameter_checked(parameter, self.env, self.positional);
        Ok(match expr {
            PE::ParameterLength { parameter, .. } => match self.elements(parameter) {
                Some((elements, _)) => elements.len().to_string(),
                None => value(parameter)?.chars().count().to_string(),
            },
            PE::RemoveSmallestPrefixPattern {
                parameter, pattern, ..
            } => self.trim(value(parameter)?, pattern.as_deref(), Trim::Prefix, false)?,
            PE::RemoveLargestPrefixPattern {
                parameter, pattern, ..
            } => self.trim(value(parameter)?, pattern.as_deref(), Trim::Prefix, true)?,
            PE::RemoveSmallestSuffixPattern {
                parameter, pattern, ..
            } => self.trim(value(parameter)?, pattern.as_deref(), Trim::Suffix, false)?,
            PE::RemoveLargestSuffixPattern {
                parameter, pattern, ..
            } => self.trim(value(parameter)?, pattern.as_deref(), Trim::Suffix, true)?,
            PE::ReplaceSubstring {
                parameter,
                pattern,
                replacement,
                match_kind,
                ..
            } => {
                let value = value(parameter)?;
                let pattern = self.pattern(pattern)?;
                let replacement = match replacement {
                    Some(word) => self.text(word)?,
                    None => String::new(),
                };
                replace_matches(&value, &pattern, &replacement, match_kind)
            }
            PE::UppercaseFirstChar { parameter, .. } => {
                let value = value(parameter)?;
                let mut chars = value.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
            PE::LowercaseFirstChar { parameter, .. } => {
                let value = value(parameter)?;
                let mut chars = value.chars();
                chars
                    .next()
                    .map(|first| first.to_lowercase().chain(chars).collect())
                    .unwrap_or_default()
            }
            PE::UppercasePattern { parameter, .. } => value(parameter)?.to_uppercase(),
            PE::LowercasePattern { parameter, .. } => value(parameter)?.to_lowercase(),
            PE::Transform { parameter, op, .. } => {
                let value = value(parameter)?;
                match op {
                    word::ParameterTransformOp::ToUpperCase => value.to_uppercase(),
                    word::ParameterTransformOp::ToLowerCase => value.to_lowercase(),
                    _ => value,
                }
            }
            // Bash introspection forms the POSIX engine does not model.
            _ => String::new(),
        })
    }

    /// Remove the shortest or longest prefix or suffix of `value` matching
    /// the pattern word.
    fn trim(
        &self,
        value: String,
        pattern: Option<&str>,
        side: Trim,
        longest: bool,
    ) -> Result<String, fshell_engine::EngineError> {
        let Some(pattern) = pattern else {
            return Ok(value);
        };
        let pattern = self.pattern(pattern)?;
        let mut cuts: Vec<usize> = value
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(value.len()))
            .collect();
        // Shortest first: a prefix grows from the start, a suffix from the end.
        if matches!(side, Trim::Suffix) {
            cuts.reverse();
        }
        if longest {
            cuts.reverse();
        }
        for cut in cuts {
            let (removed, kept) = match side {
                Trim::Prefix => (&value[..cut], &value[cut..]),
                Trim::Suffix => (&value[cut..], &value[..cut]),
            };
            if pattern_matches(&pattern, removed) {
                return Ok(kept.to_string());
            }
        }
        Ok(value)
    }
}

#[derive(Clone, Copy)]
enum Trim {
    Prefix,
    Suffix,
}

/// Whether a piece of a double-quoted sequence expands to separate elements.
fn expands_to_elements(piece: &WordPiece) -> bool {
    use word::ParameterExpr as PE;
    let WordPiece::ParameterExpansion(expr) = piece else {
        return false;
    };
    let parameter = match expr {
        PE::Parameter { parameter, .. }
        | PE::UseDefaultValues { parameter, .. }
        | PE::AssignDefaultValues { parameter, .. }
        | PE::IndicateErrorIfNullOrUnset { parameter, .. }
        | PE::Substring { parameter, .. } => parameter,
        _ => return false,
    };
    matches!(
        parameter,
        Parameter::Special(SpecialParameter::AllPositionalParameters { concatenate: false })
            | Parameter::NamedWithAllIndices {
                concatenate: false,
                ..
            }
    )
}

/// The text a backslash escape stands for. Inside double quotes a backslash
/// quotes only `$`, `` ` ``, `"`, `\` and newline, and is kept before
/// anything else.
fn unescape(sequence: &str, quoted: bool) -> &str {
    let escaped = sequence.strip_prefix('\\').unwrap_or(sequence);
    if quoted && !escaped.starts_with(['$', '`', '"', '\\', '\n']) {
        sequence
    } else if escaped == "\n" {
        ""
    } else {
        escaped
    }
}

/// The text a pattern matches when it has no wildcard.
fn literal_pattern(pattern: &str) -> Option<String> {
    let mut literal = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => literal.push(chars.next().unwrap_or('\\')),
            '*' | '?' | '[' => return None,
            c => literal.push(c),
        }
    }
    Some(literal)
}

/// `${x/pattern/replacement}` and its anchored and global forms; the
/// longest match wins at each position.
fn replace_matches(
    value: &str,
    pattern: &str,
    replacement: &str,
    kind: &word::SubstringMatchKind,
) -> String {
    if let Some(literal) = literal_pattern(pattern) {
        return match kind {
            _ if literal.is_empty() => value.to_string(),
            word::SubstringMatchKind::Prefix => match value.strip_prefix(&literal) {
                Some(rest) => format!("{replacement}{rest}"),
                None => value.to_string(),
            },
            word::SubstringMatchKind::Suffix => match value.strip_suffix(&literal) {
                Some(rest) => format!("{rest}{replacement}"),
                None => value.to_string(),
            },
            word::SubstringMatchKind::FirstOccurrence => value.replacen(&literal, replacement, 1),
            word::SubstringMatchKind::Anywhere => value.replace(&literal, replacement),
        };
    }
    let bounds: Vec<usize> = value
        .char_indices()
        .map(|(index, _)| index)
        .chain(std::iter::once(value.len()))
        .collect();
    let longest_at = |start: usize, anchored_end: bool| {
        bounds
            .iter()
            .rev()
            .copied()
            .filter(|end| *end >= start && (!anchored_end || *end == value.len()))
            .find(|end| pattern_matches(pattern, &value[start..*end]))
    };
    match kind {
        word::SubstringMatchKind::Prefix => match longest_at(0, false) {
            Some(end) => format!("{replacement}{}", &value[end..]),
            None => value.to_string(),
        },
        word::SubstringMatchKind::Suffix => bounds
            .iter()
            .copied()
            .find(|start| longest_at(*start, true).is_some())
            .map(|start| format!("{}{replacement}", &value[..start]))
            .unwrap_or_else(|| value.to_string()),
        word::SubstringMatchKind::FirstOccurrence | word::SubstringMatchKind::Anywhere => {
            let global = matches!(kind, word::SubstringMatchKind::Anywhere);
            let mut result = String::new();
            let mut position = 0;
            let mut index = 0;
            while index < bounds.len() {
                let start = bounds[index];
                if start < position {
                    index += 1;
                    continue;
                }
                // An empty match replaces nothing.
                match longest_at(start, false).filter(|end| *end > start) {
                    Some(end) => {
                        result.push_str(&value[position..start]);
                        result.push_str(replacement);
                        position = end;
                        if !global {
                            break;
                        }
                    }
                    None => index += 1,
                }
            }
            result.push_str(&value[position..]);
            result
        }
    }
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
