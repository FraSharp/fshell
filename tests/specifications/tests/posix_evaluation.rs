//! POSIX builtin-only execution and scoped argument state. No external jobs,
//! background processes or real subshell processes are launched by these cases.

use fshell_core::Val;
use fshell_engine::{EngineError, Env};
use fshell_posix::{EvalConfig, eval_source, eval_source_stream, parse_posix_script};
use std::collections::BTreeMap;
use std::future::Future;
use std::time::Duration;

fn environment() -> Env {
    let env = Env::for_command();
    env.options.write().errexit = false;
    env.options.write().nounset = false;
    env.vars.write().remove("env");
    env
}

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("POSIX evaluation deadline")
}

async fn capture(
    source: &str,
    env: &Env,
    cfg: &EvalConfig,
) -> Result<(i32, Option<Vec<u8>>), EngineError> {
    let parsed = parse_posix_script(source).expect("valid POSIX fixture");
    bounded(eval_source_stream(&parsed, env, cfg, true)).await
}

fn assert_capture(actual: (i32, Option<Vec<u8>>), code: i32, bytes: &[u8]) {
    assert_eq!(actual, (code, Some(bytes.to_vec())));
}

fn seed_arguments(env: &Env) {
    let mut vars = env.vars.write();
    vars.insert(
        "@".into(),
        Val::List(vec![Val::Int(7), Val::String("parent argument".into())]),
    );
    vars.insert("#".into(), Val::Int(2));
    vars.insert("1".into(), Val::Int(7));
    vars.insert("2".into(), Val::String("parent argument".into()));
    vars.insert("0".into(), Val::String("caller script".into()));
}

fn argument_state(env: &Env) -> BTreeMap<String, Val> {
    env.vars
        .read()
        .iter()
        .filter(|(name, _)| {
            name.as_str() == "@"
                || name.as_str() == "#"
                || name.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

fn arguments(count: usize) -> EvalConfig {
    EvalConfig {
        positional: (1..=count).map(|index| format!("inner-{index}")).collect(),
        ..Default::default()
    }
}

#[tokio::test]
async fn captured_printf_preserves_nuls_newlines_carriage_returns_and_utf8() {
    let env = environment();
    assert_capture(
        capture("printf 'a\\000b\\n\\ré'", &env, &EvalConfig::default())
            .await
            .expect("printf"),
        0,
        "a\0b\n\ré".as_bytes(),
    );
    assert_eq!(env.exit_code(), 0);
}

#[tokio::test]
async fn and_or_lists_skip_unselected_commands_and_preserve_output_order() {
    let env = environment();
    let script =
        "false && skipped=yes; true || skipped=yes; false || printf first; true && printf second";
    assert_capture(
        capture(script, &env, &EvalConfig::default())
            .await
            .expect("status chains"),
        0,
        b"firstsecond",
    );
    assert!(!env.vars.read().contains_key("skipped"));
}

#[tokio::test]
async fn condition_failures_do_not_trigger_errexit_or_execute_unselected_branches() {
    let env = environment();
    let script = "set -e; if false; then wrong=yes; elif true; then printf selected; else wrong=yes; fi; printf after";
    assert_capture(
        capture(script, &env, &EvalConfig::default())
            .await
            .expect("conditional"),
        0,
        b"selectedafter",
    );
    assert!(!env.vars.read().contains_key("wrong"));
    assert!(env.options.read().errexit);
}

#[tokio::test]
async fn for_continue_skips_the_tail_and_break_stops_remaining_iterations() {
    let env = environment();
    let script = "for item in 1 2 3 4; do if [ \"$item\" = 2 ]; then continue; fi; if [ \"$item\" = 3 ]; then break; fi; printf '%s' \"$item\"; done; printf after";
    assert_capture(
        capture(script, &env, &EvalConfig::default())
            .await
            .expect("loop control"),
        0,
        b"1after",
    );
    assert_eq!(env.vars.read().get("item"), Some(&Val::String("3".into())));
}

#[tokio::test]
async fn implicit_for_uses_live_arguments_set_by_the_script() {
    let env = environment();
    assert_capture(
        capture(
            "set -- 'a b' '' c; for item; do printf '<%s>' \"$item\"; done",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("implicit positional loop"),
        0,
        b"<a b><><c>",
    );
}

#[tokio::test]
async fn implicit_for_snapshots_its_iteration_values_before_the_body_changes_arguments() {
    let env = environment();
    assert_capture(capture("set -- a b; for item; do set -- changed; printf '%s' \"$item\"; done; printf '<%s>' \"$1\"", &env, &EvalConfig::default()).await.expect("loop snapshot"), 0, b"ab<changed>");
}

#[tokio::test]
async fn function_called_without_arguments_does_not_inherit_caller_arguments() {
    let env = environment();
    seed_arguments(&env);
    let before = argument_state(&env);
    assert_capture(
        capture(
            "f() { printf '%s:<%s>' \"$#\" \"$1\"; }; f",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("zero-argument function"),
        0,
        b"0:<>",
    );
    assert_eq!(argument_state(&env), before);
}

#[tokio::test]
async fn nested_functions_restore_each_callers_arguments_after_return() {
    let env = environment();
    seed_arguments(&env);
    let before = argument_state(&env);
    let script = "inner() { inner_seen=$1; return 17; wrong=yes; }; outer() { inner nested; result=$?; outer_seen=$1; }; outer outer-argument";
    assert_capture(
        capture(script, &env, &EvalConfig::default())
            .await
            .expect("nested functions"),
        0,
        b"",
    );
    assert_eq!(
        env.vars.read().get("inner_seen"),
        Some(&Val::String("nested".into()))
    );
    assert_eq!(
        env.vars.read().get("outer_seen"),
        Some(&Val::String("outer-argument".into()))
    );
    assert_eq!(
        env.vars.read().get("result"),
        Some(&Val::String("17".into()))
    );
    assert!(!env.vars.read().contains_key("wrong"));
    assert_eq!(argument_state(&env), before);
}

#[tokio::test]
async fn explicit_stream_arguments_restore_typed_bindings_and_remove_all_extra_indices() {
    let env = environment();
    seed_arguments(&env);
    let before = argument_state(&env);
    assert_capture(
        capture("printf '%s:%s' \"$#\" \"${80}\"", &env, &arguments(80))
            .await
            .expect("scoped args"),
        0,
        b"80:inner-80",
    );
    assert_eq!(argument_state(&env), before);
}

#[tokio::test]
async fn explicit_stream_arguments_restore_absence_when_the_caller_had_no_parameters() {
    let env = environment();
    let before = argument_state(&env);
    assert_capture(
        capture(":", &env, &arguments(80))
            .await
            .expect("scope completion"),
        0,
        b"",
    );
    assert_eq!(argument_state(&env), before);
}

/// A required expansion that fails inside a command substitution fails the
/// command that uses it, so the script stops there; its message is a word,
/// expanded like any other.
#[tokio::test]
async fn a_required_expansion_failing_inside_a_substitution_stops_the_script() {
    let env = environment();
    env.vars
        .write()
        .insert("reason".into(), Val::String("nested required".into()));
    let parsed = parse_posix_script(r#"printf '%s\n' "$(echo ${missing:?$reason})"; after=ran"#)
        .expect("valid POSIX fixture");
    let error = bounded(eval_source(&parsed, &env, &EvalConfig::default()))
        .await
        .expect_err("the required parameter is unset");
    assert!(
        matches!(error, EngineError::ParameterExpansion { ref parameter, ref message, .. } if parameter == "missing" && message == "nested required"),
        "{error:?}"
    );
    assert!(!env.vars.read().contains_key("after"));
}

#[tokio::test]
async fn hard_expansion_error_restores_arguments_and_stops_later_effects() {
    let env = environment();
    seed_arguments(&env);
    let before = argument_state(&env);
    let error = capture(
        "before=yes; : \"${required:?must be supplied}\"; after=yes",
        &env,
        &arguments(80),
    )
    .await
    .expect_err("required parameter");
    assert!(
        matches!(error, EngineError::ParameterExpansion { ref parameter, ref message, span: None } if parameter == "required" && message == "must be supplied"),
        "{error:?}"
    );
    assert_eq!(argument_state(&env), before);
    assert_eq!(
        env.vars.read().get("before"),
        Some(&Val::String("yes".into()))
    );
    assert!(!env.vars.read().contains_key("after"));
}

#[tokio::test]
async fn cancellation_before_execution_restores_arguments_without_running_commands() {
    let env = environment();
    seed_arguments(&env);
    let before = argument_state(&env);
    env.request_shell_cancellation();
    assert!(matches!(
        capture("ran=yes", &env, &arguments(80)).await,
        Err(EngineError::Interrupted { span: None })
    ));
    assert_eq!(env.exit_code(), 130);
    assert_eq!(argument_state(&env), before);
    assert!(!env.vars.read().contains_key("ran"));
}

#[tokio::test]
async fn unscoped_execution_keeps_argument_changes_made_by_the_script() {
    let env = environment();
    seed_arguments(&env);
    assert_capture(
        capture(
            "set -- changed; printf '%s:%s' \"$#\" \"$1\"",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("persistent args"),
        0,
        b"1:changed",
    );
    assert_eq!(
        env.vars.read().get("@"),
        Some(&Val::List(vec![Val::String("changed".into())]))
    );
    assert_eq!(env.vars.read().get("#"), Some(&Val::Int(1)));
    assert!(!env.vars.read().contains_key("2"));
}

#[tokio::test]
async fn set_and_shift_remove_stale_numeric_bindings_beyond_sixty_four() {
    let env = environment();
    let script = format!(
        "set -- {}; shift 79; printf '%s:%s' \"$#\" \"$1\"",
        (1..=80)
            .map(|index| format!("arg-{index}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    assert_capture(
        capture(&script, &env, &EvalConfig::default())
            .await
            .expect("wide shift"),
        0,
        b"1:arg-80",
    );
    assert!(!env.vars.read().contains_key("80"));
    assert!(!env.vars.read().contains_key("2"));
    assert_capture(
        capture("set --", &env, &EvalConfig::default())
            .await
            .expect("clear args"),
        0,
        b"",
    );
    assert!(!env.vars.read().contains_key("1"));
}

#[tokio::test]
async fn whole_script_evaluation_restores_exact_argument_state_on_exit_and_error() {
    for script in ["exit 23", ": \"${required:?must be supplied}\""] {
        let env = environment();
        seed_arguments(&env);
        let before = argument_state(&env);
        let parsed = parse_posix_script(script).expect("script");
        let result = bounded(eval_source(&parsed, &env, &arguments(80))).await;
        if script == "exit 23" {
            assert_eq!(result.expect("script exit"), 23);
            assert_eq!(env.exit_code(), 23);
        } else {
            assert!(matches!(
                result,
                Err(EngineError::ParameterExpansion { .. })
            ));
        }
        assert_eq!(argument_state(&env), before);
    }
}

#[tokio::test]
async fn cancellation_of_a_running_loop_stops_its_tail_and_next_iteration() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let env = environment();
    seed_arguments(&env);
    let before = argument_state(&env);
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    // POSIX dispatches jobs through the production builtin registry. This
    // instrumented handler injects a real cancellation only after iteration 2
    // reaches that dispatch point; it does not implement the loop's stopping.
    let handler: fshell_engine::BuiltinHandler = Arc::new(move |_, _, env, _, _| {
        if observed.fetch_add(1, Ordering::SeqCst) == 1 {
            env.request_shell_cancellation();
        }
        Ok(())
    });
    env.register_builtin("jobs", handler);
    let result = capture("iteration=0; while true; do iteration=$((iteration+1)); jobs; iteration_tail=$iteration; done", &env, &arguments(80)).await;
    assert!(
        matches!(result, Err(EngineError::Interrupted { span: None })),
        "{result:?}"
    );
    assert_eq!(env.exit_code(), 130);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        env.vars.read().get("iteration"),
        Some(&Val::String("2".into()))
    );
    assert_eq!(
        env.vars.read().get("iteration_tail"),
        Some(&Val::String("1".into()))
    );
    assert_eq!(argument_state(&env), before);
}

#[tokio::test]
async fn indexed_array_assignments_and_expansions_keep_their_structure() {
    let env = environment();
    let (code, output) = capture(
        r#"a=(x "y z"); printf '[%s]' "${a[@]}"; printf '|%s' "${#a[@]}" "${a[1]}"; a+=(q); printf '|%s' "${a[@]}"; a[0]=z; printf '|%s' "${a[0]}""#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("array script");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "[x][y z]|2|y z|x|y z|q|z"
    );
    assert_eq!(
        env.vars.read().get("a"),
        Some(&Val::List(vec![
            Val::String("z".into()),
            Val::String("y z".into()),
            Val::String("q".into())
        ]))
    );
}

#[tokio::test]
async fn arithmetic_for_clause_runs_initializer_condition_updater_and_body() {
    let env = environment();
    let (code, output) = capture(
        r#"for ((i = 0; i < 4; i++)); do if [ "$i" = 1 ]; then continue; fi; if [ "$i" = 3 ]; then break; fi; printf '%s' "$i"; done; printf '|%s' "$i""#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("arithmetic for");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "02|3"
    );
}

#[tokio::test]
async fn extended_tests_match_patterns_regex_and_variable_presence() {
    let env = environment();
    let (code, output) = capture(
        r#"present=1
[[ foobar = foo* ]]; printf '%s' "$?"
[[ foobar != foo* ]]; printf '%s' "$?"
[[ "foobar" = "foo*" ]]; printf '%s' "$?"
[[ abc123 =~ ^[a-z]+[0-9]+$ ]]; printf '%s' "$?"
[[ abc123 =~ ([a-z]+)([0-9]+) ]]; printf '%s' "${BASH_REMATCH[1]}-${BASH_REMATCH[2]}"
[[ -v present ]]; printf '%s' "$?"
[[ -v absent_value ]]; printf '%s' "$?"
[[ 3 -gt 2 && 1 -eq 1 ]]; printf '%s' "$?"
[[ abc < abd ]]; printf '%s' "$?"
"#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("extended tests");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "0110abc-1230100"
    );
}

#[tokio::test]
async fn printf_and_echo_implement_their_bash_options() {
    let env = environment();
    let (code, output) = capture(
        r#"printf -v value '%s-%s' a b; printf '[%s]' "$value"
printf '%q' 'a b'; printf '|'
echo -e 'a\tb'; echo -E 'a\tb'; echo -n hi"#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("printf and echo");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "[a-b]a\\ b|a\tb\na\\tb\nhi"
    );
}

#[tokio::test]
async fn pipestatus_reports_each_stage_and_nullglob_changes_array_expansion() {
    let env = environment();
    let (code, output) = capture(
        r#"false | true; printf '%s%s' "${PIPESTATUS[0]}" "${PIPESTATUS[1]}"
shopt -s nullglob
items=(definitely-no-match-*.zzz)
printf '|%s' "${#items[@]}""#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("pipestatus and nullglob");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "10|0"
    );
}

#[tokio::test]
async fn mapfile_reads_lines_into_an_array() {
    let env = environment();
    let directory = tempfile::tempdir().expect("temp dir");
    let path = directory.path().join("lines.txt");
    std::fs::write(&path, "alpha\nbeta\n").expect("fixture");
    let script = format!(
        r#"mapfile -t lines < "{}"
printf '%s:%s:%s' "${{#lines[@]}}" "${{lines[0]}}" "${{lines[1]}}""#,
        path.display()
    );
    let (code, output) = capture(&script, &env, &EvalConfig::default())
        .await
        .expect("mapfile");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "2:alpha:beta"
    );
}

#[tokio::test]
async fn read_supports_char_limits_delimiters_and_arrays() {
    let env = environment();
    let (code, output) = capture(
        r#"read -n 2 first <<< "abcdef"; printf '%s' "$first"
read -a fields <<< "x y z"; printf '|%s:%s' "${#fields[@]}" "${fields[1]}"
read -r -d : third <<< "q:r"; printf '|%s' "$third""#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("read options");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "ab|3:y|q"
    );
}

#[tokio::test]
async fn declarations_support_arrays_integers_and_function_local_scope() {
    let env = environment();
    let (code, output) = capture(
        r#"declare -a a=(x "y z"); printf '%s:%s' "${#a[@]}" "${a[1]}"
declare -A m=([a]=1 [b]=2); printf '|%s%s' "${m[a]}" "${m[b]}"
declare -i n=1+2; printf '|%s' "$n"
f() { local x=1; printf '|%s' "$x"; }
f
printf '|%s' "${x-unset}""#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("declarations");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.expect("captured output")).expect("utf-8"),
        "2:y z|12|3|1|unset"
    );
}

#[tokio::test]
async fn readonly_rejects_reassignment() {
    let env = environment();
    let error = capture(
        "readonly value=1; value=2; printf '%s' unreachable",
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect_err("readonly assignment must fail");
    assert!(error.to_string().contains("readonly"), "{error}");
    assert!(env.posix_readonly.read().contains("value"));
}

#[tokio::test]
async fn let_quoted_type_flags_export_print_and_option_flags() {
    let env = environment();
    // `type -p` reports the first match along PATH, so /bin comes first:
    // some hosts also have /usr/bin/sh, and every host has /bin/sh.
    env.vars
        .write()
        .insert("PATH".into(), Val::String("/bin:/usr/bin".into()));
    let (code, output) = capture(
        r#"let "x = 1 + 2"; printf '%s' "$x"
type -t sh; type -p sh
export FOO=bar; export -p | grep "FOO="
printf '%s' "$-""#,
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("shell builtins");
    assert_eq!(code, 0);
    let output = String::from_utf8(output.expect("captured output")).expect("utf-8");
    assert!(
        output.starts_with("3file\n/bin/sh\nexport FOO='bar'\n"),
        "{output}"
    );
    assert!(
        !output.ends_with("i"),
        "non-interactive flags must not include i: {output}"
    );
}

#[tokio::test]
async fn break_and_continue_leave_as_many_enclosing_loops_as_they_name() {
    for (script, expected) in [
        (
            "for i in 1 2; do for j in a b; do break 2; done; printf no; done; printf end",
            &b"end"[..],
        ),
        (
            "for i in 1 2; do for j in a b; do continue 2; printf x; done; printf no; done; printf end",
            b"end",
        ),
        ("for i in 1 2 3; do break 5; done; printf ok", b"ok"),
        (
            "for i in 1 2; do while true; do break; done; printf $i; done",
            b"12",
        ),
    ] {
        let env = environment();
        assert_capture(
            capture(script, &env, &EvalConfig::default())
                .await
                .expect(script),
            0,
            expected,
        );
    }
}

#[tokio::test]
async fn break_acts_only_on_loops_of_its_own_function_body() {
    let env = environment();
    assert_capture(
        capture(
            "f() { break; }; for i in 1 2; do f; printf $i; done; break; printf after",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("break outside a loop"),
        0,
        b"12after",
    );
}

#[tokio::test]
async fn eval_text_controls_its_caller() {
    let env = environment();
    assert_capture(
        capture(
            "f() { eval 'return 3'; printf no; }; f; printf $?; for i in 1 2; do eval break; printf no; done; eval 'exit 4'; printf no",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("eval control flow"),
        4,
        b"3",
    );
}

#[tokio::test]
async fn export_stores_its_operands_without_expanding_them_again() {
    let env = environment();
    assert_capture(
        capture(
            "v='$(printf injected)'; export a=\"$v\" \"b=$v\"; printf '%s|%s' \"$a\" \"$b\"",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("export"),
        0,
        b"$(printf injected)|$(printf injected)",
    );
}

#[tokio::test]
async fn set_groups_flags_and_takes_the_first_operand_as_positional() {
    let env = environment();
    assert_capture(
        capture(
            "set -fC a 'b c'; printf '%s|%s|%s|' $# \"$2\" \"$-\"",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("set flags and operands"),
        0,
        b"2|b c|hBfC|",
    );
    assert!(env.options.read().noglob);
    assert!(env.options.read().noclobber);
}

#[tokio::test]
async fn set_rejects_an_unknown_flag_and_restores_with_plus_o() {
    let env = environment();
    let (code, output) = capture("set -Z", &env, &EvalConfig::default())
        .await
        .expect("set -Z");
    assert_eq!((code, output), (2, Some(Vec::new())));
    let (_, output) = capture("set -e; set +o", &env, &EvalConfig::default())
        .await
        .expect("set +o");
    let listing = String::from_utf8(output.unwrap_or_default()).expect("utf-8");
    assert!(listing.contains("set -o errexit\n"), "{listing}");
    assert!(listing.contains("set +o nounset\n"), "{listing}");
}

#[tokio::test]
async fn set_x_traces_expanded_commands_and_set_n_stops_execution() {
    let env = environment();
    let parsed = parse_posix_script(
        "exec 2>&1; set -x; v='a b'; printf '%s\\n' \"$v\" x; set -n; printf no",
    )
    .expect("trace script");
    let (code, output) = bounded(eval_source_stream(
        &parsed,
        &env,
        &EvalConfig::default(),
        true,
    ))
    .await
    .expect("trace");
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(output.unwrap_or_default()).expect("utf-8"),
        "+ v='a b'\n+ printf '%s\\n' 'a b' x\na b\nx\n+ set -n\n"
    );
}

#[tokio::test]
async fn set_a_exports_every_assignment() {
    let env = environment();
    capture(
        "set -a; exported=1; read -r line <<EOF\nvalue\nEOF\n",
        &env,
        &EvalConfig::default(),
    )
    .await
    .expect("allexport");
    let exported: Vec<String> = match env.vars.read().get("env") {
        Some(Val::Map(environment)) => environment.keys().map(|name| name.to_string()).collect(),
        _ => Vec::new(),
    };
    for name in ["exported", "line"] {
        assert!(exported.iter().any(|exported| exported == name), "{name}");
    }
}

/// `readonly -p`, `export -p` and `local` report the variables they name, with
/// the values and attributes that recreate them. Printing every variable, or a
/// value the shell lost, makes the output unusable for a script that reads it.
#[tokio::test]
async fn declaration_printing_reports_only_the_requested_variables() {
    let env = environment();
    let mut environment_map = fshell_core::FxIndexMap::default();
    environment_map.insert("exported_one".into(), Val::String("from env".into()));
    {
        let mut vars = env.vars.write();
        vars.insert("env".into(), Val::Map(environment_map));
        vars.insert("exported_one".into(), Val::String("from env".into()));
        vars.insert("readonly_one".into(), Val::String("a b".into()));
        vars.insert("plain".into(), Val::String("2".into()));
    }
    env.posix_readonly
        .write()
        .insert("readonly_one".to_string());

    assert_capture(
        capture("readonly -p", &env, &EvalConfig::default())
            .await
            .expect("readonly -p"),
        0,
        b"readonly readonly_one='a b'\n",
    );
    assert_capture(
        capture("export -p", &env, &EvalConfig::default())
            .await
            .expect("export -p"),
        0,
        b"export exported_one='from env'\n",
    );
    assert_capture(
        capture(
            "declare -p exported_one readonly_one",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("declare -p"),
        0,
        b"declare -x exported_one='from env'\ndeclare -r readonly_one='a b'\n",
    );
    assert_capture(
        capture(
            "f() { local inner=1; local; }; f",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("local"),
        0,
        b"declare -- inner='1'\n",
    );
}

#[tokio::test]
async fn declare_printing_a_missing_variable_is_a_failure() {
    let env = environment();
    assert_capture(
        capture("declare -p never_declared", &env, &EvalConfig::default())
            .await
            .expect("declare -p missing"),
        1,
        b"",
    );
}

#[tokio::test]
async fn a_posix_function_lives_in_the_posix_table_not_the_native_one() {
    let env = environment();
    assert_capture(
        capture(
            "greet() { printf hello; }; greet",
            &env,
            &EvalConfig::default(),
        )
        .await
        .expect("function definition and call"),
        0,
        b"hello",
    );
    assert!(env.posix_fns.read().contains_key("greet"));
    assert!(!env.fns.read().contains_key("greet"));
}
