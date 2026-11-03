//! Comprehensive POSIX compliance, edge cases, expansions, and robustness tests.

use crate::common;
use common::*;
use fshell_posix::eval::{EvalConfig, eval_source, eval_source_stream};
use fshell_posix::expand::split_ifs;
use fshell_posix::parser::parse_posix_script;

fn setup_posix_env() -> Env {
    let env = setup_test_env();
    fshell_engine::populate_env_from_host(&env);
    env
}

async fn run_posix(script: &str, env: &Env) -> i32 {
    let parsed = parse_posix_script(script).expect("failed to parse posix script");
    eval_source(&parsed, env, &EvalConfig::default())
        .await
        .expect("posix evaluation failed")
}

async fn run_posix_capture(script: &str, env: &Env) -> (i32, String) {
    let parsed = parse_posix_script(script).expect("failed to parse posix script");
    let (code, bytes) = eval_source_stream(&parsed, env, &EvalConfig::default(), true)
        .await
        .expect("posix evaluation failed");
    let out = bytes
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    (code, out)
}

#[tokio::test]
async fn test_posix_pathname_expansion_uses_logical_cwd_and_set_f_disables_it() {
    let env = setup_posix_env();
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("a.txt"), b"a").unwrap();
    std::fs::write(tmp.path().join("b.txt"), b"b").unwrap();
    std::fs::write(tmp.path().join(".hidden.txt"), b"hidden").unwrap();
    env.set_cwd(tmp.path().to_path_buf());

    let (code, out) = run_posix_capture("set -f; printf '<%s>\\n' *.txt", &env).await;

    assert_eq!(code, 0);
    assert_eq!(out, "<*.txt>\n");

    let script = format!("set +f; printf '<%s>\\n' {}/*.txt", tmp.path().display());
    let (_, out) = run_posix_capture(&script, &env).await;
    assert_eq!(
        out,
        format!(
            "<{}/a.txt>\n<{}/b.txt>\n",
            tmp.path().display(),
            tmp.path().display()
        )
    );
}

// ---------------------------------------------------------------------------
// 1. POSIX Parameter Expansion Edge Cases
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_param_expansion_defaults() {
    let env = setup_posix_env();

    // ${var:-word} Use Default Values
    let (_, out) = run_posix_capture("echo ${UNSET_VAR:-default_val}", &env).await;
    assert_eq!(out.trim(), "default_val");

    // ${var:=word} Assign Default Values
    let (_, out) =
        run_posix_capture("echo ${ASSIGN_VAR:=assigned_val}; echo $ASSIGN_VAR", &env).await;
    assert_eq!(out.trim(), "assigned_val\nassigned_val");

    // ${var:+word} Use Alternative Value
    let (_, out) = run_posix_capture(
        "SET_VAR=hello; echo ${SET_VAR:+alternative}; echo ${UNSET_VAR2:+nope}",
        &env,
    )
    .await;
    assert_eq!(out.trim(), "alternative");
}

#[tokio::test]
async fn test_posix_required_parameter_expansion_is_fatal_and_typed() {
    let env = setup_posix_env();
    env.vars.write().insert(
        "ERR_MSG".to_string(),
        Val::String("required by deploy".to_string()),
    );

    let parsed = parse_posix_script(r#"printf '%s\n' "${MISSING:?$ERR_MSG}"; AFTER=ran"#)
        .expect("failed to parse required-parameter script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;
    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::ParameterExpansion {
            parameter,
            message,
            ..
        }) if parameter == "${MISSING}" && message == "required by deploy"
    ));
    assert!(
        !env.vars.read().contains_key("AFTER"),
        "the script must stop before executing statements after a required expansion"
    );
}

#[tokio::test]
async fn test_posix_parameter_question_only_fails_when_unset() {
    let env = setup_posix_env();
    env.vars
        .write()
        .insert("EMPTY".to_string(), Val::String(String::new()));

    let parsed = parse_posix_script(r#": "${EMPTY?must-not-fail}"; AFTER=ran"#)
        .expect("failed to parse unset-only parameter script");
    let code = eval_source(&parsed, &env, &EvalConfig::default())
        .await
        .expect("a set-but-empty parameter must satisfy ?");

    assert_eq!(code, 0);
    assert_eq!(
        env.vars.read().get("AFTER").map(Val::to_text),
        Some("ran".to_string())
    );
}

#[tokio::test]
async fn test_posix_param_expansion_substring_and_slicing() {
    let env = setup_posix_env();

    // Slicing ${var:offset:length}
    let (_, out) = run_posix_capture(r#"STR="abcdefghij"; echo ${STR:2:4}"#, &env).await;
    assert_eq!(out.trim(), "cdef");

    // Slicing from offset to end ${var:offset}
    let (_, out) = run_posix_capture(r#"STR="abcdefghij"; echo ${STR:5}"#, &env).await;
    assert_eq!(out.trim(), "fghij");

    // Slicing with UTF-8 multi-byte characters
    let (_, out) = run_posix_capture(r#"UTF="🦀🚀🌟🎉"; echo ${UTF:1:2}"#, &env).await;
    assert_eq!(out.trim(), "🚀🌟");

    // Offsets and lengths are arithmetic expressions, not only decimal literals.
    let (_, out) = run_posix_capture(r#"STR="abcdefghij"; echo ${STR:1+1:2}"#, &env).await;
    assert_eq!(out.trim(), "cd");

    let (_, out) = run_posix_capture(r#"STR="abcdefghij"; echo ${STR: -2}"#, &env).await;
    assert_eq!(out.trim(), "ij");

    // A negative length counts back from the end of a string, as in bash, and
    // is invalid for a list of elements.
    let (_, out) = run_posix_capture(r#"STR="abcdefghij"; echo ${STR:2:-1}"#, &env).await;
    assert_eq!(out.trim(), "cdefghi");

    let parsed = parse_posix_script(r#"set -- a b c; echo ${@:1:-1}; AFTER=ran"#)
        .expect("failed to parse negative substring length script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;
    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::Generic { message, .. })
            if message.contains("substring expression < 0")
    ));
    assert!(!env.vars.read().contains_key("AFTER"));
}

#[tokio::test]
async fn test_posix_param_expansion_pattern_removal() {
    let env = setup_posix_env();

    // Shortest prefix removal ${var#pattern}
    let (_, out) = run_posix_capture(r#"FILE="foo.bar.baz"; echo ${FILE#*.}"#, &env).await;
    assert_eq!(out.trim(), "bar.baz");

    // Longest prefix removal ${var##pattern}
    let (_, out) = run_posix_capture(r#"FILE="foo.bar.baz"; echo ${FILE##*.}"#, &env).await;
    assert_eq!(out.trim(), "baz");

    // Shortest suffix removal ${var%pattern}
    let (_, out) = run_posix_capture(r#"PATH_VAR="/a/b/c.txt"; echo ${PATH_VAR%.*}"#, &env).await;
    assert_eq!(out.trim(), "/a/b/c");

    // Longest suffix removal ${var%%pattern}
    let (_, out) = run_posix_capture(r#"FILE="foo.bar.baz"; echo ${FILE%%.*}"#, &env).await;
    assert_eq!(out.trim(), "foo");
}

#[tokio::test]
async fn test_posix_param_expansion_pattern_replacement() {
    let env = setup_posix_env();

    // First match replacement ${var/pattern/replacement}
    let (_, out) = run_posix_capture(
        r#"STR="apple orange apple"; echo ${STR/apple/banana}"#,
        &env,
    )
    .await;
    assert_eq!(out.trim(), "banana orange apple");

    // Global replacement ${var//pattern/replacement}
    let (_, out) = run_posix_capture(
        r#"STR="apple orange apple"; echo ${STR//apple/banana}"#,
        &env,
    )
    .await;
    assert_eq!(out.trim(), "banana orange banana");
}

#[tokio::test]
async fn test_posix_param_length() {
    let env = setup_posix_env();
    let (_, out) = run_posix_capture(r#"TEXT="hello world"; echo ${#TEXT}"#, &env).await;
    assert_eq!(out.trim(), "11");

    let (_, out) = run_posix_capture(r#"UNICODE="🦀🦀"; echo ${#UNICODE}"#, &env).await;
    assert_eq!(out.trim(), "2");
}

// ---------------------------------------------------------------------------
// 2. POSIX Arithmetic $((...)) Edge Cases & Extremes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_arithmetic_precedence_and_operators() {
    let env = setup_posix_env();

    let (_, out) = run_posix_capture("echo $(( 2 + 3 * 4 ))", &env).await;
    assert_eq!(out.trim(), "14");

    let (_, out) = run_posix_capture("echo $(( (2 + 3) * 4 ))", &env).await;
    assert_eq!(out.trim(), "20");

    let (_, out) = run_posix_capture("echo $(( 2 ** 10 ))", &env).await;
    assert_eq!(out.trim(), "1024");

    let (_, out) = run_posix_capture("echo $(( 100 / 3 ))", &env).await;
    assert_eq!(out.trim(), "33");

    let (_, out) = run_posix_capture("echo $(( 100 % 3 ))", &env).await;
    assert_eq!(out.trim(), "1");
}

#[tokio::test]
async fn test_posix_arithmetic_bitwise_and_shifts() {
    let env = setup_posix_env();

    let (_, out) = run_posix_capture("echo $(( 1 << 8 ))", &env).await;
    assert_eq!(out.trim(), "256");

    let (_, out) = run_posix_capture("echo $(( 256 >> 4 ))", &env).await;
    assert_eq!(out.trim(), "16");

    let (_, out) = run_posix_capture("echo $(( 0xFF & 0x0F ))", &env).await;
    assert_eq!(out.trim(), "15");

    let (_, out) = run_posix_capture("echo $(( 0xF0 | 0x0F ))", &env).await;
    assert_eq!(out.trim(), "255");

    let (_, out) = run_posix_capture("echo $(( 0xFF ^ 0x0F ))", &env).await;
    assert_eq!(out.trim(), "240");
}

#[tokio::test]
async fn test_posix_arithmetic_ternary_and_assignment() {
    let env = setup_posix_env();

    let (_, out) = run_posix_capture("echo $(( 1 ? 42 : 99 ))", &env).await;
    assert_eq!(out.trim(), "42");

    let (_, out) = run_posix_capture("echo $(( 0 ? 42 : 99 ))", &env).await;
    assert_eq!(out.trim(), "99");

    // Variable assignment inside arithmetic
    let (_, out) = run_posix_capture("x=10; echo $(( x += 5 )); echo $x", &env).await;
    assert_eq!(out.trim(), "15\n15");
}

#[tokio::test]
async fn test_posix_arithmetic_bases() {
    let env = setup_posix_env();

    let (_, out) = run_posix_capture("echo $(( 0x2A ))", &env).await; // hex 42
    assert_eq!(out.trim(), "42");

    let (_, out) = run_posix_capture("echo $(( 052 ))", &env).await; // octal 42
    assert_eq!(out.trim(), "42");

    let (_, out) = run_posix_capture("echo $(( 2#101010 ))", &env).await; // binary 42
    assert_eq!(out.trim(), "42");
}

#[tokio::test]
async fn test_posix_arithmetic_division_by_zero_does_not_panic() {
    let env = setup_posix_env();
    let res = fshell_posix::arithmetic::eval_arithmetic_expr("10 / 0", &env);
    assert!(res.is_err(), "Division by zero should return error Result");

    let res = fshell_posix::arithmetic::eval_arithmetic_expr("10 % 0", &env);
    assert!(res.is_err(), "Modulo by zero should return error Result");
}

#[tokio::test]
async fn test_posix_arithmetic_octal_overflow_is_an_error() {
    let env = setup_posix_env();
    let res = fshell_posix::arithmetic::eval_arithmetic_expr("077777777777777777777777", &env);
    assert!(
        res.is_err(),
        "out-of-range octal literals must not silently become zero"
    );
}

#[tokio::test]
async fn test_posix_arithmetic_expansion_errors_stop_script() {
    let env = setup_posix_env();
    let parsed = parse_posix_script(r#"printf '%s\n' "$((10 / 0))"; AFTER=ran"#)
        .expect("failed to parse arithmetic-expansion script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;

    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::DivisionByZero { .. })
    ));
    assert!(!env.vars.read().contains_key("AFTER"));
}

#[tokio::test]
async fn test_posix_arithmetic_command_errors_stop_script() {
    let env = setup_posix_env();
    let parsed = parse_posix_script(r#"((10 / 0)); AFTER=ran"#)
        .expect("failed to parse arithmetic-command script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;

    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::DivisionByZero { .. })
    ));
    assert!(!env.vars.read().contains_key("AFTER"));
}

#[tokio::test]
async fn test_posix_recursive_arithmetic_errors_are_not_coerced_to_zero() {
    let env = setup_posix_env();
    env.vars
        .write()
        .insert("EXPR".to_string(), Val::String("10 / 0".to_string()));
    let parsed = parse_posix_script(r#"printf '%s\n' "$((EXPR + 1))"; AFTER=ran"#)
        .expect("failed to parse recursive arithmetic script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;

    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::DivisionByZero { .. })
    ));
    assert!(!env.vars.read().contains_key("AFTER"));
}

// ---------------------------------------------------------------------------
// 3. POSIX IFS Field Splitting
// ---------------------------------------------------------------------------

#[test]
fn test_posix_ifs_whitespace_collapsing() {
    let res = split_ifs("   apple   banana   cherry   ", " \t\n");
    assert_eq!(res, vec!["apple", "banana", "cherry"]);
}

#[test]
fn test_posix_ifs_custom_delimiter() {
    let res = split_ifs("a:b::c", ":");
    assert_eq!(res, vec!["a", "b", "", "c"]);
}

#[test]
fn test_posix_ifs_empty_delimiter_no_splitting() {
    let res = split_ifs("a b c", "");
    assert_eq!(res, vec!["a b c"]);
}

#[test]
fn test_posix_ifs_mixed_delimiters() {
    let res = split_ifs("a, b , c", ", ");
    assert_eq!(res, vec!["a", "b", "c"]);
}

// ---------------------------------------------------------------------------
// 4. POSIX Subshells & Variable Scoping
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_subshell_variable_isolation() {
    let env = setup_posix_env();
    let script = "X=original; (X=modified; echo sub: $X); echo parent: $X";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "sub: modified\nparent: original");
}

#[tokio::test]
async fn test_posix_brace_group_variable_persistence() {
    let env = setup_posix_env();
    let script = "X=original; { X=modified; echo brace: $X; }; echo parent: $X";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "brace: modified\nparent: modified");
}

// ---------------------------------------------------------------------------
// 5. POSIX Command Substitution & Nesting
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_nested_command_substitution() {
    let env = setup_posix_env();
    let script = "echo $(echo $(echo deeply $(echo nested)))";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "deeply nested");
}

#[tokio::test]
async fn test_posix_command_substitution_propagates_nested_expansion_errors() {
    let env = setup_posix_env();
    let parsed =
        parse_posix_script(r#"printf '%s\n' "$(echo ${MISSING:?nested required})"; AFTER=ran"#)
            .expect("failed to parse command-substitution script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;

    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::ParameterExpansion {
            parameter,
            message,
            ..
        }) if parameter == "${MISSING}" && message == "nested required"
    ));
    assert!(
        !env.vars.read().contains_key("AFTER"),
        "the outer script must stop when its substitution fails"
    );
}

#[tokio::test]
async fn test_posix_command_substitution_backticks() {
    let env = setup_posix_env();
    let script = "echo `echo hello `";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "hello");
}

// ---------------------------------------------------------------------------
// 6. POSIX Heredoc & Herestring
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_heredoc_with_variable_expansion() {
    let env = setup_posix_env();
    let script = "NAME=fshell; cat <<EOF\nHello $NAME\nEOF";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "Hello fshell");
}

#[tokio::test]
async fn test_posix_heredoc_quoted_delimiter_literal() {
    let env = setup_posix_env();
    let script = "NAME=fshell; cat <<'EOF'\nHello $NAME\nEOF";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "Hello $NAME");
}

#[tokio::test]
async fn test_posix_ulimit_query() {
    // `ulimit -n` must report the open-file limit, not silently print nothing.
    let env = setup_posix_env();
    let (_, out) = run_posix_capture("ulimit -n", &env).await;
    let n: u64 = out
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("ulimit -n should print a number, got {out:?}"));
    assert!(n > 0, "open-file limit should be positive, got {n}");
}

#[tokio::test]
async fn test_posix_alias_defines_and_lists() {
    let env = setup_posix_env();
    let (_, out) = run_posix_capture("alias greet='echo hi'; alias greet", &env).await;
    assert_eq!(out.trim(), "alias greet='echo hi'");
    assert_eq!(env.get_alias("greet").as_deref(), Some("echo hi"));

    let (_, out) = run_posix_capture("unalias greet; alias greet", &env).await;
    assert!(out.trim().is_empty());
    assert_eq!(env.get_alias("greet"), None);
}

#[tokio::test]
async fn command_export_expands_assignment_values_without_field_splitting() {
    let env = setup_posix_env();
    let script = r#"value='one two'; command export FSH_COMMAND_DECL=$value; printf '<%s>\n' "$FSH_COMMAND_DECL""#;

    let (code, out) = run_posix_capture(script, &env).await;

    assert_eq!(code, 0);
    assert_eq!(out, "<one two>\n");
    assert_eq!(
        env.vars.read().get("FSH_COMMAND_DECL").map(Val::to_text),
        Some("one two".to_string())
    );
}

#[tokio::test]
async fn command_function_keeps_arguments_in_regular_expansion_context() {
    let env = setup_posix_env();
    let script = r#"value='one two'; command() { printf '<%s>\n' "$@"; }; command export FSH_COMMAND_FN_DECL=$value"#;

    let (code, out) = run_posix_capture(script, &env).await;

    assert_eq!(code, 0);
    assert_eq!(out, "<export>\n<FSH_COMMAND_FN_DECL=one>\n<two>\n");
    assert!(!env.vars.read().contains_key("FSH_COMMAND_FN_DECL"));
}

#[tokio::test]
async fn test_posix_umask_query_and_set() {
    let env = setup_posix_env();
    let (_, out) = run_posix_capture("umask 022; umask", &env).await;
    assert_eq!(out.trim(), "0022");
}

#[tokio::test]
async fn test_posix_herestring() {
    let env = setup_posix_env();
    let script = "cat <<< 'hello from herestring'";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "hello from herestring");
}

// ---------------------------------------------------------------------------
// 7. POSIX Builtins: test / [, printf, getopts, shift, type
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_test_brackets() {
    let env = setup_posix_env();
    assert_eq!(run_posix("[ -n 'nonempty' ]", &env).await, 0);
    assert_ne!(run_posix("[ -z 'nonempty' ]", &env).await, 0);
    assert_eq!(run_posix("[ -z '' ]", &env).await, 0);
    assert_eq!(run_posix("[ 10 -gt 5 ]", &env).await, 0);
    assert_eq!(run_posix("[ 5 -lt 10 ]", &env).await, 0);
    assert_eq!(run_posix("[ 'abc' = 'abc' ]", &env).await, 0);
    assert_ne!(run_posix("[ 'abc' != 'abc' ]", &env).await, 0);
}

#[tokio::test]
async fn test_posix_test_rejects_invalid_integer_operands() {
    let env = setup_posix_env();
    let parsed = parse_posix_script(r#"test "not-a-number" -eq 0"#)
        .expect("failed to parse invalid test operand script");
    let code = eval_source(&parsed, &env, &EvalConfig::default())
        .await
        .expect("an invalid test operand should be a command status, not an engine failure");

    assert_eq!(code, 2);
}

#[tokio::test]
async fn test_posix_test_file_comparisons() {
    let cwd_guard = CwdGuard::new_temp();
    let env = setup_posix_env();
    std::fs::write(cwd_guard.path().join("older"), "old").expect("create older file");
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(cwd_guard.path().join("newer"), "new").expect("create newer file");
    std::fs::hard_link(
        cwd_guard.path().join("newer"),
        cwd_guard.path().join("hardlink"),
    )
    .expect("create hard link");

    assert_eq!(run_posix("[ newer -nt older ]", &env).await, 0);
    assert_eq!(run_posix("[ older -ot newer ]", &env).await, 0);
    assert_eq!(run_posix("[ newer -nt missing ]", &env).await, 0);
    assert_eq!(run_posix("[ missing -ot newer ]", &env).await, 0);
    assert_eq!(run_posix("[ newer -ef hardlink ]", &env).await, 0);
    assert_eq!(run_posix("[ newer -ef older ]", &env).await, 1);

    assert_eq!(run_posix("[[ newer -nt older ]]", &env).await, 0);
    assert_eq!(run_posix("[[ newer -ef hardlink ]]", &env).await, 0);
}

#[tokio::test]
async fn test_posix_extended_test_rejects_invalid_integer_operands() {
    let env = setup_posix_env();
    let parsed = parse_posix_script(r#"[[ "not-a-number" -eq 0 ]]"#)
        .expect("failed to parse invalid extended test operand script");
    let result = eval_source(&parsed, &env, &EvalConfig::default()).await;

    assert!(matches!(
        result,
        Err(fshell_engine::EngineError::Generic { message, .. })
            if message.contains("integer expression expected")
    ));
}

#[tokio::test]
async fn test_posix_printf_formatting() {
    let env = setup_posix_env();
    let (_, out) = run_posix_capture(r#"printf "Name: %s, Age: %d\n" Alice 30"#, &env).await;
    assert_eq!(out.trim(), "Name: Alice, Age: 30");

    let (_, out) = run_posix_capture(r#"printf "%05d\n" 42"#, &env).await;
    assert_eq!(out.trim(), "00042");

    let (_, out) = run_posix_capture(r#"printf "hex: %x\n" 255"#, &env).await;
    assert_eq!(out.trim(), "hex: ff");
}

#[tokio::test]
async fn test_posix_printf_reports_invalid_numeric_arguments() {
    let env = setup_posix_env();
    let (code, out) = run_posix_capture(r#"printf "%d\n" not-a-number"#, &env).await;

    assert_eq!(code, 1);
    assert_eq!(out, "0\n");
}

#[tokio::test]
async fn test_posix_shift_positional() {
    let env = setup_posix_env();
    let script = "set -- a b c d; shift 2; echo $1 $2";
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "c d");
}

#[tokio::test]
async fn test_posix_status_builtins_reject_bad_arguments_and_normalize_codes() {
    let env = setup_posix_env();
    let parsed = parse_posix_script("exit not-a-number").expect("failed to parse exit script");
    assert_eq!(
        eval_source(&parsed, &env, &EvalConfig::default()).await,
        Ok(2)
    );

    let env = setup_posix_env();
    let parsed = parse_posix_script("false; exit").expect("failed to parse exit status script");
    assert_eq!(
        eval_source(&parsed, &env, &EvalConfig::default()).await,
        Ok(1)
    );

    let env = setup_posix_env();
    let parsed = parse_posix_script("return 300").expect("failed to parse return script");
    assert_eq!(
        eval_source(&parsed, &env, &EvalConfig::default()).await,
        Ok(44)
    );

    let env = setup_posix_env();
    let parsed = parse_posix_script("set -- a; shift 2")
        .expect("failed to parse invalid shift count script");
    assert_eq!(
        eval_source(&parsed, &env, &EvalConfig::default()).await,
        Ok(1)
    );

    let env = setup_posix_env();
    let parsed = parse_posix_script("shift not-a-number")
        .expect("failed to parse invalid shift operand script");
    assert_eq!(
        eval_source(&parsed, &env, &EvalConfig::default()).await,
        Ok(2)
    );
}

#[tokio::test]
async fn test_posix_eval_builtin() {
    let env = setup_posix_env();
    let script = "CMD='EVALUATED_VAR=yes'; eval $CMD";
    let code = run_posix(script, &env).await;
    assert_eq!(code, 0);
    assert_eq!(
        env.vars.read().get("EVALUATED_VAR"),
        Some(&Val::String("yes".to_string()))
    );
}

// ---------------------------------------------------------------------------
// 8. POSIX Control Flow & Exit Status
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_posix_conditional_logic_exit_codes() {
    let env = setup_posix_env();

    // true && echo ok -> 0
    let (code, out) = run_posix_capture("true && echo ok", &env).await;
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "ok");

    // false || echo fallback -> 0
    let (code, out) = run_posix_capture("false || echo fallback", &env).await;
    assert_eq!(code, 0);
    assert_eq!(out.trim(), "fallback");

    // false && echo no -> 1 (exit code of false)
    let (code, out) = run_posix_capture("false && echo no", &env).await;
    assert_ne!(code, 0);
    assert_eq!(out.trim(), "");
}

#[tokio::test]
async fn test_posix_function_definition_and_recursion() {
    let env = setup_posix_env();
    let script = r#"
countdown() {
    if [ $1 -gt 0 ]; then
        echo $1
        countdown $(( $1 - 1 ))
    fi
}
countdown 3
"#;
    let (_, out) = run_posix_capture(script, &env).await;
    assert_eq!(out.trim(), "3\n2\n1");
}
