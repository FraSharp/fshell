// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native control flow observed through the shell: conditionals as values,
//! loops and their control transfers, functions (parameters, frames, arity,
//! declared types, `return` and `exit`), `match`, `try`/`catch`, statement
//! short-circuiting and exit handlers.
//!
//! No reference shell models these constructs, so every expectation is
//! literal. Each case also runs in auto mode and requires the router to choose
//! the native engine, so native syntax can never pass by being misrouted.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

const NATIVE_AND_AUTO: &[Engine] = &[Engine::Native, Engine::Auto];

/// A native case run natively and in auto mode, which must route it natively.
const fn native(script: &'static str, stdout: &'static str, exit: i32) -> Case {
    Case::native(script, stdout, exit)
        .engines(NATIVE_AND_AUTO)
        .expect_engine(Engine::Native)
}

compatibility_cases! {
    // `if` is an expression: the taken branch's last value is the result, and
    // a false condition without `else` yields null, which prints as nothing.
    if_yields_the_taken_branch_value: native(
        "let x = 10; let big = if x > 5 { \"big\" } else { \"small\" }; \
         let none = if false { 1 }; echo \"{big}[{none}]\"",
        "big[]\n",
        0,
    );
    else_if_chains_take_the_first_true_condition: native(
        "let r = if false { 1 } else if true { 2 } else { 3 }; echo $r",
        "2\n",
        0,
    );
    while_repeats_until_its_condition_is_false: native(
        "let i = 0; while $i < 3 { i = $i + 1 }; echo $i",
        "3\n",
        0,
    );
    // `continue` skips the rest of one iteration, `break` leaves the loop.
    continue_and_break_steer_a_while_loop: native(
        "let i = 0; while true { i += 1; if $i == 2 { continue }; if $i > 3 { break }; echo $i }",
        "1\n3\n",
        0,
    );
    continue_and_break_steer_a_for_loop: native(
        "for i in [1, 2, 3, 4] { if $i == 2 { continue }; if $i == 4 { break }; echo $i }",
        "1\n3\n",
        0,
    );
    // Brace expansion supplies the iteration values: a range of integers
    // that arithmetic accepts, and a list of words.
    for_iterates_brace_ranges_and_lists: native(
        "let sum = 0; for i in {1..5} { sum = $sum + $i }; \
         let joined = \"\"; for s in {a,b,c} { joined = $joined + $s }; echo $sum $joined",
        "15 abc\n",
        0,
    );
    // Parameters are bound in the call's frame, visible to nested loops and
    // pipeline stages, and a parameter updated inside a loop keeps the update.
    parameters_bind_the_arguments: native(
        "fn greet(name) { let r = \"Hello, \" + name; echo $r }; greet World",
        "Hello, World\n",
        0,
    );
    parameters_are_visible_inside_a_loop_body: native(
        "fn f(x) { for i in [1, 2] { echo $x } }; f 7",
        "7\n7\n",
        0,
    );
    parameter_updates_inside_a_loop_persist_in_the_frame: native(
        "fn f(n) { for i in [1, 2] { n = n + 1 }; echo $n }; f 10",
        "12\n",
        0,
    );
    parameters_are_visible_inside_a_pipeline_stage: native(
        "fn f(th) { echo x | filter th == 5 | count }; f 5; f 4",
        "1\n0\n",
        0,
    );
    // `return` leaves the function from any depth of `if` or loop nesting.
    return_leaves_from_either_branch_and_nested_conditionals: native(
        "fn classify(x) { if x > 0 { return \"pos\" } else { return \"nonpos\" } }\n\
         fn size(x) { if x > 0 { if x > 10 { return \"big\" }; return \"small\" }; return \"neg\" }\n\
         let a = classify 5; let b = classify -5\n\
         let c = size 20; let d = size 3; let e = size -1\n\
         echo $a $b $c $d $e",
        "pos nonpos big small neg\n",
        0,
    );
    return_inside_a_loop_leaves_the_function: native(
        "fn first_above(n) { for i in [1, 2, 3, 4] { if $i > n { return $i } }; return 0 }; \
         let r = first_above 2; echo $r",
        "3\n",
        0,
    );
    // A function body runs every statement in order; a trailing `return`
    // does not hide the output that came before it.
    a_function_body_runs_each_command_in_order: native(
        "fn lines() {\n    echo first\n    echo second\n}\nlines",
        "first\nsecond\n",
        0,
    );
    output_before_a_return_is_kept: native(
        "fn lines() {\n    echo first\n    echo second\n    return 0\n}\nlines",
        "first\nsecond\n",
        0,
    );
    // A call used as a value is the `return` value, computed from the
    // parameters.
    a_call_as_a_value_is_the_returned_value: native(
        "fn volume(width, height, depth) {\n    let base = ($width * $height)\n    let vol = ($base * $depth)\n    return $vol\n}\n\
         let a = volume 3 4 5; let b = volume 10 2 3; echo $a $b",
        "60 60\n",
        0,
    );
    // A control transfer inside an `if` used as a value leaves the enclosing
    // function, loop or shell instead of being dropped.
    return_inside_a_value_if_leaves_the_function: native(
        "fn g() {\n    let x = if true { return 7 } else { 2 }\n    return 0\n}\nlet r = g; echo $r",
        "7\n",
        0,
    );
    return_inside_a_nested_value_expression_leaves_the_function: native(
        "fn g() {\n    let x = 1 + (if true { return 41 } else { 2 })\n    return 0\n}\nlet r = g; echo $r",
        "41\n",
        0,
    );
    break_inside_a_value_if_leaves_the_loop: native(
        "let total = 0\nfor i in [1, 2, 3] {\n    let ignored = if $i == 2 { break } else { 0 }\n    total = ($total + $i)\n}\necho $total",
        "1\n",
        0,
    );
    exit_inside_a_value_if_leaves_the_shell: native(
        "let x = if true { exit 9 } else { 2 }\necho after",
        "",
        9,
    );
    // A `let` in a loop body reads a string transformed by a modifier.
    for_applies_a_case_modifier_to_each_item: native(
        "let collected = \"\"\nfor item in [\"alpha\", \"beta\", \"gamma\"] {\n    let upper = ${item:u}\n    collected = ($collected + $upper)\n}\necho $collected",
        "ALPHABETAGAMMA\n",
        0,
    );
    // `local` shadows a global for the call only; neither the shadow nor a
    // new local survives the call.
    locals_shadow_globals_without_leaking: native(
        "let x = 10; fn t() { local x = 99; local y = 42; x += 1; return $x }; \
         let r = t; echo $x $r; try { echo $y } catch |e| { echo y-unbound }",
        "10 100\ny-unbound\n",
        0,
    );
    // Arity is exact: a missing or extra argument is a failure before the
    // body runs, never a silent null or a dropped word.
    too_few_arguments_fail_before_the_body_runs: native(
        "fn add(a, b) { echo body }; add 1; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    too_many_arguments_fail_before_the_body_runs: native(
        "fn add(a, b) { echo body }; add 1 2 3; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    // A declared parameter type is checked on entry, primitive or structural.
    parameter_types_admit_matching_arguments: native(
        "fn port(p: Int) { echo $p }; fn file(f: {name: String, size: Int}) { echo $f.name }; \
         port 42; file {name: \"a.txt\", size: 100}",
        "42\na.txt\n",
        0,
    );
    primitive_parameter_type_rejects_another_type: native(
        "fn port(p: Int) { echo body }; port \"hello\"; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    structural_parameter_type_rejects_a_missing_field: native(
        "fn file(f: {name: String, size: Int}) { echo body }; file {name: \"a.txt\"}; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    // A declared return type is checked on the value the call produces; the
    // body's effects have already happened.
    return_type_admits_a_matching_value: native(
        "fn f() -> String { return \"hi\" }; let v = f; echo $v",
        "hi\n",
        0,
    );
    return_type_rejects_a_mismatched_value: native(
        "fn f() -> String { echo body; return 42 }; f; echo after",
        "body\n",
        1,
    )
    .expect_diagnostic();
    // `exit` inside a function leaves the shell, not just the call.
    exit_inside_a_function_ends_the_script: native(
        "fn die() { exit 7 }; echo before; die; echo after",
        "before\n",
        7,
    );
    // `match` takes the first arm whose pattern fits: `_` fits anything,
    // literals compare by value, a map pattern needs exactly its fields
    // unless `..` admits the rest.
    match_selects_by_literal_and_wildcard: native(
        "match 42 { 41 => { echo no }, 42 => { echo int }, _ => { echo other } }\n\
         match \"hello\" { \"hello\" => { echo str }, _ => { echo other } }\n\
         match 7 { _ => { echo wild } }",
        "int\nstr\nwild\n",
        0,
    );
    match_map_patterns_are_exact_unless_they_admit_the_rest: native(
        "let m = {name: \"test\", size: 100}\n\
         match {name: \"test\"} { {name: \"test\"} => { echo exact }, _ => { echo other } }\n\
         match $m { {name: \"test\"} => { echo exact }, _ => { echo extra-fields } }\n\
         match $m { {name: \"test\", ..} => { echo rest } }",
        "exact\nextra-fields\nrest\n",
        0,
    );
    // An arm body is a block: a `let` of an existing name in it updates that
    // name for the code after the `match`.
    match_arms_update_the_enclosing_binding: native(
        "let desc = \"\"\nlet code = 404\n\
         match $code { 200 => { let desc = \"OK\" }, 404 => { let desc = \"Not Found\" }, _ => { let desc = \"Unknown\" } }\n\
         echo $desc",
        "Not Found\n",
        0,
    );
    match_without_a_fitting_arm_is_a_failure: native(
        "match 42 { 99 => { echo no } }; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    // The catch binding is the structured diagnostic of the failure.
    catch_binds_the_structured_failure: native(
        "try { let r = 1 / 0 } catch |e| { echo $e.code $e.name $e.category }",
        "FSH-MATH-001 DivisionByZero arithmetic\n",
        0,
    );
    // Statement chains decide on status: the right side of `&&` runs only
    // after success, the right side of `||` only after failure.
    and_or_statements_run_their_right_side_only_when_selected: native(
        "false && let x = 1; true && let y = 2; true || let z = 3; false || let w = 4\n\
         echo $y $w\n\
         try { echo $x } catch |e| { echo x-unbound }\n\
         try { echo $z } catch |e| { echo z-unbound }",
        "2 4\nx-unbound\nz-unbound\n",
        0,
    );
    // A hard error is not a status: `||` does not recover it, and the script
    // stops. Auto mode reads `1 / 0` as a command line, so this is native only.
    or_does_not_recover_a_hard_error: Case::native(
        "1 / 0 || echo recovered; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    // An exit handler may name a function as well as hold a block.
    exit_handler_runs_a_named_function: native(
        "fn cleanup() { echo done }; on exit cleanup; echo body",
        "body\ndone\n",
        0,
    );
    // With `errexit` a statement whose status is failure ends the script, a
    // false comparison included.
    errexit_ends_the_script_at_a_false_comparison:
        native("setopt errexit; 1 == 2; echo after", "", 1);
}
