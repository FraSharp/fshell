// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Parsing → word representation → expansion → argv, on the POSIX frontend.
//!
//! The foundational boundary: if these semantics are wrong, everything above
//! them is wrong in the same way. `argvdump` isolates expansion from the
//! behaviour of any real utility.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // --- quoting forms -------------------------------------------------
    unquoted_literal: Case::posix_only("argvdump abc");
    single_quoted_literal: Case::posix_only("argvdump 'abc'");
    double_quoted_literal: Case::posix_only("argvdump \"abc\"");
    single_quoted_parameter_is_literal: Case::posix_only("argvdump '$HOME'");
    double_quoted_parameter_expands: Case::posix_only("argvdump \"$HOME\"");
    backslash_escaped_space: Case::posix_only(r"argvdump a\ b");
    single_quotes_contain_double: Case::posix_only("argvdump 'say \"hi\"'");
    double_quotes_contain_single: Case::posix_only("argvdump \"it's\"");
    double_quote_escaped_quote: Case::posix_only(r#"argvdump "say \"hi\"""#);
    double_quote_escaped_backslash: Case::posix_only(r#"argvdump "a\\b""#);
    double_quote_escaped_dollar: Case::posix_only(r#"argvdump "a\$b""#);
    double_quote_preserves_backslash_n: Case::posix_only(r#"argvdump "a\nb""#);
    double_quote_preserves_backslash_t: Case::posix_only(r#"argvdump "a\tb""#);
    double_quote_line_continuation: Case::posix_only("argvdump \"a\\\nb\"");
    // --- globbing and quote context ------------------------------------
    // Quoting must suppress pathname expansion: this is the invariant the
    // whole word model rests on.
    single_quoted_glob_is_literal: Case::posix_only("argvdump '*.rs'");
    double_quoted_glob_is_literal: Case::posix_only("argvdump \"*.rs\"");
    unquoted_glob_expands: Case::posix_only("argvdump *.rs");
    quoted_parameter_then_glob: Case::posix_only("argvdump \"$PWD\"/*.rs");
    glob_with_quoted_tail: Case::posix_only("argvdump a'*'.txt");
    no_match_glob_passes_through: Case::posix_only("argvdump nomatch-*.zz");
    // Bracket expressions include POSIX character classes, and a pattern
    // ending in `/` names directories and keeps the separator.
    // With no terminal on a standard stream, `COLUMNS` and `LINES` stay unset.
    window_size_is_unset_without_a_terminal:
        Case::posix("echo \"[${COLUMNS-unset}][${LINES-unset}]\"").expect_engine(Engine::Posix);
    character_class_glob: Case::posix("echo [[:alpha:]].txt")
        .tree(&[("a.txt", ""), ("b.txt", ""), ("1.txt", "")])
        .expect_engine(Engine::Posix);
    trailing_slash_glob: Case::posix("echo d*/")
        .tree(&[("d1/x", ""), ("d2/y", "")])
        .expect_engine(Engine::Posix);
    // --- mixed quoted / unquoted words ---------------------------------
    mixed_quoting_concatenates: Case::posix_only("BAR='a b'; argvdump foo\"$BAR\"baz");
    mixed_quoted_literal_adjacent: Case::posix_only("argvdump \"a\"\"b\"");
    // --- empty arguments ----------------------------------------------
    empty_quoted_parameter_preserved: Case::posix_only("argvdump \"$EMPTY\"");
    empty_unquoted_parameter_removed: Case::posix_only("argvdump $EMPTY");
    empty_literal_quoted_preserved: Case::posix_only("argvdump \"\"");
    // --- command substitution ------------------------------------------
    quoted_command_substitution_single_field: Case::posix_only("argvdump \"$(printf 'a b')\"");
    unquoted_command_substitution_splits: Case::posix_only("argvdump $(printf 'a b')");
    // --- arithmetic and tilde ------------------------------------------
    backquote_inside_double_quotes: Case::posix_only("argvdump \"a `printf b` c\"");
    arithmetic_expands_substitutions_first:
        Case::posix_only("X=2; argvdump $(( $(printf 3) + $X * `printf 4` ))");
    arithmetic_expansion: Case::posix_only("argvdump $((1 + 2))");
    // `&&`, `||` and `? :` evaluate only the operands that decide the result.
    arithmetic_logic_short_circuits: Case::posix_only(
        "x=0 y=0; argvdump $((1 || (x+=1))) $((0 && (y+=1))) $((1 ? x : (y+=5))) $x $y",
    );
    arithmetic_short_circuit_skips_a_failing_operand: Case::posix_only("argvdump $((1 || 1 / 0))");
    tilde_expands_to_home: Case::posix_only("argvdump ~");
    tilde_user_resolves: Case::posix_only("argvdump ~root");
    // --- field splitting ------------------------------------------------
    // Variables are assigned inside the script so these cases exercise
    // splitting rather than the separate inherited-environment defect.
    unquoted_parameter_splits: Case::posix_only("BAR='a b'; argvdump $BAR");
    quoted_parameter_does_not_split: Case::posix_only("BAR='a b'; argvdump \"$BAR\"");
    ifs_colon_splits: Case::posix_only("IFS=:; COLON='one:two:three'; argvdump $COLON");
    mixed_quoted_prefix_still_splits: Case::posix_only("BAR='a b'; argvdump \"x\"$BAR");
    mixed_quoted_suffix_still_splits: Case::posix_only("BAR='a b'; argvdump $BAR\"x\"");
    // --- the inherited environment ---------------------------------------
    // A variable inherited from the process environment is readable, exactly
    // as it is in a POSIX shell; a variable fsh never learned about stays
    // unset. See `docs/POSIX-COMPATIBILITY-BASELINE.md` for the history.
    inherited_environment_is_visible: Case::posix_only("argvdump \"$FOO\"");
    inherited_environment_visible_unquoted: Case::posix_only("argvdump $FOO");
    // The `${…}` modifier forms resolve through the same lookup, so they must
    // see inherited variables too.
    inherited_environment_default_modifier: Case::posix_only("argvdump \"${FOO:-fallback}\"");
    unset_environment_default_modifier:
        Case::posix_only("argvdump \"${NOT_SET_ANYWHERE:-fallback}\"");
    // `unset` must actually hide it, or the fallback would be un-unsettable.
    unset_hides_inherited_environment: Case::posix_only("unset FOO; argvdump \"${FOO:-gone}\"");
    inherited_environment_assignment_modifier:
        Case::posix_only("argvdump \"${INHERITED_DEFAULT:=assigned}\" \"${INHERITED_DEFAULT}\"");
    // Arithmetic expansion resolves names through its own path.
    arithmetic_sees_inherited_environment: Case::posix_only("argvdump \"$((NUMBER + 1))\"");
    // --- special parameters ---------------------------------------------
    at_quoted_yields_separate_fields: Case::posix_only("set -- a b; argvdump \"$@\"");
    star_quoted_single_field: Case::posix_only("set -- a b; argvdump \"$*\"");
    star_unquoted_splits: Case::posix_only("set -- a b; argvdump $*");
    hash_counts_positionals: Case::posix_only("set -- a b; argvdump \"$#\"");
    at_embedded_in_word_yields_per_field: Case::posix_only("set -- a b; argvdump \"pre$@post\"");
    // --- `name=value` as an ordinary argument ---------------------------
    // POSIX treats `name=value` as an assignment only *before* the command
    // word; after it the word is an ordinary argument whose shape is
    // irrelevant. Position comes from the parsed structure, not from spelling.
    assignment_looking_argument_kept: Case::posix_only("argvdump n=1");
    assignment_looking_arguments_kept: Case::posix_only("argvdump a=b c=d");
    long_flag_with_equals_kept: Case::posix_only("argvdump --include=*.rs");
    printf_format_argument_with_equals: Case::posix_only("printf '<%s>\\n' x=1");
    // The argument is still a word: it expands, splits and globs normally.
    assignment_looking_argument_expands: Case::posix_only("BAR='a b'; argvdump x=$BAR");
    assignment_looking_argument_expands_quoted: Case::posix_only("BAR='a b'; argvdump x=\"$BAR\"");
    // A `name=value` argument holding a glob must not be swallowed either.
    assignment_looking_argument_globs: Case::posix_only("argvdump f=*.rs");
    // --- temporary assignments before the command word still work -------
    temporary_assignment_visible_to_child: Case::posix_only("TMPV=bar argvdump \"$TMPV\"");
    // A genuine prefix assignment does reach the child's environment, even
    // though it is invisible to that same command's word expansion.
    prefix_assignment_reaches_child_environment:
        Case::posix_only("TMPV=bar /usr/bin/printenv TMPV");
    // Only exported variables reach a child, each with its current value.
    unexported_variable_stays_out_of_child_environment:
        Case::posix("NOTEXP=x; /usr/bin/printenv NOTEXP; emit --stdout \"rc=$?\"")
            .expect_engine(Engine::Posix);
    exported_variable_reassignment_reaches_child:
        Case::posix("export EXPV=1; EXPV=2; /usr/bin/printenv EXPV").expect_engine(Engine::Posix);
    // `export NAME` marks the name; it creates no value and no environment
    // entry until the name is assigned.
    export_without_value_creates_no_entry:
        Case::posix("export MARKED; /usr/bin/printenv MARKED; emit --stdout \"rc=$?\"")
            .expect_engine(Engine::Posix);
    export_without_value_applies_to_a_later_assignment:
        Case::posix("export MARKED; MARKED=bar; /usr/bin/printenv MARKED")
            .expect_engine(Engine::Posix);
    temporary_assignment_is_undone_in_the_environment:
        Case::posix_only("export TMPE=1; TMPE=2 /usr/bin/printenv TMPE; /usr/bin/printenv TMPE");
    suffix_assignment_does_not_set_variable:
        Case::posix_only("argvdump n=1 > /dev/null; argvdump \"${n:-unset}\"");
    // --- pathname expansion and parameter errors -----------------------
    // `set -f` leaves a pattern as text, and `set +f` restores expansion, which
    // still skips a hidden file.
    noglob_disables_pathname_expansion: Case::posix(
        r##": > a.txt
: > b.txt
: > .hidden.txt
set -f
printf '<%s>\n' *.txt
set +f
printf '<%s>\n' *.txt"##,
    )
    .exact_stderr();
    // `${name?word}` fails only for an unset name; `:?` fails for an empty one
    // too. The references disagree on the status of the failing shell, so the
    // failure runs in a subshell and only that it failed is observed.
    question_accepts_an_empty_value: Case::posix(
        r##"EMPTY=
: "${EMPTY?must-not-fail}"
printf 'ran\n'"##,
    )
    .exact_stderr();
    question_fails_the_expansion: Case::posix(
        r##"( : "${UNSET_NAME?missing}"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'
( : "${UNSET_NAME:?missing}"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'
EMPTY=
( : "${EMPTY:?missing}"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    );
    // The references disagree on the status a shell leaves with after a bad
    // substitution (bash 127 under `-c`, dash 2), so the expectation is
    // literal: the expansion fails the run with status 1.
    bad_substitution_without_a_parameter:
        Case::native("echo ${}", "", 1)
            .engines(&[Engine::Posix, Engine::Native, Engine::Auto])
            .expect_engine(Engine::Posix)
            .expect_diagnostic();
    bad_substitution_with_a_name_it_cannot_read:
        Case::native("echo ${x!y}", "", 1)
            .engines(&[Engine::Posix, Engine::Native, Engine::Auto])
            .expect_engine(Engine::Posix)
            .expect_diagnostic();
    bad_substitution_with_an_unclosed_subscript:
        Case::native("echo ${x[1}", "", 1)
            .engines(&[Engine::Posix, Engine::Native, Engine::Auto])
            .expect_engine(Engine::Posix)
            .expect_diagnostic();
    // The failing expansion ends the shell it is in, so the command after it
    // never runs; the references agree once the status is not observed.
    bad_substitution_ends_the_shell: Case::posix(
        r##"( echo before; echo ${}; echo after ) 2>/dev/null
printf 'ended\n'"##,
    )
    .expect_engine(Engine::Posix);
    // `${!}` is the special parameter brush's POSIX word grammar leaves as
    // text, and must expand like `$!` rather than be refused.
    braced_last_background_pid: Case::posix("echo \"[${!}][${!:-fallback}]\"")
        .expect_engine(Engine::Posix);
    // --- arithmetic ------------------------------------------------------
    // Division and remainder truncate toward zero.
    arithmetic_precedence_and_grouping: Case::posix(
        r##"printf '%s %s %s %s\n' "$(( 2 + 3 * 4 ))" "$(( (2 + 3) * 4 ))" "$(( 100 / 3 ))" "$(( 100 % 3 ))"
printf '%s %s\n' "$(( -7 / 2 ))" "$(( -7 % 3 ))""##,
    )
    .exact_stderr();
    arithmetic_bitwise_and_shifts: Case::posix(
        r##"printf '%s %s %s %s %s %s\n' "$(( 1 << 8 ))" "$(( 256 >> 4 ))" "$(( 0xFF & 0x0F ))" "$(( 0xF0 | 0x0F ))" "$(( 0xFF ^ 0x0F ))" "$(( ~0 ))""##,
    )
    .exact_stderr();
    arithmetic_conditional_and_compound_assignment: Case::posix(
        r##"x=10
printf '%s %s\n' "$(( 1 ? 42 : 99 ))" "$(( 0 ? 42 : 99 ))"
printf '%s %s\n' "$(( x += 5 ))" "$x"
printf '%s %s %s\n' "$(( x -= 3 ))" "$(( x *= 2 ))" "$x""##,
    )
    .exact_stderr();
    arithmetic_hex_and_octal_constants: Case::posix(
        r##"printf '%s %s\n' "$(( 0x2A ))" "$(( 052 ))""##,
    )
    .exact_stderr();
    arithmetic_chained_ternary_assignment: Case::posix(
        r##"X=15
Y=30
RESULT=$(( Z = (X * 2 == Y) ? Y + 10 : 0 ))
printf '%s %s\n' "$RESULT" "$Z""##,
    )
    .exact_stderr();
    // `base#digits` and `**` are bash's: dash rejects both.
    arithmetic_radix_and_power: Case::posix(
        r##"printf '%s %s\n' "$(( 2#101010 ))" "$(( 2 ** 10 ))""##,
    )
    .bash_posix_only()
    .exact_stderr();
    // A failing expansion ends the command list it is in; the subshell contains it
    // because the references disagree on the status of the failing shell.
    arithmetic_division_by_zero_fails_the_expansion: Case::posix(
        r##"( printf '%s\n' "$((10 / 0))"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'
( printf '%s\n' "$((10 % 0))"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    );
    // A variable's text is evaluated as an expression, and an error in it is an
    // error, not zero.
    arithmetic_error_in_a_variables_expression_is_not_zero: Case::posix(
        r##"EXPR='10 / 0'
( printf '%s\n' "$((EXPR + 1))"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    )
    .bash_posix_only();
    arithmetic_evaluates_a_variables_expression: Case::posix(
        r##"EXPR='3 * 4'
printf '%s\n' "$((EXPR + 1))""##,
    )
    .bash_posix_only()
    .exact_stderr();
    // POSIX leaves an out-of-range octal constant open and the references
    // disagree; fsh refuses it rather than wrapping silently.
    arithmetic_out_of_range_octal_is_an_error: Case::native(
        r##"printf '%s\n' "$((077777777777777777777777))"
echo after"##,
        "",
        1,
    )
    .engines(&[Engine::Posix])
    .expect_diagnostic();
    // --- substitution forms ----------------------------------------------
    command_substitutions_nest_in_both_syntaxes: Case::posix(
        r##"echo $(echo $(echo deeply $(echo nested)))
echo `echo hello `"##,
    )
    .exact_stderr();
    // `${name:offset:length}` is bash's; offset and length are arithmetic and a
    // negative length counts back from the end.
    substrings_take_arithmetic_offsets_and_negative_lengths: Case::posix(
        r##"STR="abcdefghij"
echo ${STR:2:4} ${STR:5} ${STR:1+1:2} "${STR: -2}" ${STR:2:-1}"##,
    )
    .bash_posix_only()
    .exact_stderr();
    a_negative_length_over_the_positionals_is_an_error: Case::posix(
        r##"set -- a b c
( echo ${@:1:-1}; echo after ) 2>/dev/null
[ $? -ne 0 ] && echo failed"##,
    )
    .bash_posix_only();
}
