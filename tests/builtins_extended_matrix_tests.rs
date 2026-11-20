use crate::common;
use common::*;
use fshell_core::Val;
use fshell_engine::run_script;

// ---------------------------------------------------------------------------
// 2. Type & Which Introspection Matrix
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_type_and_which_builtin_resolution() {
    let env = setup_test_env();

    // 1. Builtin resolution
    let script = r#"
let type_cd = (type cd)
let which_ls = (which ls)
"#;
    run_script(script, &env).await.unwrap();

    {
        let vars = env.vars.read();
        assert!(vars.get("type_cd").is_some());
        assert!(vars.get("which_ls").is_some());
    }

    // 2. User function resolution
    let script_fn = r#"
fn custom_tool(x) { $x + 1 }
let type_tool = (type custom_tool)
"#;
    run_script(script_fn, &env).await.unwrap();

    {
        let vars = env.vars.read();
        if let Some(Val::List(items)) = vars.get("type_tool") {
            let text = items[0].to_text();
            assert!(text.contains("function") || text.contains("custom_tool"));
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Data Serialization Formats (@yaml, @text, @table)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_serialization_yaml_and_text_boundaries() {
    let env = setup_test_env();
    let script = r#"
let items = [
    { title: "Task 1", priority: "high" },
    { title: "Task 2", priority: "low" }
]
let yaml_out = $items | @yaml
let text_out = $items | @text
"#;
    run_script(script, &env).await.unwrap();

    let vars = env.vars.read();
    if let Some(Val::List(items)) = vars.get("yaml_out") {
        let yaml_str = items
            .iter()
            .map(|v| v.to_text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(yaml_str.contains("Task 1"));
        assert!(yaml_str.contains("Task 2"));
    } else {
        panic!("Expected List for yaml_out");
    }

    if let Some(Val::List(items)) = vars.get("text_out") {
        assert!(!items.is_empty());
    } else {
        panic!("Expected List for text_out");
    }
}
