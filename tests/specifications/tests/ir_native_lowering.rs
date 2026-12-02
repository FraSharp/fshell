// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native lowering: the production parser's AST becomes the shared IR with no
//! loss of structure, quoting or location.
//!
//! The compatibility corpus is copied rather than imported because the
//! compatibility macros expand their scripts into tests and never expose the
//! scripts as data. Cases that assert a native parse error have no AST to
//! lower and are omitted; every script in the corpus below parses.

mod corpus;
mod expressions;
mod statements;
mod support;
