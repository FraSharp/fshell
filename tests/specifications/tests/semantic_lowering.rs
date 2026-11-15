// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! An action lowered to fsh carries the user's operands as data: a name is
//! never read as a pattern, whichever operator the lowering compares it with.

use fshell_semantic::{Action, ListProcesses, Os, Platform, ProcessFilter, UtilitySet, render_fsh};

#[test]
fn a_process_name_is_matched_literally() {
    let platform = Platform::new(Os::Linux, UtilitySet::of(["ps"]));
    let action = Action::ListProcesses(ListProcesses {
        filter: Some(ProcessFilter {
            name_contains: Some("a.b(1)+[x]".to_string()),
            ..Default::default()
        }),
        ..Default::default()
    });
    assert_eq!(
        render_fsh(&action, &platform).expect("process listing lowers to fsh"),
        r#"ps | filter command ~ "a\.b\(1\)\+\[x\]""#
    );
}
