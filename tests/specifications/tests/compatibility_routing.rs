// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Which engine auto mode commits input to, and why.
//!
//! Output equality cannot see dispatch: a case can pass because auto mode
//! reached the *wrong* engine that happened to agree. These cases require an
//! engine through `$FSH_ENGINE_TRACE`, so the semantic result and the routing
//! result are judged separately.
//!
//! The rule the table obeys: native handling is the default, and diversion
//! needs a capability native deliberately does not implement. Routing is not a
//! place to park native bugs.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // Native owns this. Diverting because POSIX would also accept it is
    // exactly how a router decays into "prefer POSIX whenever possible".
    native_syntax_stays_native: Case::native("let x = 5; echo $x", "5\n", 0)
        .engines(&[Engine::Native])
        .expect_engine(Engine::Native);
    // A native parse failure is a routing decision, not a fallback accident:
    // POSIX is reached because native rejected the syntax outright, and the
    // reason recorded says so.
    posix_only_syntax_routes_to_posix: Case::posix("case x in x) echo y;; esac")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    // A POSIX reserved word where a command name belongs is POSIX syntax:
    // native must reject it rather than run a command called `until`.
    until_loop_routes_to_posix: Case::posix("until true; do echo never; done; emit --stdout done")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    while_as_pipeline_stage_routes_to_posix:
        Case::posix("printf 'a\\nb\\n' | while read -r l; do emit --stdout \"[$l]\"; done")
            .engines(&[Engine::Auto])
            .expect_engine(Engine::Posix);
    multiline_if_routes_to_posix: Case::posix("if true\nthen\n  emit --stdout yes\nfi")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    // Native models descriptors 0–2. Duplicating among them is native;
    // naming any other descriptor is POSIX syntax and goes there.
    stderr_duplication_stays_native: Case::posix("echo err >&2; echo out")
        .exact_stderr()
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    high_descriptor_routes_to_posix: Case::posix("exec 3>&1; emit --stdout via3 >&3")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    brace_group_routes_to_posix: Case::posix("{ echo hi; }")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    // Native has no POSIX special parameters, so `"$@"` is diverted and the
    // POSIX engine agrees with bash and dash. Both dimensions now pass: this
    // row was the table's first fix.
    special_parameter_prefers_posix: Case::posix("echo \"$@\"")
        .engines(&[Engine::Posix, Engine::Auto])
        .expect_engine(Engine::Posix);
    // `~user` is not a native tilde form, so it is diverted. Routing is now
    // correct; the *value* is still wrong, but for a different reason — the
    // POSIX frontend's own `~user` defect, pinned just below. Keeping the
    // two apart is the point: the router must not look green while the
    // result is wrong.
    tilde_user_prefers_posix: Case::posix("echo ~root")
        .engines(&[Engine::Auto])
        .bash_posix_only()
        .expect_engine(Engine::Posix);
    // Guard cases for the tilde row: the table must divert `~user` and
    // nothing else about `~`. Native tilde forms stay native, and a quoted
    // `~root` is literal in POSIX too, so it is not a divergence at all.
    bare_tilde_stays_native: Case::native("argvdump ~", "argc=1\narg[0]=\"{HOME}\"\n", 0)
        .engines(&[Engine::Native])
        .expect_engine(Engine::Native);
    tilde_home_path_stays_native:
        Case::native("argvdump ~/src", "argc=1\narg[0]=\"{HOME}/src\"\n", 0)
            .engines(&[Engine::Native])
            .expect_engine(Engine::Native);
    quoted_tilde_user_stays_native:
        Case::native("argvdump '~root'", "argc=1\narg[0]=\"~root\"\n", 0)
            .engines(&[Engine::Native])
            .expect_engine(Engine::Native);
    // The POSIX frontend's own `~user` defect, pinned so it cannot hide
    // behind the routing row above: diverting to POSIX would not fix it.
    tilde_user_posix_gap: Case::posix("echo ~root")
        .engines(&[Engine::Posix])
        .bash_posix_only();
    // Input that begins in native syntax is native even when it is broken:
    // a POSIX-looking word later on (`export`, `do`/`done`, `;;`) must not
    // turn a native parse error into a POSIX run. Native reports it with
    // status 1; a POSIX shell would have reported 2.
    native_parse_error_is_not_rerouted_by_a_posix_builtin: Case::native(
        "let x = | invalid; export foo",
        "",
        1,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_diagnostic();
    native_parse_error_is_not_rerouted_by_posix_keywords: Case::native(
        "let x = | invalid; echo \"do\"; echo \"done\"",
        "",
        1,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_diagnostic();
    native_parse_error_is_not_rerouted_by_a_case_terminator: Case::native(
        "let x = | invalid; echo \";;\"",
        "",
        1,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_diagnostic();
    // `find -exec` placeholders are plain words in every engine: `{}`, `+`
    // and an escaped `;` reach the utility exactly as POSIX shells pass them.
    find_exec_batch_placeholder_reaches_find:
        Case::posix("find . -maxdepth 1 -name a.txt -exec argvdump {} +")
            .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    find_exec_escaped_terminator_reaches_find:
        Case::posix("find . -maxdepth 1 -name a.txt -exec argvdump {} \\;")
            .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    // A script that opens in native syntax stays native when a POSIX loop
    // follows, so it fails to parse instead of running through POSIX as
    // `let: command not found`.
    native_head_keeps_a_posix_loop_native: Case::native(
        "# setup\nlet x = 41\nfor i in 1 2; do echo $i; done\necho x=$x",
        "",
        1,
    )
    .engines(&[Engine::Auto])
    .expect_diagnostic();
    // `export -U` is an fsh extension the POSIX builtin rejects, so the
    // invocation is native's even though the name is a POSIX builtin's. A
    // router that decides by name alone hands it to POSIX and loses the flag.
    export_universal_extension_stays_native:
        Case::native("export -U FSH_ROUTING_UNIVERSAL=1; export --universal FSH_ROUTING_LONG=2", "", 0)
            .engines(&[Engine::Native, Engine::Auto])
            .expect_engine(Engine::Native);
    // The guard: without the extension, `export` keeps routing by name to the
    // POSIX builtin.
    export_without_the_extension_stays_posix:
        Case::posix("export FSH_ROUTING_PLAIN=1; echo $FSH_ROUTING_PLAIN")
            .engines(&[Engine::Auto])
            .expect_engine(Engine::Posix);
    // `--native` has no POSIX fallback to divert to.
    native_mode_rejects_posix_syntax:
        Case::native("for f in a b; do echo $f; done", "", 1).expect_diagnostic();

    // A POSIX compound command that stops before it closes is POSIX syntax
    // native rejected, so the POSIX parser owns the error and names the
    // missing keyword; native's "not native syntax" would tell a writer to
    // rewrite a loop they only left open. Auto mode reports it as fsh's own
    // parse error (status 1); the POSIX frontend reports 2, like bash and
    // dash, which is pinned on the frontend itself below.
    unclosed_for_loop_names_the_missing_done:
        Case::native("for i in 1 2 3; do echo $i", "", 1)
            .engines(&[Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Posix);
    unclosed_while_loop_names_the_missing_done:
        Case::native("while true; do echo hi", "", 1)
            .engines(&[Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Posix);
    unclosed_until_loop_names_the_missing_done:
        Case::native("until false; do echo hi", "", 1)
            .engines(&[Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Posix);
    unclosed_if_names_the_missing_fi:
        Case::native("if true; then echo hi", "", 1)
            .engines(&[Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Posix);
    unclosed_case_names_the_missing_esac:
        Case::native("case x in a) echo a", "", 1)
            .engines(&[Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Posix);
    // A POSIX condition is a command list, which native cannot read as its
    // expression: the failure still belongs to the POSIX construct.
    unclosed_while_read_names_the_missing_done:
        Case::native("while read l; do echo $l", "", 1)
            .engines(&[Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Posix);
    // The same inputs on the POSIX frontend are POSIX syntax errors: status
    // 2 and a diagnostic, as the reference shells report them.
    unclosed_for_loop_is_a_posix_syntax_error:
        Case::posix("for i in 1 2 3; do echo $i").engines(&[Engine::Posix]);
    unclosed_if_is_a_posix_syntax_error:
        Case::posix("if true; then echo hi").engines(&[Engine::Posix]);
    // A native loop that is merely missing its `}` must keep the native
    // error: the POSIX scanner sees an open `for` in the prefix, and the
    // router must not claim it for POSIX.
    unclosed_native_for_loop_stays_native:
        Case::native("for i in [1, 2] { echo $i", "", 1)
            .engines(&[Engine::Native, Engine::Auto])
            .expect_diagnostic()
            .expect_engine(Engine::Native);

    // A `;` with no statement on one side separates nothing. The POSIX
    // frontend refuses it with a POSIX syntax status, as bash and dash do;
    // native reports its own parse error (status 1), and auto mode keeps the
    // native error because the input is not POSIX syntax either.
    empty_statement_is_a_posix_syntax_error:
        Case::posix("echo hi; ; echo bye").engines(&[Engine::Posix]);
    empty_statement_is_a_native_parse_error:
        Case::native("echo hi; ; echo bye", "", 1)
            .engines(&[Engine::Native, Engine::Auto])
            .expect_diagnostic();
}
