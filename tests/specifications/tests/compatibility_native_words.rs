// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The native engine's word model, judged against literal expectations.
//!
//! No reference shell models fsh-native semantics, so the expectation is
//! written out. Quoting is the invariant under test: quoted text is literal,
//! so it must never glob.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // The native word model, stated as headline rules: a word is one typed
    // value and stays one, whether it came from a variable, a list or a
    // command substitution. `true` and `false` are Bool values here; the POSIX
    // engine owns them as utilities.
    unquoted_parameter_is_one_value:
        Case::native("BAR=\"a b\"; argvdump $BAR", "argc=1\narg[0]=\"a b\"\n", 0);
    // A word is typed as a number only when it is that number's canonical
    // spelling, so a command never receives rewritten text.
    // A word followed by an operator at the end of the line is a command
    // argument: `echo *` globs, `echo +` prints, `echo and` prints.
    trailing_operator_is_a_command_argument: Case::native("echo zz* + and", "zz* + and\n", 0)
        .engines(&[Engine::Native])
        .expect_engine(Engine::Native);
    numeric_looking_words_keep_their_spelling: Case::native("argvdump +5 007 1_000 1e5 1.50 42 1.5",
        "argc=7\narg[0]=\"+5\"\narg[1]=\"007\"\narg[2]=\"1_000\"\narg[3]=\"1e5\"\narg[4]=\"1.50\"\narg[5]=\"42\"\narg[6]=\"1.5\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // `$(…)` is one value: the command's text with trailing newlines
    // removed, never split and never a list of lines.
    substitution_is_one_text_value: Case::native(
        "argvdump $(printf 'a b\\nc\\n\\n') x$(printf y)z",
        "argc=2\narg[0]=\"a b\\nc\"\narg[1]=\"xyz\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    backquote_is_a_substitution_everywhere: Case::native(
        "argvdump `printf a` \"in `printf b`\"",
        "argc=2\narg[0]=\"a\"\narg[1]=\"in b\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // An assignment takes its substitution's status, the `out=$(cmd) ||`
    // idiom; within one command's words `$?` stays put.
    assignment_takes_the_substitution_status: Case::native(
        "let out = $(sh -c 'exit 3'); emit --stdout \"rc=$?\"",
        "rc=3\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // Shell arithmetic is one evaluator shared with the POSIX engine.
    arithmetic_is_shell_arithmetic: Case::native("let n = $(printf 5); let i = 1; argvdump $(( n % 3 )) $(( 1 << 4 )) $(( i += 2 )) $(( n > 2 ? 10 : 20 ))",
        "argc=4\narg[0]=\"2\"\narg[1]=\"16\"\narg[2]=\"3\"\narg[3]=\"10\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A newline ends an assignment: these are three statements, not one
    // command with two prefix assignments.
    newline_separated_assignments: Case::native(
        "x=1\ny=2\nargvdump $(( x + y ))",
        "argc=1\narg[0]=\"3\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A prefix assignment's value is a whole shell word.
    prefix_assignment_values_are_words: Case::native(
        "A='a b' B=$HOME/x C=$(printf c) D= /usr/bin/env | grep -E '^[ABCD]=' | sort",
        "A=a b\nB={HOME}/x\nC=c\nD=\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // `${x:-d}` and friends exist for unset names; only a bare reference
    // to an undefined name is native's strict error.
    unset_tolerant_modifiers: Case::native(
        "argvdump ${NOPE:-d} \"${NOPE:+alt}\" ${NEWV:=v} $NEWV",
        "argc=4\narg[0]=\"d\"\narg[1]=\"\"\narg[2]=\"v\"\narg[3]=\"v\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // The POSIX modifiers work on native bindings too: substrings counted
    // in characters, pattern removal, replacement and length.
    modifiers_transform_native_bindings: Case::native(
        "let s = \"banana\"; let p = \"/usr/local/bin/fsh\"; let f = \"archive.tar.gz\"; \
         argvdump ${s:-x} ${s:+alt} ${s:1:3} ${s:2} ${p#*/} ${p##*/} ${f%.*} ${f%%.*} ${s/a/b} ${s//a/o} ${#s}",
        "argc=11\narg[0]=\"banana\"\narg[1]=\"alt\"\narg[2]=\"ana\"\narg[3]=\"nana\"\narg[4]=\"usr/local/bin/fsh\"\narg[5]=\"fsh\"\narg[6]=\"archive.tar\"\narg[7]=\"archive\"\narg[8]=\"bbnana\"\narg[9]=\"bonono\"\narg[10]=\"6\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A predicate answers through its status; its value is output only
    // when something consumes it.
    predicate_prints_nothing_at_the_terminal: Case::native(
        "test -d . && emit --stdout yes; [ -f nope ]; emit --stdout \"rc=$?\"",
        "yes\nrc=1\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // Text output is exact bytes: no newline is added or lost on its way
    // to a file, a utility's stdin or a descriptor.
    text_output_is_byte_exact: Case::native(
        "echo -n abc > o.txt; wc -c < o.txt | tr -d ' '; printf 'b\\na\\n' | /usr/bin/sort",
        "3\na\nb\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A builtin that shadows a utility implements a subset of it; every
    // other invocation is the utility's.
    shadowing_builtins_hand_over_unimplemented_options: Case::native(
        "printf '10\\n9\\n' | sort -n; cat -n lines.txt | head -n 1 | tr -d ' '",
        "9\n10\n1\tfirst\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    listing_and_search_hand_over_unimplemented_options: Case::native(
        "ls -F; ls --sort=extension; grep -o x f",
        "utility ls -F\nutility ls --sort=extension\nutility grep -o x f\n",
        0,
    )
    .stubs(&[
        ("ls", "#!/bin/sh\necho \"utility ls $*\"\n"),
        ("grep", "#!/bin/sh\necho \"utility grep $*\"\n"),
    ])
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A value the builtin cannot take is the utility's too: `sleep 1d`
    // is GNU's, not an error.
    shadowing_builtins_hand_over_values_they_do_not_take: Case::native(
        "sleep 1d",
        "utility sleep 1d\n",
        0,
    )
    .stubs(&[("sleep", "#!/bin/sh\necho \"utility sleep $*\"\n")])
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    cat_reports_a_missing_file_and_continues: Case::native(
        "cat nope a.txt 2>/dev/null; emit --stdout \"rc=$?\"",
        "alpha\nrc=1\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // `read` is the utility: it assigns `$IFS` fields and prints nothing.
    read_assigns_fields_and_prints_nothing: Case::native(
        "read a b <<EOF\nfirst second third\nEOF\nemit --stdout \"$a|$b\"",
        "first|second third\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A background statement runs natively, and `wait` reports its status.
    background_runs_natively: Case::native(
        "let n = 4; sh -c \"exit $n\" & wait $!; emit --stdout \"rc=$?\"",
        "rc=4\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A leading `+` starts a word, as a leading `-` does: `date +%Y`.
    plus_word_is_an_argument: Case::native(
        "argvdump +%Y +\"x y\" +x",
        "argc=3\narg[0]=\"+%Y\"\narg[1]=\"+x y\"\narg[2]=\"+x\"\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    list_is_one_value: Case::native(
        "let l = [1, 2]; argvdump $l",
        "argc=1\narg[0]=\"1\\n2\"\n",
        0,
    );
    bare_true_is_a_value: Case::native("true | cat", "true\n", 0);
    bare_false_is_a_value: Case::native("false | cat", "false\n", 0);
    plain_word: Case::native("argvdump abc", "argc=1\narg[0]=\"abc\"\n", 0);
    double_quoted_parameter: Case::native("argvdump \"$FOO\"", "argc=1\narg[0]=\"hello\"\n", 0);
    single_quoted_text_is_literal:
        Case::native("argvdump '$HOME'", "argc=1\narg[0]=\"$HOME\"\n", 0);
    single_quoted_glob_is_literal: Case::native("argvdump '*.rs'", "argc=1\narg[0]=\"*.rs\"\n", 0);
    double_quoted_glob_is_literal:
        Case::native("argvdump \"*.rs\"", "argc=1\narg[0]=\"*.rs\"\n", 0);
    double_quoted_escaped_quote: Case::native(
        r#"argvdump "say \"hi\"""#,
        "argc=1\narg[0]=\"say \\\"hi\\\"\"\n",
        0,
    );
    double_quoted_escaped_backslash:
        Case::native(r#"argvdump "a\\b""#, "argc=1\narg[0]=\"a\\\\b\"\n", 0);
    double_quoted_escaped_dollar: Case::native(r#"argvdump "a\$b""#, "argc=1\narg[0]=\"a$b\"\n", 0);
    double_quoted_escaped_braces:
        Case::native(r#"argvdump "a\{b\}c""#, "argc=1\narg[0]=\"a{b}c\"\n", 0);
    double_quoted_preserves_backslash_n:
        Case::native(r#"argvdump "a\nb""#, "argc=1\narg[0]=\"a\\\\nb\"\n", 0);
    double_quoted_preserves_backslash_t:
        Case::native(r#"argvdump "a\tb""#, "argc=1\narg[0]=\"a\\\\tb\"\n", 0);
    double_quoted_line_continuation:
        Case::native("argvdump \"a\\\nb\"", "argc=1\narg[0]=\"ab\"\n", 0);
    // An escape is the other way to make a metacharacter literal. Native
    // keeps the backslash in the value — its documented unknown-escape rule
    // (`docs/LANGUAGE.md`, "backslash escapes in words"), so unquoted regexes
    // survive intact. This pins that `\*.rs` is *not* expanded, and records
    // the text divergence from POSIX's `*.rs` as deliberate.
    escaped_glob_is_not_expanded:
        Case::native("argvdump \\*.rs", "argc=1\narg[0]=\"\\\\*.rs\"\n", 0);
    // A mixed word: the quoted `*` is data while the trailing `*.rs` is a
    // pattern. A per-word "was this quoted" flag cannot express this, which
    // is why provenance is per fragment.
    mixed_quoted_and_active_glob:
        Case::native("argvdump foo'*'*.rs", "argc=1\narg[0]=\"foo**.rs\"\n", 0);
    // ...and the mirror image, where the quoted part is the tail.
    active_glob_with_quoted_tail:
        Case::native("argvdump \"foo\"*'.rs'", "argc=1\narg[0]=\"foo*.rs\"\n", 0);
    // Quoting protects against more than globbing: nothing inside a quoted
    // fragment is structural syntax.
    quoted_list_syntax_is_literal:
        Case::native("argvdump \"[a,b]\"", "argc=1\narg[0]=\"[a,b]\"\n", 0);
    quoted_operators_are_literal:
        Case::native("argvdump 'a;b|c>d'", "argc=1\narg[0]=\"a;b|c>d\"\n", 0);
    // Quoted braces are not brace syntax, and a quoted tilde does not expand.
    quoted_braces_are_literal: Case::native("argvdump '{a,b}'", "argc=1\narg[0]=\"{a,b}\"\n", 0);
    quoted_tilde_is_literal: Case::native("argvdump '~'", "argc=1\narg[0]=\"~\"\n", 0);
    // A command's own bytes must reach the terminal unaltered, even when they
    // happen to be JSON. fsh used to decode them and re-encode them in its
    // tagged representation here; that is only correct when a downstream
    // stage consumes a value.
    json_stdout_is_reencoded:
        Case::native("emit --stdout '{\"a\":1}'", "{\"a\":1}\n", 0).engines(&[Engine::Native]);
    // External stdout is preserved byte-for-byte at the terminal boundary.
    // Decoding it into a typed value is only for a downstream consumer, so
    // these must all come back exactly as the command wrote them.
    json_array_stdout_survives:
        Case::native("emit --stdout '[1,2]'", "[1,2]\n", 0).engines(&[Engine::Native]);
    json_nested_stdout_survives: Case::native(
        "emit --stdout '{\"a\":{\"b\":2}}'",
        "{\"a\":{\"b\":2}}\n",
        0,
    )
    .engines(&[Engine::Native]);
    plain_stdout_survives:
        Case::native("emit --stdout hello", "hello\n", 0).engines(&[Engine::Native]);
    // Quoting protects more than globbing: a quoted word is scanned for no
    // structural syntax at all, so a `[...]` list or a `;`/`|` inside
    // quotes stays one literal argument.
    quoted_bracket_list_stays_literal:
        Case::native("emit --stdout '{\"a\":[1,2]}'", "{\"a\":[1,2]}\n", 0)
            .engines(&[Engine::Native, Engine::Auto]);
    // ...but a downstream stage does get a value, which is the whole point of
    // a typed pipeline. `@json` renders a decoded Map as `{\"a\":5}`; had the
    // bytes merely passed through as a string it would be a quoted JSON string.
    downstream_stage_receives_typed_value:
        Case::native("emit --stdout '{\"a\":5}' | @json", "{\"a\":5}\n", 0)
            .engines(&[Engine::Native]);
}
