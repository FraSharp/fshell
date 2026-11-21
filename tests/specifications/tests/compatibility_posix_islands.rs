// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX islands (`sh { … }`) and POSIX files sourced into native scripts: the
//! bindings that cross the boundary in each direction, what an island's
//! failure is, and how state an island or a sourced file defines persists.
//!
//! No reference shell models a native script that embeds POSIX, so every
//! expectation is literal. Each case also runs in auto mode and requires the
//! router to choose the native engine.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

const SOURCED_LIBRARY: &[(&str, &str)] = &[("lib.sh", "my_fn() { echo val1; echo val2; }\n")];

const NATIVE_AND_AUTO: &[Engine] = &[Engine::Native, Engine::Auto];

const fn native(script: &'static str, stdout: &'static str, exit: i32) -> Case {
    Case::native(script, stdout, exit)
        .engines(NATIVE_AND_AUTO)
        .expect_engine(Engine::Native)
}

compatibility_cases! {
    // An island reads the native bindings as shell variables, and what it
    // assigns or exports is a native binding afterwards.
    an_island_shares_bindings_with_the_script_in_both_directions: native(
        r##"let greeting = "hello_from_fsh"
let counter = 100
sh {
    printf 'island saw %s and %s\n' "$greeting" "$counter"
    computed=$((counter * 4))
    export HYBRID_EXPORTED="posix_$computed"
    MUTATED_VAR="mutated_by_sh"
}
let captured = $HYBRID_EXPORTED
echo $captured $MUTATED_VAR"##,
        "island saw hello_from_fsh and 100\nposix_400 mutated_by_sh\n",
        0,
    );
    // An island in a loop body runs once per iteration and each run sees the
    // loop variable of its own iteration.
    an_island_in_a_loop_sees_each_iteration: native(
        r##"let total = ""
for n in [10, 20, 30] {
    let doubled = ""
    sh {
        export doubled=$((n * 2))
    }
    total = $total + $doubled
}
echo $total"##,
        "204060\n",
        0,
    );
    // An island's own subshell keeps its assignments; the island's top level
    // does not.
    a_subshell_inside_an_island_leaks_nothing: native(
        r##"let outer_state = "initial"
sh {
    (
        export LEAKED_SUBSHELL="leaked"
        outer_state="subshell_mutated"
    )
    export TOP_LEVEL_POSIX="persisted"
}
echo $outer_state $TOP_LEVEL_POSIX
try { echo $LEAKED_SUBSHELL } catch |e| { echo leaked-unbound }"##,
        "initial persisted\nleaked-unbound\n",
        0,
    );
    // A file an island writes is read by the script, and one the script
    // writes is read by a later island.
    islands_and_the_script_exchange_data_through_files: native(
        r##"sh {
    mkdir -p data
    printf 'service_alpha,active,10\nservice_beta,inactive,20\nservice_gamma,active,30\n' > data/services.txt
}
let raw_data = $(cat data/services.txt)
sh {
    active_count=$(grep ',active,' data/services.txt | wc -l | tr -d ' ')
    printf 'active=%s\n' "$active_count"
}
echo $raw_data"##,
        "active=2\nservice_alpha,active,10\nservice_beta,inactive,20\nservice_gamma,active,30\n",
        0,
    );
    // A here-document inside an island expands native bindings like any
    // shell variable, and a quoted delimiter keeps its body literal.
    a_heredoc_in_an_island_expands_native_bindings: native(
        r##"let build_config = { target: "release", arch: "aarch64", opt_level: 3 }
let target = $build_config.target
let arch = $build_config.arch
let opt_level = $build_config.opt_level
sh {
    cat << EOF > env.config
TARGET=$target
ARCH=$arch
OPT=$opt_level
EOF
}
sh {
    test -f env.config
    opt_val=$(grep 'OPT=' env.config | cut -d'=' -f2)
    printf 'opt=%s\n' "$opt_val"
}
cat env.config"##,
        "opt=3\nTARGET=release\nARCH=aarch64\nOPT=3\n",
        0,
    );
    a_quoted_heredoc_in_an_island_stays_literal: native(
        r##"let out_path = "scores.csv"
sh {
    cat << 'EOF' > "$out_path"
id,name,score
1,Alpha,88
$not_expanded,Beta,94
EOF
}
cat scores.csv"##,
        "id,name,score\n1,Alpha,88\n$not_expanded,Beta,94\n",
        0,
    );
    // A failing island is a failing command: its status is data, so `catch`
    // does not run, and the script goes on to the next statement.
    a_failing_island_is_a_status_not_a_catchable_error: native(
        r##"let caught = false
try {
    sh {
        echo "about to fail"
        exit 12
    }
} catch |err| {
    let caught = true
}
echo "caught=$caught status=$status"
sh {
    val=$((100 + 200))
    printf 'later=%s\n' "$val"
}"##,
        "about to fail\ncaught=false status=12\nlater=300\n",
        0,
    );
    a_failing_test_in_an_island_reports_its_status: native(
        r##"sh {
    test "apple" = "banana"
}
echo $status"##,
        "1\n",
        0,
    );
    // An island inside a function sees the parameters, and what it exports
    // reaches the function's own bindings.
    an_island_in_a_function_sees_the_parameters: native(
        r##"fn compute_package_hash(pkg_name, version) {
    let hash_val = ""
    sh {
        raw_token=$(printf '%s-%s' "$pkg_name" "$version")
        export hash_val=$(echo "$raw_token" | tr '-' '_')
    }
    let res = { pkg: $pkg_name, ver: $version, token: $hash_val }
    return $res
}
let result = compute_package_hash "fshell_core" "0.2.0"
echo $result.pkg $result.ver $result.token"##,
        "fshell_core 0.2.0 fshell_core_0.2.0\n",
        0,
    );
    an_island_in_a_function_transforms_text_with_a_pipeline: native(
        r##"fn process_artifact(name, ext) {
    let slug = ""
    sh {
        raw_slug=$(printf '%s_processed.%s' "$name" "$ext" | tr '[:upper:]' '[:lower:]')
        export slug="$raw_slug"
    }
    return { name: $name, ext: $ext, output_file: $slug }
}
let artifact = process_artifact "MyDocument" "PDF"
echo $artifact.output_file"##,
        "mydocument_processed.pdf\n",
        0,
    );
    // An island sees a native list as the text it prints as, and the script
    // keeps working with the list afterwards.
    an_island_does_not_consume_a_native_pipeline_result: native(
        r##"let records = [
    { id: 1, name: "nginx", active: true },
    { id: 2, name: "redis", active: false },
    { id: 3, name: "postgres", active: true }
]
let active_services = ($records | filter active == true)
sh {
    test "$active_services" != ""
}
let count_active = ($active_services | count)
echo $count_active"##,
        "[2]\n",
        0,
    );
    // Sourcing a POSIX file runs it in the caller's scope: its exports are
    // native bindings and the functions it defines are commands.
    a_sourced_posix_file_defines_bindings_and_functions: native(
        r##"source ./helpers.sh
let config_val = $SOURCED_CONFIG
let computed_res = ""
sh {
    val=$(posix_compute)
    export computed_res="$val"
}
echo $config_val $computed_res"##,
        "active_v2 40\n",
        0,
    )
    .tree(&[(
        "helpers.sh",
        "#!/bin/sh\nexport SOURCED_CONFIG=\"active_v2\"\n\nposix_compute() {\n    echo 40\n}\n",
    )]);
    // A function a sourced file defines can undo what the same file exported.
    a_sourced_posix_function_unsets_what_the_file_exported: native(
        r##"source ./venv.sh
echo $VIRTUAL_ENV
deactivate_venv
try { echo $VIRTUAL_ENV } catch |e| { echo unbound }"##,
        "/custom/venv/path\nunbound\n",
        0,
    )
    .tree(&[(
        "venv.sh",
        "export VIRTUAL_ENV=\"/custom/venv/path\"\nexport _OLD_PATH=\"$PATH\"\nexport PATH=\"$VIRTUAL_ENV/bin:$PATH\"\n\ndeactivate_venv() {\n    export PATH=\"$_OLD_PATH\"\n    unset VIRTUAL_ENV\n    unset _OLD_PATH\n}\n",
    )]);
    // A loop and arithmetic inside an island leave their result bound.
    an_island_runs_a_loop_and_binds_its_result: native(
        "sh {\n    val=0\n    for i in 1 2 3 4; do\n        val=$((val + i))\n    done\n}\necho $val",
        "10\n",
        0,
    );
    // The island's header stays on the line with `}` while the body follows
    // it, exactly as a POSIX shell reads a here-document.
    an_island_heredoc_body_follows_the_closing_brace: native(
        "sh { cat <<'EOF' }\nbrace-heredoc-ok\nEOF\n",
        "brace-heredoc-ok\n",
        0,
    );
    // An unquoted here-document in an island expands native bindings and
    // can be written to a file.
    an_island_writes_a_heredoc_with_native_bindings_to_a_file: native(
        "let service = \"auth-service\"\nlet port = \"9090\"\nsh {\n    cat <<EOF > conf.yaml\nservice:\n  name: $service\n  port: $port\n  active: true\nEOF\n}\ncat conf.yaml",
        "service:\n  name: auth-service\n  port: 9090\n  active: true\n",
        0,
    );
    // A function a sourced POSIX script defines writes to the stdout of the
    // stage it runs as, exactly as a native function does.
    sourced_function_prints_when_called_alone:
        Case::native("source --bash lib.sh; my_fn", "val1\nval2\n", 0).tree(SOURCED_LIBRARY);
    sourced_function_feeds_a_command_stage:
        Case::native("source --bash lib.sh; my_fn | cat", "val1\nval2\n", 0).tree(SOURCED_LIBRARY);
    sourced_function_feeds_a_chain_of_command_stages:
        Case::native("source --bash lib.sh; my_fn | cat | cat", "val1\nval2\n", 0)
            .tree(SOURCED_LIBRARY);
    sourced_function_feeds_a_value_stage:
        Case::native("source --bash lib.sh; my_fn | count", "2\n", 0).tree(SOURCED_LIBRARY);
    sourced_function_output_can_be_redirected:
        Case::native("source --bash lib.sh; my_fn > o; cat o", "val1\nval2\n", 0)
            .tree(SOURCED_LIBRARY);
    sourced_function_output_can_be_appended: Case::native(
        "source --bash lib.sh; my_fn > o; my_fn >> o; cat o",
        "val1\nval2\nval1\nval2\n",
        0,
    )
    .tree(SOURCED_LIBRARY);
    posix_function_feeds_a_command_stage:
        Case::posix(". ./lib.sh; my_fn | cat").tree(SOURCED_LIBRARY);
}
