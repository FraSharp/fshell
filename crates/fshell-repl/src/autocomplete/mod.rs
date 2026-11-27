// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native completion subsystem for fshell.

pub mod carapace;
pub mod custom;
pub mod files;
pub mod help;
mod provider;
pub mod ranking;
pub(crate) mod sources;
pub mod types;

pub use self::custom::*;
pub use self::files::*;
pub use self::help::*;
pub use self::ranking::*;
pub use self::types::*;

use crate::fuzzy;
use crate::history;
use fshell_core::lock::Mutex;
use fshell_core::{SerializationFormat, StageKeyword, flag_follows_stage_name};
use fshell_engine::Env;
use fshell_engine::command::CommandSpec;

/// The frecency database's directories by score, as of the file's version.
struct FrecencySnapshot {
    version: Option<(std::time::SystemTime, u64)>,
    scored: std::sync::Arc<Vec<(String, f64)>>,
}

static FRECENCY: Mutex<Option<FrecencySnapshot>> = Mutex::new(None);

/// Directories `z` knows, best first. The file is read again only when its
/// modification time or length changed since the last read.
fn frecency_scored() -> std::sync::Arc<Vec<(String, f64)>> {
    let Some(path) = fshell_builtins::get_frecency_db_path() else {
        return Default::default();
    };
    let version = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
    let mut snapshot = FRECENCY.lock();
    if let Some(current) = snapshot.as_ref()
        && current.version == version
    {
        return std::sync::Arc::clone(&current.scored);
    }
    let db: fshell_builtins::FrecencyDb = std::fs::read_to_string(&path)
        .ok()
        .and_then(|content| serde_json::from_str(&content).ok())
        .unwrap_or_default();
    let mut scored: Vec<(String, f64)> = db
        .paths
        .iter()
        .map(|(path, entry)| (path.clone(), entry.frequency))
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let scored = std::sync::Arc::new(scored);
    *snapshot = Some(FrecencySnapshot {
        version,
        scored: std::sync::Arc::clone(&scored),
    });
    scored
}

pub struct FshellCompleter {
    pub env: Env,
    /// Cooperative cancellation for the current compute. `None` (or a
    /// never-cancelling token) in synchronous contexts.
    pub cancel: Option<types::CompletionCancel>,
}

/// Common external commands that should appear in first-word completions.
pub const COMMON_EXTERNAL_COMMANDS: &[(&str, &str)] = &[
    ("cargo", "Rust package manager"),
    ("git", "Distributed version control system"),
    ("npm", "Node.js package manager"),
    ("node", "Node.js runtime"),
    ("python", "Python interpreter"),
    ("python3", "Python interpreter"),
    ("docker", "Container runtime"),
    ("kubectl", "Kubernetes CLI"),
    ("make", "Build automation tool"),
    ("vim", "Text editor"),
    ("nvim", "Text editor"),
    ("code", "VS Code editor"),
    ("ssh", "Secure shell remote login"),
    ("curl", "Transfer data from URLs"),
    ("wget", "Download files from URLs"),
    ("tar", "Archive utility"),
    ("rg", "Recursive search with regex (ripgrep)"),
    ("fd", "Fast file finder"),
    ("jq", "JSON processor"),
    ("sed", "Stream editor"),
    ("awk", "Pattern scanning and processing language"),
    ("chmod", "Change file permissions"),
    ("chown", "Change file owner"),
    ("find", "Search for files in a directory hierarchy"),
    ("xargs", "Build and execute commands from stdin"),
    ("ps", "Report process status"),
    ("top", "Display processes"),
    ("htop", "Interactive process viewer"),
    ("kill", "Send a signal to a process"),
    ("man", "Display manual pages"),
    ("less", "Pager for viewing text"),
    ("more", "Pager for viewing text (basic)"),
    ("diff", "Compare files line by line"),
    ("patch", "Apply a diff file to originals"),
    ("gh", "GitHub CLI"),
    ("brew", "macOS package manager"),
    ("apt", "Debian package manager"),
    ("yum", "RHEL package manager"),
    ("pacman", "Arch package manager"),
    ("systemctl", "Control systemd services"),
    ("journalctl", "Query systemd journal"),
];

/// What a common external program does. A builtin is described by its
/// specification and never by this table.
pub fn external_description(cmd: &str) -> Option<&'static str> {
    COMMON_EXTERNAL_COMMANDS
        .iter()
        .find(|(name, _)| *name == cmd)
        .map(|(_, desc)| *desc)
}

/// The words that open a pipeline stage of the language's own, each with
/// what it does: the stage keywords, then the `@` boundary formats.
fn pipeline_operators() -> impl Iterator<Item = (String, &'static str)> {
    let stages = StageKeyword::ALL
        .iter()
        .map(|stage| (stage.name().to_string(), stage.summary()));
    let formats = SerializationFormat::ALL
        .iter()
        .map(|format| (format!("@{}", format.name()), format.summary()));
    stages.chain(formats)
}

/// The completion of a builtin's name, described by its specification.
pub(crate) fn builtin_candidate(env: &Env, name: &str, span: TextSpan) -> CompletionCandidate {
    let candidate = CompletionCandidate::new(name, CompletionKind::Builtin, span);
    match env.command_spec(name) {
        Some(spec) => candidate.with_description(spec.summary),
        None => candidate,
    }
}

/// The options `spec` takes, as the spellings completion offers: each short
/// and long form and each long alias. When a word names one of its
/// subcommands, those are the subcommand's options.
fn spec_flag_candidates(
    spec: &'static CommandSpec,
    arguments: &[&str],
    span: TextSpan,
) -> Vec<CompletionCandidate> {
    let mut spec = spec;
    while let Some(sub) = arguments.iter().find_map(|word| {
        spec.signature
            .subcommands
            .iter()
            .find(|sub| sub.names().any(|name| name == *word))
    }) {
        spec = sub;
    }
    spec.signature
        .flags
        .iter()
        .flat_map(|flag| {
            flag.short
                .map(|short| format!("-{short}"))
                .into_iter()
                .chain(
                    flag.long
                        .iter()
                        .chain(flag.aliases)
                        .map(|long| format!("--{long}")),
                )
                .map(move |spelling| {
                    CompletionCandidate::new(spelling, CompletionKind::Flag, span)
                        .with_description(flag.description)
                })
        })
        .collect()
}

impl FshellCompleter {
    /// File completion honoring this completer's cancellation token. All file
    /// listing paths funnel through here so superseded background computes
    /// stop at phase boundaries instead of scanning to completion.
    fn files_at(&self, last_word: &str, pos: usize) -> Vec<CompletionCandidate> {
        complete_files_at(last_word, pos, &self.env.cwd(), self.cancel.as_ref())
    }
}

impl Completer for FshellCompleter {
    fn complete(&mut self, line: &str, pos: usize) -> Vec<CompletionCandidate> {
        self.complete_with_sources(line, pos).candidates
    }
}

impl FshellCompleter {
    pub(crate) fn complete_with_sources(
        &mut self,
        line: &str,
        pos: usize,
    ) -> types::CompletionBatch {
        let mut pending = false;
        let candidates = self.complete_inner(line, pos, &mut pending);
        types::CompletionBatch {
            candidates,
            pending,
        }
    }

    fn complete_inner(
        &mut self,
        line: &str,
        pos: usize,
        pending: &mut bool,
    ) -> Vec<CompletionCandidate> {
        let pos = crate::text::floor_char_boundary(line, pos);
        let prefix = &line[..pos];
        let words: Vec<&str> = prefix.split_whitespace().collect();
        let last_word = crate::ftui::completions::extract_quote_aware_token(prefix);
        let starting_new_arg = prefix.ends_with(' ');
        // Completion must reason about the current statement, not the whole
        // line: after `echo hi && arbo<Tab>` the command position is `arbo`,
        // not `echo`.
        let stmt = current_statement(&words);

        let is_external = if !stmt.is_empty() {
            let cmd = stmt[0];
            let is_builtin = self.env.get_all_builtins().iter().any(|b| b == cmd);
            let is_alias = self
                .env
                .get_all_aliases()
                .iter()
                .any(|(name, _)| name == cmd);
            let is_fn = {
                let fns = self.env.fns.read();
                fns.contains_key(cmd)
            };
            let env_path = Some(self.env.vars.read()).and_then(|vars| {
                if let Some(fshell_core::Val::String(s)) = vars.get("PATH") {
                    Some(s.clone())
                } else {
                    None
                }
            });
            !(is_builtin || is_alias || is_fn)
                && fshell_engine::is_external_command_at(cmd, env_path.as_deref(), &self.env.cwd())
        } else {
            false
        };

        if is_external {
            let cwd = self.env.cwd();
            match carapace::complete_cached_at(stmt, last_word, pos, &cwd) {
                Some(cached) if !cached.is_empty() => return cached,
                Some(_) => {} // A fresh negative answer is final too.
                None => {
                    let words = stmt.iter().map(|word| word.to_string()).collect();
                    *pending = carapace::spawn_refresh_at(
                        words,
                        last_word.to_string(),
                        cwd,
                        self.cancel.clone(),
                    );
                }
            }
        }

        let is_cd = stmt.len() >= 2 && stmt[stmt.len() - 2] == "cd" || prefix.trim_end() == "cd";
        let is_z = stmt.len() >= 2 && stmt[stmt.len() - 2] == "z" || prefix.trim_end() == "z";
        let is_path =
            last_word.contains('/') || last_word.starts_with('.') || last_word.starts_with('~');

        // z: frecency jump completions
        if is_z {
            let scored = frecency_scored();

            if !scored.is_empty() {
                let last_word_lower = last_word.to_lowercase();
                let mut results = Vec::new();
                for (path, _) in scored.iter() {
                    let path_lower = path.to_lowercase();
                    if last_word.is_empty() || path_lower.contains(&last_word_lower) {
                        results.push(
                            CompletionCandidate::new(
                                path.clone(),
                                CompletionKind::Directory,
                                TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                            )
                            .with_description("[dir] frecency"),
                        );
                    }
                }
                if !results.is_empty() {
                    return results;
                }
            }
            let mut results = self.files_at(if starting_new_arg { "" } else { last_word }, pos);
            results.retain(|s| s.kind == CompletionKind::Directory);
            return results;
        }

        // cd: directory-only completion
        if is_cd {
            let file_word = if starting_new_arg { "" } else { last_word };
            let mut results = self.files_at(file_word, pos);
            results.retain(|s| s.kind == CompletionKind::Directory);
            return results;
        }

        // General path completion
        if is_path {
            return self.files_at(last_word, pos);
        }

        // Job ID completion for fg/bg
        let is_fg_bg = stmt.len() >= 2 && matches!(stmt[stmt.len() - 2], "fg" | "bg")
            || prefix.trim_end() == "fg"
            || prefix.trim_end() == "bg";
        if is_fg_bg || last_word.starts_with('%') {
            let jobs = self.env.job_control.jobs.read();
            if jobs.count() > 0 {
                let typed_job = last_word.strip_prefix('%').unwrap_or("");
                let results: Vec<CompletionCandidate> = jobs
                    .jobs()
                    .filter(|job| {
                        !job.disowned
                            && (typed_job.is_empty() || job.id.to_string().starts_with(typed_job))
                    })
                    .map(|job| {
                        CompletionCandidate::new(
                            format!("%{}", job.id),
                            CompletionKind::Job,
                            TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                        )
                        .with_description(format!("Job {}: {}", job.id, job.command))
                    })
                    .collect();
                return results;
            }
        }

        // Pipe completion
        if let Some(pipe_idx) = prefix.rfind('|') {
            let upstream = &prefix[..pipe_idx];
            let downstream = &prefix[pipe_idx + 1..];
            let downstream_trimmed = downstream.trim_start();

            if downstream_trimmed.is_empty() {
                return pipeline_operators()
                    .map(|(op, desc)| {
                        CompletionCandidate::new(
                            format!("{op} "),
                            CompletionKind::PipeOperator,
                            TextSpan::new(pos, pos),
                        )
                        .with_description(desc)
                    })
                    .collect();
            }

            // A stage's name is complete once a space follows it, and from
            // there the cursor is in the stage's own arguments, never a
            // command position. Only some stages name a record field: `filter`
            // tests one, `map` projects some and `sort` orders by one. The
            // others take a pattern, a number or an edge, and a stage that is
            // a command or a boundary format has a grammar of its own; for
            // them only the command's options have candidates, which the
            // general path below completes from its specification. A keyword
            // followed by a `-flag` is a command call, as the parser has it,
            // so it takes that path too and never names a field.
            let keyword = StageKeyword::ALL.iter().find_map(|stage| {
                downstream_trimmed
                    .strip_prefix(stage.name())
                    .filter(|suffix| suffix.is_empty() || suffix.starts_with(' '))
                    .filter(|suffix| !flag_follows_stage_name(suffix.chars()))
                    .map(|suffix| (*stage, suffix))
            });
            if let Some((stage, suffix)) = keyword {
                if stage.takes_field() {
                    let typed = if starting_new_arg { "" } else { last_word };
                    let word_start = pos.saturating_sub(typed.len());
                    let stage = stage.name();
                    return get_upstream_keys(upstream, &self.env)
                        .into_iter()
                        .filter(|field| field.starts_with(typed))
                        .map(|field| {
                            CompletionCandidate::new(
                                field.clone(),
                                CompletionKind::Variable,
                                TextSpan::new(word_start, pos),
                            )
                            .with_description(format!("Field of {stage}: {field}"))
                        })
                        .collect();
                }
                if suffix.starts_with(' ') {
                    return Vec::new();
                }
            } else if let Some((command, _)) = downstream_trimmed.split_once(' ') {
                let option = last_word.starts_with('-') && self.env.command_spec(command).is_some();
                if !option {
                    return Vec::new();
                }
            }

            if !downstream_trimmed.is_empty() {
                let partial: Vec<_> = pipeline_operators()
                    .filter(|(op, _)| op.starts_with(downstream_trimmed))
                    .collect();
                if !partial.is_empty() {
                    return partial
                        .into_iter()
                        .map(|(op, desc)| {
                            CompletionCandidate::new(
                                op,
                                CompletionKind::PipeOperator,
                                TextSpan::new(pos - downstream_trimmed.len(), pos),
                            )
                            .with_description(desc)
                        })
                        .collect();
                }
            }
        }

        if let Some(custom_suggestions) =
            get_custom_completions_cancellable(line, pos, &self.env, self.cancel.as_ref())
            && !custom_suggestions.is_empty()
        {
            return custom_suggestions;
        }

        if is_external && !last_word.starts_with('-') && (starting_new_arg || is_path) {
            return self.files_at(if starting_new_arg { "" } else { last_word }, pos);
        }

        let mut suggestions = Vec::new();
        let last_word_lower = last_word.to_lowercase();
        let builtins = self.env.get_all_builtins();

        // Flag completions for builtins
        if last_word.starts_with('-')
            && stmt.len() >= 2
            && let Some(spec) = self.env.command_spec(stmt[0])
        {
            suggestions.extend(spec_flag_candidates(
                spec,
                &stmt[1..stmt.len() - 1],
                TextSpan::new(pos.saturating_sub(last_word.len()), pos),
            ));
        }

        // Auto-generated completions for external commands via --help parsing
        if suggestions.is_empty() && last_word.starts_with('-') && stmt.len() >= 2 {
            let cmd = stmt[0];
            let is_builtin = self.env.get_all_builtins().iter().any(|b| b == cmd);
            if !is_builtin {
                if let Some(flags) = get_completions(cmd) {
                    for flag in &flags {
                        let value = flag
                            .long
                            .as_deref()
                            .or(flag.short.as_deref())
                            .unwrap_or("")
                            .to_string();
                        if value.is_empty() {
                            continue;
                        }
                        let final_val = if flag.has_arg {
                            format!("{} ", value)
                        } else {
                            value
                        };
                        let mut cand = CompletionCandidate::new(
                            final_val,
                            CompletionKind::Flag,
                            TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                        );
                        if let Some(d) = &flag.desc {
                            cand = cand.with_description(d.clone());
                        }
                        suggestions.push(cand);
                    }
                } else {
                    queue_background_parse(cmd);
                }
            }
        }

        // Help argument: suggest topics AND categories
        if stmt.len() >= 2 && stmt[stmt.len() - 2] == "help" && !last_word.starts_with('-') {
            for entry in fshell_builtins::help::entries(&self.env) {
                suggestions.push(
                    CompletionCandidate::new(
                        entry.name().to_string(),
                        CompletionKind::HelpTopic,
                        TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                    )
                    .with_description(entry.summary()),
                );
            }
            let categories = [
                ("builtins", "Browse built-in commands"),
                ("pipeline", "Browse pipeline operators"),
                ("language", "Browse language constructs"),
                ("security", "Browse security topics"),
                ("concepts", "Browse shell concepts"),
            ];
            for (name, desc) in &categories {
                suggestions.push(
                    CompletionCandidate::new(
                        *name,
                        CompletionKind::HelpTopic,
                        TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                    )
                    .with_description(*desc),
                );
            }
            let recent_commands = history::recent_commands();
            rank_suggestions(&mut suggestions, last_word, &recent_commands);
            return suggestions;
        }

        // Git branch/tag completions
        if git_branch_context(stmt) {
            let branches = git_branches_cached(&self.env);
            let tags = git_tags_cached(&self.env);
            let mut count = 0;
            for branch in branches.iter().chain(tags.iter()) {
                if last_word.is_empty() || fuzzy::is_subsequence_case_insensitive(last_word, branch)
                {
                    suggestions.push(
                        CompletionCandidate::new(
                            branch.clone(),
                            CompletionKind::GitBranch,
                            TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                        )
                        .with_description("git branch/tag"),
                    );
                    count += 1;
                    if count >= 500 {
                        break;
                    }
                }
            }
            if !suggestions.is_empty() {
                let recent_commands = history::recent_commands();
                rank_suggestions(&mut suggestions, last_word, &recent_commands);
                return suggestions;
            }
        }

        // Past word 1 of the current statement's command -> default to files
        let on_arg = stmt.len() >= 2 || (stmt.len() == 1 && starting_new_arg);
        if on_arg
            && !last_word.starts_with('-')
            && !last_word.starts_with('$')
            && !last_word.starts_with('%')
            && !prefix.contains('|')
        {
            let cmd = stmt[0];
            let env_path = Some(self.env.vars.read()).and_then(|vars| {
                if let Some(fshell_core::Val::String(s)) = vars.get("PATH") {
                    Some(s.clone())
                } else {
                    None
                }
            });
            let is_cmd = builtins.iter().any(|b| *b == cmd)
                || self.env.get_all_aliases().iter().any(|(n, _)| n == cmd)
                || {
                    let fns = self.env.fns.read();
                    fns.contains_key(cmd)
                }
                || fshell_engine::is_external_command_at(cmd, env_path.as_deref(), &self.env.cwd());
            if is_cmd {
                let file_word = if starting_new_arg { "" } else { last_word };
                return self.files_at(file_word, pos);
            }
        }

        // Alias completions (first word of the statement)
        if stmt.len() <= 1 {
            let aliases = self.env.get_all_aliases();
            for (name, expansion) in &aliases {
                suggestions.push(
                    CompletionCandidate::new(
                        name.clone(),
                        CompletionKind::UserFunction,
                        TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                    )
                    .with_description(format!("-> {}", expansion)),
                );
            }
        }

        // Registered builtins
        for b in &builtins {
            suggestions.push(builtin_candidate(
                &self.env,
                b,
                TextSpan::new(pos.saturating_sub(last_word.len()), pos),
            ));
        }

        // Common external commands (first word of the statement)
        if stmt.len() <= 1 {
            for (cmd, desc) in COMMON_EXTERNAL_COMMANDS {
                if !suggestions.iter().any(|s| s.value == *cmd) {
                    suggestions.push(
                        CompletionCandidate::new(
                            *cmd,
                            CompletionKind::ExternalCommand,
                            TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                        )
                        .with_description(*desc),
                    );
                }
            }
        }

        // PATH executables (first word of the statement)
        if stmt.len() <= 1 && !last_word_lower.is_empty() {
            let env_path = {
                let vars = self.env.vars.read();
                vars.get("PATH").and_then(|v| match v {
                    fshell_core::Val::String(s) => Some(s.clone()),
                    _ => None,
                })
            };
            let candidates =
                fshell_engine::get_path_executables_at(env_path.as_deref(), &self.env.cwd());
            let mut count = 0;
            for exe in candidates {
                if suggestions.iter().any(|s| s.value == exe) {
                    continue;
                }
                if fuzzy::is_subsequence_case_insensitive(&last_word_lower, &exe) {
                    let desc = external_description(&exe).unwrap_or("[ext] executable");
                    suggestions.push(
                        CompletionCandidate::new(
                            exe,
                            CompletionKind::ExternalCommand,
                            TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                        )
                        .with_description(desc),
                    );
                    count += 1;
                    if count >= 500 {
                        break;
                    }
                }
            }
        }

        // Frequent commands from history
        if words.len() <= 1
            && !last_word_lower.is_empty()
            && let Ok(entries) = history::query_frequent_by_prefix(&last_word_lower, 10)
        {
            for (cmd, freq) in &entries {
                if cmd == last_word || suggestions.iter().any(|s| s.value == *cmd) {
                    continue;
                }
                suggestions.push(
                    CompletionCandidate::new(
                        cmd.clone(),
                        CompletionKind::Custom("history"),
                        TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                    )
                    .with_description(format!(
                        "{} use{}",
                        freq,
                        if *freq == 1 { "" } else { "s" }
                    )),
                );
            }
        }

        // Pipeline operators standalone
        for (op, desc) in pipeline_operators() {
            suggestions.push(
                CompletionCandidate::new(
                    op,
                    CompletionKind::PipeOperator,
                    TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                )
                .with_description(desc),
            );
        }

        for kw in fshell_core::STATEMENT_KEYWORDS
            .iter()
            .chain(fshell_core::LITERAL_KEYWORDS)
        {
            suggestions.push(
                CompletionCandidate::new(
                    *kw,
                    CompletionKind::Keyword,
                    TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                )
                .with_description("Keyword"),
            );
        }

        // User-defined functions
        {
            let fns = self.env.fns.read();
            for name in fns.keys() {
                suggestions.push(
                    CompletionCandidate::new(
                        name.clone(),
                        CompletionKind::UserFunction,
                        TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                    )
                    .with_description("User-defined function"),
                );
            }
        }

        // Variables
        {
            let vars = self.env.vars.read();
            let target_prefix = last_word_lower
                .strip_prefix('$')
                .unwrap_or(&last_word_lower);
            let mut count = 0;
            for k in (*vars).keys() {
                if target_prefix.is_empty()
                    || fuzzy::is_subsequence_case_insensitive(target_prefix, k)
                {
                    suggestions.push(
                        CompletionCandidate::new(
                            format!("${}", k),
                            CompletionKind::Variable,
                            TextSpan::new(pos.saturating_sub(last_word.len()), pos),
                        )
                        .with_description("Environment variable"),
                    );
                    count += 1;
                    if count >= 500 {
                        break;
                    }
                }
            }
        }

        // In command position, also offer files/executables in current directory
        if stmt.len() <= 1 {
            let files = self.files_at(last_word, pos);
            suggestions.extend(files);
        }

        if suggestions.is_empty() {
            if starting_new_arg {
                return self.files_at("", pos);
            }
            if !last_word.is_empty() {
                return self.files_at(last_word, pos);
            }
        }

        let recent_commands = history::recent_commands();
        rank_suggestions(&mut suggestions, last_word, &recent_commands);
        suggestions
    }
}

pub fn compute_match_indices(query: &str, candidate: &str) -> Option<Vec<usize>> {
    if query.is_empty() {
        return None;
    }
    let query_lower = query.to_lowercase();
    let candidate_lower = candidate.to_lowercase();

    if let Some(pos) = candidate_lower.find(&query_lower) {
        let indices: Vec<usize> = (pos..pos + query_lower.chars().count()).collect();
        return Some(indices);
    }

    let mut indices = Vec::new();
    let mut query_chars = query_lower.chars();
    let mut next_char = query_chars.next();
    for (grapheme_idx, c) in candidate_lower.chars().enumerate() {
        if let Some(qc) = next_char {
            if c == qc {
                indices.push(grapheme_idx);
                next_char = query_chars.next();
            }
        } else {
            break;
        }
    }
    if next_char.is_none() && !indices.is_empty() {
        Some(indices)
    } else {
        None
    }
}

fn rank_suggestions(
    suggestions: &mut Vec<CompletionCandidate>,
    query: &str,
    recent_commands: &std::collections::HashSet<String>,
) {
    let mut matcher = nucleo_matcher::Matcher::new(nucleo_matcher::Config::DEFAULT);
    let ranked = rank_candidates(
        std::mem::take(suggestions),
        query,
        &mut matcher,
        Some(recent_commands),
    );
    *suggestions = ranked.into_iter().map(|r| r.candidate).collect();
}

/// True when a word ends a statement/command such that the next word begins a
/// new command position. Handles both standalone operators (`&&`) and ones
/// glued to the previous token (`hi;`).
fn is_statement_separator(word: &str) -> bool {
    word.ends_with(';')
        || word.ends_with('&')
        || word.ends_with('|')
        || matches!(
            word,
            ";" | "&&" | "||" | "|" | "&" | "(" | "{" | "!" | "then" | "do" | "else" | "elif"
        )
}

/// Returns the words of the statement the cursor sits in: the slice after the
/// last statement/command separator. Command-name completion must key off this
/// rather than `words[0]`, otherwise `echo hi && arbo<Tab>` completes the
/// arguments of `echo` (files) instead of command names.
fn current_statement<'a>(words: &'a [&'a str]) -> &'a [&'a str] {
    let mut start = 0;
    for i in 1..words.len() {
        if is_statement_separator(words[i - 1]) {
            start = i;
        }
    }
    &words[start..]
}

#[cfg(test)]
mod field_completion_tests {
    use super::*;

    fn completer() -> FshellCompleter {
        let env = Env::new();
        fshell_builtins::init(&env);
        FshellCompleter { env, cancel: None }
    }

    fn values(line: &str) -> Vec<String> {
        let mut completer = completer();
        completer
            .complete(line, line.len())
            .into_iter()
            .map(|candidate| candidate.value)
            .collect()
    }

    #[test]
    fn a_filter_stage_offers_the_fields_its_producer_declares() {
        let fields = values("ls | filter ");
        for field in ["name", "size", "type", "last_modified"] {
            assert!(fields.contains(&field.to_string()), "{fields:?}");
        }
        assert!(!fields.contains(&"pid".to_string()), "{fields:?}");
    }

    #[test]
    fn a_partially_typed_field_completes_to_itself() {
        assert_eq!(values("ls | filter si"), vec!["size".to_string()]);
        assert!(values("ls | filter zz").is_empty());
    }

    #[test]
    fn the_map_and_sort_stages_offer_fields_too() {
        let mapped = values("ps | map ");
        assert!(mapped.contains(&"cpu".to_string()), "{mapped:?}");
        let sorted = values("ps | sort ");
        assert!(sorted.contains(&"rss".to_string()), "{sorted:?}");
    }

    #[test]
    fn the_fields_follow_the_stages_before_the_cursor() {
        assert_eq!(
            values("ls | map name size | filter "),
            vec!["name".to_string(), "size".to_string()]
        );
        assert_eq!(values("ls | map name | sort "), vec!["name".to_string()]);
    }

    #[test]
    fn a_subcommand_specific_producer_resolves_its_own_fields() {
        let status = values("git status | filter ");
        assert!(status.contains(&"worktree".to_string()), "{status:?}");
        let branch = values("git branch | map ");
        assert!(branch.contains(&"ahead".to_string()), "{branch:?}");
        assert!(!branch.contains(&"path".to_string()), "{branch:?}");
    }

    #[test]
    fn the_new_builtins_are_offered_without_touching_the_completer() {
        let du = values("du | sort ");
        assert!(du.contains(&"size".to_string()), "{du:?}");
        let doctor = values("doctor | filter ");
        assert!(doctor.contains(&"status".to_string()), "{doctor:?}");
    }

    #[test]
    fn a_stage_that_takes_a_pattern_is_not_offered_fields() {
        assert!(values("ls | grep ").is_empty());
        assert!(values("ls | limit ").is_empty());
    }

    #[test]
    fn the_candidate_replaces_the_typed_prefix() {
        let line = "ls | filter si";
        let mut completer = completer();
        let candidates = completer.complete(line, line.len());
        let size = candidates
            .iter()
            .find(|candidate| candidate.value == "size")
            .expect("size is offered");
        assert_eq!(size.span.start, line.len() - 2);
        assert_eq!(size.span.end, line.len());
    }
}
