// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX lowering: the production brush AST becomes the shared IR with no loss
//! of structure, quoting, expansion properties or location.
//!
//! The compatibility corpus is copied rather than imported because the
//! compatibility macros expand their scripts into tests and never expose the
//! scripts as data. Cases that assert a POSIX parse error have no AST to lower
//! and are omitted; every script in the corpora below parses.

mod constructs;
mod corpus;
mod corpus2;
mod errors;
mod parameters;
mod support;

use support::{Lowered, round_trip};

#[test]
fn the_posix_compatibility_corpus_lowers_and_round_trips() {
    for script in corpus::CORPUS.iter().chain(corpus2::CORPUS) {
        let lowered = Lowered::new(script);
        assert_eq!(lowered.program.source.source_text(), *script);
        round_trip(&lowered.program);
    }
}
