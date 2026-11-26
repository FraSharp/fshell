// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `settings.toml`: what the user asked the shell to keep for later
//! interactive shells — options, aliases and hooks — and `functions/`, the
//! functions saved with `funcsave`.
//!
//! The shell writes these files and `prompt.toml` in the configuration
//! directory and nothing else; `init.fsh` is the user's own. Every change is a
//! read, a change of the named entries and an atomic replacement, made under an
//! exclusive lock, so two shells saving at once both keep their change and a
//! reader never sees a half-written file. Comments and layout a person adds to
//! the file survive.

use fshell_core::{FxIndexMap, Val};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};
use ustr::ustr;

pub const FILE_NAME: &str = "settings.toml";
const LOCK_NAME: &str = ".settings.lock";
const FUNCTIONS_DIR: &str = "functions";

const OPTIONS: &str = "options";
const ALIASES: &str = "aliases";
const HOOKS: &str = "hooks";
const SECTIONS: [&str; 3] = [OPTIONS, ALIASES, HOOKS];

/// The settings file of the configuration directory.
pub fn path() -> Option<PathBuf> {
    crate::resolve_config_dir().map(|dir| dir.join(FILE_NAME))
}

/// The directory `funcsave` writes functions to.
pub fn functions_dir() -> Option<PathBuf> {
    crate::resolve_config_dir().map(|dir| dir.join(FUNCTIONS_DIR))
}

/// A problem with one entry, reported without stopping the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Where in the file, as `options.pipefail`.
    pub entry: String,
    pub message: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.entry, self.message)
    }
}

/// A parsed settings file.
#[derive(Debug, Default, Clone)]
pub struct Settings {
    document: DocumentMut,
}

impl Settings {
    /// Parse settings text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let document = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
        Ok(Self { document })
    }

    /// Read the settings file at `path`. A missing file is empty settings.
    pub fn read(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Read the configuration directory's settings file.
    pub fn load() -> Result<Self, String> {
        match path() {
            Some(path) => Self::read(&path),
            None => Ok(Self::default()),
        }
    }

    /// Every entry startup skips, and why: an unknown section or option, an
    /// option that applies to one session only, or a malformed entry.
    pub fn problems(&self) -> Vec<Problem> {
        let mut problems = self.unknown_sections();
        for (key, value) in self.options() {
            let message = match value {
                Err(problem) => {
                    problems.push(problem);
                    continue;
                }
                Ok(_) if !crate::ShellOptions::is_key(&key) => "unknown option",
                Ok(_) if crate::ShellOptions::is_session_only(&key) => {
                    "applies to one session only and is not applied at startup"
                }
                Ok(_) => continue,
            };
            problems.push(Problem {
                entry: format!("{OPTIONS}.{key}"),
                message: message.into(),
            });
        }
        problems.extend(self.aliases().into_iter().filter_map(|(_, a)| a.err()));
        problems.extend(self.hooks().into_iter().filter_map(|(_, h)| h.err()));
        problems
    }

    /// The saved options startup applies: known, savable and well formed.
    pub fn applicable_options(&self) -> Vec<(String, Val)> {
        self.options()
            .into_iter()
            .filter(|(key, _)| {
                crate::ShellOptions::is_key(key) && !crate::ShellOptions::is_session_only(key)
            })
            .filter_map(|(key, value)| Some((key, value.ok()?)))
            .collect()
    }

    /// Top-level entries the shell does not know, usually a misspelled section.
    fn unknown_sections(&self) -> Vec<Problem> {
        self.document
            .iter()
            .filter(|(name, _)| !SECTIONS.contains(name))
            .map(|(name, _)| Problem {
                entry: name.to_string(),
                message: format!("unknown section; expected one of {}", SECTIONS.join(", ")),
            })
            .collect()
    }

    fn section(&self, name: &str) -> Vec<(String, Result<&Item, Problem>)> {
        match self.document.get(name) {
            None => Vec::new(),
            Some(item) => match item.as_table_like() {
                Some(table) => table
                    .iter()
                    .map(|(key, item)| (key.to_string(), Ok(item)))
                    .collect(),
                None => vec![(
                    name.to_string(),
                    Err(Problem {
                        entry: name.to_string(),
                        message: "must be a table".into(),
                    }),
                )],
            },
        }
    }

    fn section_mut(&mut self, name: &str) -> Result<&mut Table, String> {
        let item = self
            .document
            .entry(name)
            .or_insert_with(|| Item::Table(Table::new()));
        item.as_table_mut()
            .ok_or_else(|| format!("{name} must be a table"))
    }

    fn remove_entry(&mut self, section: &str, key: &str) -> bool {
        let removed = self
            .document
            .get_mut(section)
            .and_then(Item::as_table_like_mut)
            .is_some_and(|table| table.remove(key).is_some());
        self.drop_section_if_empty(section);
        removed
    }

    fn drop_section_if_empty(&mut self, section: &str) {
        if self
            .document
            .get(section)
            .and_then(Item::as_table_like)
            .is_some_and(|table| table.is_empty())
        {
            self.document.remove(section);
        }
    }

    /// The saved options, each converted to a value or the reason it cannot be.
    pub fn options(&self) -> Vec<(String, Result<Val, Problem>)> {
        self.section(OPTIONS)
            .into_iter()
            .map(|(key, item)| {
                let entry = format!("{OPTIONS}.{key}");
                let value = item.and_then(|item| {
                    item_to_val(item).map_err(|message| Problem {
                        entry: entry.clone(),
                        message,
                    })
                });
                (key, value)
            })
            .collect()
    }

    pub fn option(&self, key: &str) -> Option<Result<Val, Problem>> {
        self.options()
            .into_iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    pub fn set_option(&mut self, key: &str, value: &Val) -> Result<(), String> {
        let value = val_to_value(value).map_err(|e| format!("{key}: {e}"))?;
        self.section_mut(OPTIONS)?.insert(key, Item::Value(value));
        Ok(())
    }

    pub fn remove_option(&mut self, key: &str) -> bool {
        self.remove_entry(OPTIONS, key)
    }

    /// The saved aliases and their expansions.
    pub fn aliases(&self) -> Vec<(String, Result<String, Problem>)> {
        self.section(ALIASES)
            .into_iter()
            .map(|(name, item)| {
                let expansion = item.and_then(|item| {
                    item.as_str().map(String::from).ok_or_else(|| Problem {
                        entry: format!("{ALIASES}.{name}"),
                        message: "an alias expands to text".into(),
                    })
                });
                (name, expansion)
            })
            .collect()
    }

    pub fn set_alias(&mut self, name: &str, expansion: &str) -> Result<(), String> {
        self.section_mut(ALIASES)?
            .insert(name, toml_edit::value(expansion));
        Ok(())
    }

    pub fn remove_alias(&mut self, name: &str) -> bool {
        self.remove_entry(ALIASES, name)
    }

    /// The saved hooks: each event with the functions it runs, in order.
    pub fn hooks(&self) -> Vec<(String, Result<Vec<String>, Problem>)> {
        self.section(HOOKS)
            .into_iter()
            .map(|(event, item)| {
                let problem = || Problem {
                    entry: format!("{HOOKS}.{event}"),
                    message: "a hook is a list of function names".into(),
                };
                let functions = item.and_then(|item| {
                    item.as_array()
                        .ok_or_else(problem)?
                        .iter()
                        .map(|name| name.as_str().map(String::from).ok_or_else(problem))
                        .collect()
                });
                (event, functions)
            })
            .collect()
    }

    pub fn add_hook(&mut self, event: &str, function: &str) -> Result<(), String> {
        let hooks = self.section_mut(HOOKS)?;
        let functions = hooks
            .entry(event)
            .or_insert_with(|| toml_edit::value(Array::new()))
            .as_array_mut()
            .ok_or_else(|| format!("{HOOKS}.{event} must be a list"))?;
        if !functions.iter().any(|name| name.as_str() == Some(function)) {
            functions.push(function);
        }
        Ok(())
    }

    pub fn remove_hook(&mut self, event: &str, function: &str) -> bool {
        let Some(functions) = self
            .document
            .get_mut(HOOKS)
            .and_then(Item::as_table_like_mut)
            .and_then(|hooks| hooks.get_mut(event))
            .and_then(Item::as_array_mut)
        else {
            return false;
        };
        let before = functions.len();
        functions.retain(|name| name.as_str() != Some(function));
        let removed = functions.len() != before;
        if functions.is_empty() {
            self.remove_entry(HOOKS, event);
        }
        removed
    }

    pub fn to_text(&self) -> String {
        self.document.to_string()
    }
}

fn item_to_val(item: &Item) -> Result<Val, String> {
    match item {
        Item::Value(value) => value_to_val(value),
        Item::Table(table) => {
            let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            for (key, item) in table.iter() {
                map.insert(ustr(key), item_to_val(item)?);
            }
            Ok(Val::Map(map))
        }
        Item::None | Item::ArrayOfTables(_) => Err("not a value an option can hold".into()),
    }
}

fn value_to_val(value: &Value) -> Result<Val, String> {
    Ok(match value {
        Value::String(s) => Val::String(s.value().clone()),
        Value::Integer(i) => Val::Int(*i.value()),
        Value::Float(f) => Val::Float(*f.value()),
        Value::Boolean(b) => Val::Bool(*b.value()),
        Value::Array(items) => Val::List(items.iter().map(value_to_val).collect::<Result<_, _>>()?),
        Value::InlineTable(table) => {
            let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
            for (key, value) in table.iter() {
                map.insert(ustr(key), value_to_val(value)?);
            }
            Val::Map(map)
        }
        Value::Datetime(_) => return Err("a date is not a value an option can hold".into()),
    })
}

fn val_to_value(val: &Val) -> Result<Value, String> {
    Ok(match val {
        Val::String(s) => Value::from(s.as_str()),
        Val::Int(i) => Value::from(*i),
        Val::Float(f) => Value::from(*f),
        Val::Bool(b) => Value::from(*b),
        Val::List(items) => Value::Array(
            items
                .iter()
                .map(val_to_value)
                .collect::<Result<Array, _>>()?,
        ),
        Val::Map(map) => {
            let mut table = InlineTable::new();
            for (key, val) in map {
                table.insert(key.as_str(), val_to_value(val)?);
            }
            Value::InlineTable(table)
        }
        other => return Err(format!("{} cannot be saved", other.type_name())),
    })
}

/// Change the configuration directory's settings file with `change`, which
/// returns whether it changed anything. The file is read under the lock, so a
/// change made meanwhile by another shell is kept; a file that does not parse
/// is never overwritten.
pub fn update<T>(change: impl FnOnce(&mut Settings) -> Result<T, String>) -> Result<T, String> {
    let dir = crate::ensure_config_dir()
        .ok_or_else(|| "cannot find the configuration directory".to_string())?;
    let _lock = lock(&dir).map_err(|e| format!("cannot lock {}: {e}", dir.display()))?;
    let path = dir.join(FILE_NAME);
    let mut settings = Settings::read(&path)
        .map_err(|e| format!("{e}\nnothing was saved; fix or remove the file first"))?;
    let before = settings.to_text();
    let result = change(&mut settings)?;
    let after = settings.to_text();
    if after != before {
        write_atomically(&path, after.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(result)
}

/// Hold the configuration directory's settings lock until dropped.
fn lock(dir: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_NAME))?;
    file.lock()?;
    Ok(file)
}

/// Replace `path` with `contents` so a reader sees the old file or the new
/// one, never part of either, and the new one survives a crash once this
/// returns.
pub fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let mut temporary = tempfile::Builder::new()
        .prefix(&format!(".{}.", name.to_string_lossy()))
        .suffix(".tmp")
        .tempfile_in(dir)?;
    temporary.write_all(contents)?;
    temporary.as_file().sync_all()?;
    if let Ok(metadata) = fs::metadata(path) {
        temporary
            .as_file()
            .set_permissions(metadata.permissions())?;
    }
    temporary.persist(path).map_err(|e| e.error)?;
    File::open(dir)?.sync_all()
}

/// The file `funcsave` keeps the function `name` in.
pub fn function_path(name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.starts_with('.') || name.contains('/') || name.contains('\0') {
        return Err(format!("'{name}' cannot name a saved function's file"));
    }
    functions_dir()
        .map(|dir| dir.join(format!("{name}.fsh")))
        .ok_or_else(|| "cannot find the configuration directory".to_string())
}

/// Save `source`, the definition of the function `name`, replacing an earlier one.
pub fn save_function(name: &str, source: &str) -> Result<PathBuf, String> {
    let path = function_path(name)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    write_atomically(&path, source.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// Remove the saved function `name`; false when none was saved.
pub fn forget_function(name: &str) -> Result<bool, String> {
    let path = function_path(name)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
    }
}

/// The saved function files, in name order.
pub fn saved_functions() -> io::Result<Vec<PathBuf>> {
    let Some(dir) = functions_dir() else {
        return Ok(Vec::new());
    };
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "fsh") && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(text: &str) -> Settings {
        Settings::parse(text).expect("settings parse")
    }

    #[test]
    fn values_round_trip_through_the_file() {
        let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        map.insert(ustr("rg"), Val::String("/opt/rg".into()));
        let values = [
            Val::Bool(true),
            Val::Int(200),
            Val::String("echo $HOME \"quoted\"\nnext".into()),
            Val::List(vec![Val::String("a".into()), Val::String("b".into())]),
            Val::Map(map),
        ];
        let mut written = Settings::default();
        for (index, value) in values.iter().enumerate() {
            written
                .set_option(&format!("key{index}"), value)
                .expect("a savable value");
        }
        let read = settings(&written.to_text());
        for (index, value) in values.iter().enumerate() {
            assert_eq!(
                read.option(&format!("key{index}")),
                Some(Ok(value.clone())),
                "{}",
                written.to_text()
            );
        }
    }

    #[test]
    fn changing_one_entry_keeps_comments_and_other_entries() {
        let mut file = settings(
            "# mine\n[options]\npipefail = true # keep failing\n\n[aliases]\nll = \"ls -la\"\n",
        );
        file.set_option("notify", &Val::Bool(true))
            .expect("a savable value");
        assert!(file.remove_alias("ll"));
        assert_eq!(
            file.to_text(),
            "# mine\n[options]\npipefail = true # keep failing\nnotify = true\n"
        );
    }

    #[test]
    fn hooks_keep_order_and_never_repeat_a_function() {
        let mut file = Settings::default();
        for function in ["first", "second", "first"] {
            file.add_hook("precmd", function).expect("a hooks table");
        }
        assert_eq!(
            file.hooks(),
            vec![(
                "precmd".to_string(),
                Ok(vec!["first".to_string(), "second".to_string()])
            )]
        );
        assert!(file.remove_hook("precmd", "first"));
        assert!(file.remove_hook("precmd", "second"));
        assert_eq!(file.to_text(), "");
    }

    #[test]
    fn malformed_entries_are_reported_one_by_one() {
        let file = settings(
            "colour = 1\n[options]\nwhen = 2026-01-01\nok = true\n[aliases]\nll = 3\n[hooks]\nprecmd = \"stamp\"\n",
        );
        assert_eq!(
            file.problems()
                .iter()
                .map(|p| p.entry.as_str())
                .collect::<Vec<_>>(),
            [
                "colour",
                "options.when",
                "options.ok",
                "aliases.ll",
                "hooks.precmd"
            ]
        );
        let options = file.options();
        assert!(matches!(&options[0], (key, Err(p)) if key == "when" && p.entry == "options.when"));
        assert_eq!(options[1], ("ok".to_string(), Ok(Val::Bool(true))));
        assert!(matches!(&file.aliases()[0], (_, Err(p)) if p.entry == "aliases.ll"));
        assert!(matches!(&file.hooks()[0], (_, Err(p)) if p.entry == "hooks.precmd"));
    }

    #[test]
    fn function_names_never_escape_the_functions_directory() {
        for name in ["", ".hidden", "../x", "a/b"] {
            assert!(function_path(name).is_err(), "{name:?}");
        }
    }
}
