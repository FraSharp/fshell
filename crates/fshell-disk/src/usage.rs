// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Disk usage: the bytes a path and everything below it occupies.
//!
//! A walk reads each directory once, stat'ing every entry through the directory
//! descriptor (`fstatat`) so no path is re-resolved per entry, then measures
//! sibling subdirectories in parallel. Totals do not depend on the scan order,
//! so a parallel walk and a serial walk report the same subtree sizes.

use crate::sys::{Stat, scan_dir, stat_path};
use fxhash::FxHashSet;
use globset::{Glob, GlobSet, GlobSetBuilder};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a usage walk counts and reports.
#[derive(Clone, Debug)]
pub struct Options {
    /// Count `st_size` instead of allocated blocks.
    pub apparent: bool,
    /// Stay on the filesystem the walk started on.
    pub one_file_system: bool,
    /// Follow symbolic links, counting their targets.
    pub follow_links: bool,
    /// Report file records as well as directory records.
    pub all: bool,
    /// Deepest reported record; the sum always covers the whole subtree.
    pub max_depth: Option<usize>,
    /// Count a multiply-linked inode once, like `du`.
    pub dedupe_hardlinks: bool,
    /// Threads used for sibling subtrees. `None` uses the shared Rayon pool,
    /// `Some(1)` measures serially, and `Some(n)` runs a dedicated pool.
    pub threads: Option<usize>,
    /// Compiled exclusion patterns; see [`Options::exclude`].
    pub exclude: GlobSet,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            apparent: false,
            one_file_system: false,
            follow_links: false,
            all: false,
            max_depth: None,
            dedupe_hardlinks: true,
            threads: None,
            exclude: GlobSet::empty(),
        }
    }
}

impl Options {
    /// Compile exclusion patterns. A pattern matches the whole path or the
    /// entry's own name, so `--exclude node_modules` prunes every `node_modules`
    /// directory rather than only the one at the walk root.
    pub fn exclude<I, S>(mut self, patterns: I) -> Result<Self, globset::Error>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            builder.add(Glob::new(pattern.as_ref())?);
        }
        self.exclude = builder.build()?;
        Ok(self)
    }

    /// Whether a path is excluded from the walk.
    pub fn excludes(&self, path: &Path) -> bool {
        if self.exclude.is_empty() {
            return false;
        }
        self.exclude.is_match(path)
            || path
                .file_name()
                .is_some_and(|name| self.exclude.is_match(Path::new(name)))
    }
}

/// Whether a record describes a directory or a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File,
}

/// One reported path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    /// Distance from the walk root; the root itself is `0`.
    pub depth: usize,
    pub kind: NodeKind,
    /// Bytes attributable to this entry alone.
    pub own: u64,
    /// Bytes for this entry and everything below it.
    pub total: u64,
    /// Files in this subtree, including a file record's own entry.
    pub files: u64,
    /// Directories below this one; a directory record does not count itself.
    pub dirs: u64,
}

/// A path the walk could not read. The walk continues and the caller decides
/// how to surface it; a total is still reported for everything readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub path: PathBuf,
    pub message: String,
}

/// The result of measuring one root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Reported paths in the order `du` prints them: each directory after
    /// the entries below it.
    pub nodes: Vec<Node>,
    pub total: u64,
    pub files: u64,
    pub dirs: u64,
    pub warnings: Vec<Warning>,
}

/// Decides whether a directory may be read. A walker asks before opening one,
/// so a caller can apply its own capability policy without teaching this crate
/// about it.
pub type ReadFilter = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// A configured walker. Reuse one walker for several roots to deduplicate
/// multiply-linked files across them, the way `du a b` does.
pub struct Walker {
    options: Options,
    seen: Mutex<FxHashSet<(u64, u64)>>,
    pool: Pool,
    read_filter: Option<ReadFilter>,
}

enum Pool {
    Serial,
    Shared,
    Owned(Box<rayon::ThreadPool>),
}

impl Walker {
    pub fn new(options: Options) -> Self {
        let pool = match options.threads {
            Some(1) => Pool::Serial,
            Some(threads) => match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
                Ok(pool) => Pool::Owned(Box::new(pool)),
                // A pool that cannot start threads still measures correctly on
                // the shared pool; only the requested degree changes.
                Err(_) => Pool::Shared,
            },
            None => Pool::Shared,
        };
        Self {
            options,
            seen: Mutex::new(FxHashSet::default()),
            pool,
            read_filter: None,
        }
    }

    /// Refuse directories the filter rejects, reporting each refusal as a
    /// warning rather than silently reporting a smaller total.
    pub fn with_read_filter(mut self, filter: ReadFilter) -> Self {
        self.read_filter = Some(filter);
        self
    }

    fn may_read(&self, path: &Path) -> bool {
        match &self.read_filter {
            Some(filter) => filter(path),
            None => true,
        }
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Measure one root. The root itself is reported even when it is a file.
    pub fn usage(&self, root: &Path) -> Usage {
        let stat = match stat_path(root, self.options.follow_links) {
            Ok(stat) => stat,
            Err(error) => {
                return Usage {
                    warnings: vec![Warning {
                        path: root.to_path_buf(),
                        message: error.to_string(),
                    }],
                    ..Usage::default()
                };
            }
        };
        if !stat.is_dir() {
            let counted = self.count_file(&stat);
            return Usage {
                nodes: vec![Node {
                    path: root.to_path_buf(),
                    depth: 0,
                    kind: NodeKind::File,
                    own: counted,
                    total: counted,
                    files: 1,
                    dirs: 0,
                }],
                total: counted,
                files: 1,
                dirs: 0,
                warnings: Vec::new(),
            };
        }
        let measured = self.measure_dir(root, stat, 0, &[], stat.device);
        Usage {
            nodes: measured.nodes,
            total: measured.total,
            files: measured.files,
            dirs: measured.dirs,
            warnings: measured.warnings,
        }
    }

    /// Bytes one file contributes: zero when a hardlink was already counted.
    fn count_file(&self, stat: &Stat) -> u64 {
        let bytes = stat.usage_bytes(self.options.apparent);
        if self.options.dedupe_hardlinks
            && stat.links > 1
            && !self.seen.lock().insert((stat.device, stat.inode))
        {
            return 0;
        }
        bytes
    }

    /// A directory that is reported but not descended into: a filesystem
    /// boundary under `--one-file-system`, or a symlink cycle under `-L`.
    fn leaf_directory(&self, path: &Path, stat: &Stat, depth: usize) -> Measured {
        let own = stat.usage_bytes(self.options.apparent);
        let nodes = if depth <= self.reporting_depth() {
            vec![Node {
                path: path.to_path_buf(),
                depth,
                kind: NodeKind::Directory,
                own,
                total: own,
                files: 0,
                dirs: 0,
            }]
        } else {
            Vec::new()
        };
        Measured {
            nodes,
            ..Measured::new(own)
        }
    }

    fn reporting_depth(&self) -> usize {
        self.options.max_depth.unwrap_or(usize::MAX)
    }

    /// Run one measurement per queued subtree, preserving queue order.
    fn map_subtrees<F>(&self, slots: &[usize], measure: F) -> Vec<(usize, Measured)>
    where
        F: Fn(usize) -> (usize, Measured) + Sync + Send,
    {
        use rayon::prelude::*;
        match &self.pool {
            Pool::Serial => slots.iter().map(|&slot| measure(slot)).collect(),
            Pool::Shared => slots.par_iter().map(|&slot| measure(slot)).collect(),
            Pool::Owned(pool) => {
                pool.install(|| slots.par_iter().map(|&slot| measure(slot)).collect())
            }
        }
    }

    fn measure_dir(
        &self,
        path: &Path,
        stat: Stat,
        depth: usize,
        ancestors: &[(u64, u64)],
        root_device: u64,
    ) -> Measured {
        if !self.may_read(path) {
            return Measured {
                warnings: vec![Warning {
                    path: path.to_path_buf(),
                    message: "permission denied by the capability policy".to_string(),
                }],
                ..self.leaf_directory(path, &stat, depth)
            };
        }
        let scan = match scan_dir(path, self.options.follow_links) {
            Ok(scan) => scan,
            Err(error) => {
                return Measured {
                    warnings: vec![Warning {
                        path: path.to_path_buf(),
                        message: error.to_string(),
                    }],
                    ..self.leaf_directory(path, &stat, depth)
                };
            }
        };

        let mut chain = Vec::new();
        if self.options.follow_links {
            chain.extend_from_slice(ancestors);
            chain.push((stat.device, stat.inode));
        }

        let mut own = stat.usage_bytes(self.options.apparent);
        let mut files = 0u64;
        let mut dirs = 0u64;
        let mut warnings: Vec<Warning> = scan
            .errors
            .into_iter()
            .map(|failure| Warning {
                path: path.join(failure.name),
                message: failure.error.to_string(),
            })
            .collect();

        // One slot per scanned entry, in readdir order, so reported records
        // stay in the order the filesystem listed them; a directory's record
        // follows everything below it, as `du` prints them.
        enum Slot {
            Reported(Node),
            /// The resolved metadata of the directory to descend into, which is
            /// the target's for a followed symbolic link.
            Descend(Stat),
            Skipped,
        }
        // Children are reported one level below this directory.
        let report_children = depth < self.reporting_depth();
        let mut slots = Vec::with_capacity(scan.entries.len());
        let mut descend: Vec<usize> = Vec::new();

        for entry in &scan.entries {
            let child = path.join(&entry.name);
            if self.options.excludes(&child) {
                slots.push(Slot::Skipped);
                continue;
            }
            let mut target = entry.stat;
            if self.options.follow_links && target.is_symlink() {
                match stat_path(&child, true) {
                    Ok(resolved) => target = resolved,
                    Err(error) => {
                        warnings.push(Warning {
                            path: child,
                            message: error.to_string(),
                        });
                        slots.push(Slot::Skipped);
                        continue;
                    }
                }
            }
            if target.is_dir() {
                dirs += 1;
                if self.options.one_file_system && target.device != root_device {
                    let leaf = self.leaf_directory(&child, &target, depth + 1);
                    own += leaf.total;
                    files += leaf.files;
                    dirs += leaf.dirs;
                    slots.push(match leaf.nodes.into_iter().next() {
                        Some(node) => Slot::Reported(node),
                        None => Slot::Skipped,
                    });
                    continue;
                }
                if self.options.follow_links && chain.contains(&(target.device, target.inode)) {
                    warnings.push(Warning {
                        path: child,
                        message: "symbolic link cycle".to_string(),
                    });
                    slots.push(Slot::Skipped);
                    continue;
                }
                descend.push(slots.len());
                slots.push(Slot::Descend(target));
                continue;
            }
            let counted = self.count_file(&target);
            own += counted;
            files += 1;
            if self.options.all && report_children {
                slots.push(Slot::Reported(Node {
                    path: child,
                    depth: depth + 1,
                    kind: NodeKind::File,
                    own: counted,
                    total: counted,
                    files: 1,
                    dirs: 0,
                }));
            } else {
                slots.push(Slot::Skipped);
            }
        }

        // Sibling subtrees are measured in parallel; their results keep the
        // readdir order so reported records stay deterministic.
        let children: Vec<(usize, Measured)> = self.map_subtrees(&descend, |slot| {
            let entry = &scan.entries[slot];
            let child = path.join(&entry.name);
            let target = match slots[slot] {
                Slot::Descend(stat) => stat,
                _ => entry.stat,
            };
            (
                slot,
                self.measure_dir(&child, target, depth + 1, &chain, root_device),
            )
        });
        let mut subtrees: Vec<Option<Measured>> = if report_children {
            (0..scan.entries.len()).map(|_| None).collect()
        } else {
            Vec::new()
        };
        let mut total = own;
        for (slot, mut measured) in children {
            total += measured.total;
            files += measured.files;
            dirs += measured.dirs;
            warnings.append(&mut measured.warnings);
            if let Some(entry) = subtrees.get_mut(slot) {
                *entry = Some(measured);
            }
        }

        let mut nodes = Vec::new();
        for (slot, subtree) in subtrees.into_iter().enumerate() {
            match slots[slot] {
                Slot::Reported(ref node) => nodes.push(node.clone()),
                Slot::Descend(_) => {
                    if let Some(mut measured) = subtree {
                        nodes.append(&mut measured.nodes);
                    }
                }
                Slot::Skipped => {}
            }
        }
        if depth <= self.reporting_depth() {
            nodes.push(Node {
                path: path.to_path_buf(),
                depth,
                kind: NodeKind::Directory,
                own,
                total,
                files,
                dirs,
            });
        }

        Measured {
            nodes,
            total,
            files,
            dirs,
            warnings,
        }
    }
}

struct Measured {
    nodes: Vec<Node>,
    total: u64,
    files: u64,
    dirs: u64,
    warnings: Vec<Warning>,
}

impl Measured {
    fn new(total: u64) -> Self {
        Self {
            nodes: Vec::new(),
            total,
            files: 0,
            dirs: 0,
            warnings: Vec::new(),
        }
    }
}
