// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_engine::command::Example;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HelpCategory {
    Builtin,
    Pipeline,
    Language,
    Security,
    Concepts,
}

impl HelpCategory {
    /// The word `--category` and the `category` field use.
    pub fn key(&self) -> &'static str {
        match self {
            HelpCategory::Builtin => "builtin",
            HelpCategory::Pipeline => "pipeline",
            HelpCategory::Language => "language",
            HelpCategory::Security => "security",
            HelpCategory::Concepts => "concepts",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            HelpCategory::Builtin => "Built-in Command",
            HelpCategory::Pipeline => "Pipeline Operator",
            HelpCategory::Language => "Language Construct",
            HelpCategory::Security => "Security",
            HelpCategory::Concepts => "Shell Concept",
        }
    }

    pub fn header(&self) -> &'static str {
        match self {
            HelpCategory::Builtin => "BUILTINS",
            HelpCategory::Pipeline => "PIPELINE OPERATORS",
            HelpCategory::Language => "LANGUAGE CONSTRUCTS",
            HelpCategory::Security => "SECURITY",
            HelpCategory::Concepts => "SHELL CONCEPTS",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            HelpCategory::Builtin => "File management, data utilities, shell commands",
            HelpCategory::Pipeline => "Data transformation, filtering, serialization",
            HelpCategory::Language => "Variables, types, control flow, reactive cells",
            HelpCategory::Security => "Capabilities, strict mode, permissions",
            HelpCategory::Concepts => "Jobs system, environment, startup",
        }
    }
}

pub struct HelpTopic {
    pub name: &'static str,
    pub category: HelpCategory,
    pub summary: &'static str,
    pub description: &'static str,
    pub syntax: &'static str,
    pub examples: &'static [Example],
    pub related: &'static [&'static str],
}

// Registry

pub static TOPICS: &[HelpTopic] = &[
    HelpTopic {
        name: "filter",
        category: HelpCategory::Pipeline,
        summary: "Keep records matching a condition",
        description: "Evaluate a boolean expression for each incoming pipeline record. Records for which the expression evaluates to true are passed through; all others are discarded. The expression can reference record fields directly.",
        syntax: "| filter <condition>",
        examples: &[
            Example {
                input: "ls | filter size > 1000",
                explanation: "Show files larger than 1000 bytes.",
            },
            Example {
                input: "ls | filter type == \"file\"",
                explanation: "Show only files (not directories).",
            },
            Example {
                input: "ls | filter size > 100 and type == \"file\"",
                explanation: "Compound condition with 'and'.",
            },
        ],
        related: &["map", "sort", "grep"],
    },
    HelpTopic {
        name: "map",
        category: HelpCategory::Pipeline,
        summary: "Transform record fields",
        description: "Project and transform specific fields of pipeline records. Select which fields to include and optionally rename or compute new fields.",
        syntax: "| map <field> [field...]",
        examples: &[
            Example {
                input: "ls | map name size",
                explanation: "Show only the name and size fields of each entry.",
            },
            Example {
                input: "ls | map name",
                explanation: "Show only file/directory names.",
            },
        ],
        related: &["filter", "sort"],
    },
    HelpTopic {
        name: "mark",
        category: HelpCategory::Pipeline,
        summary: "Annotate matching lines with a marker",
        description: "Pass all records through unchanged, but prefix matching lines with '> ' to visually highlight them. Like 'grep', but doesn't filter — shows the full output with matches annotated.",
        syntax: "| mark <pattern>",
        examples: &[
            Example {
                input: "cat notes.txt | mark TODO",
                explanation: "Show the file with its TODO lines highlighted.",
            },
            Example {
                input: "ls | mark \".rs\"",
                explanation: "List all entries with '.rs' entries marked.",
            },
        ],
        related: &["grep", "filter"],
    },
    HelpTopic {
        name: "count",
        category: HelpCategory::Pipeline,
        summary: "Count pipeline records",
        description: "Consume all pipeline items and yield a single integer record representing the total count of items that passed through the pipeline.",
        syntax: "| count",
        examples: &[
            Example {
                input: "ls | count",
                explanation: "Count all entries in the current directory.",
            },
            Example {
                input: "ls | filter size > 100 | count",
                explanation: "Count files larger than 100 bytes.",
            },
        ],
        related: &["limit", "filter"],
    },
    HelpTopic {
        name: "limit",
        category: HelpCategory::Pipeline,
        summary: "Restrict record count",
        description: "Restrict the number of records yielded from a pipeline. Useful for quick sampling or pagination of results.",
        syntax: "| limit <n>",
        examples: &[
            Example {
                input: "ls | limit 5",
                explanation: "Show only the first 5 entries.",
            },
            Example {
                input: "ls | sort size desc | limit 3",
                explanation: "Show the 3 largest entries.",
            },
        ],
        related: &["count", "sort"],
    },
    HelpTopic {
        name: "@json",
        category: HelpCategory::Pipeline,
        summary: "JSON serialization boundary",
        description: "A bidirectional serialization format boundary operator. When placed in a pipeline, @json serializes the pipeline state to JSON or deserializes JSON input into shell records.",
        syntax: "| @json",
        examples: &[Example {
            input: "ls | @json",
            explanation: "Output directory listing as JSON.",
        }],
        related: &[],
    },
    HelpTopic {
        name: "pipeline",
        category: HelpCategory::Language,
        summary: "Stream data through stages with |",
        description: "The pipeline operator (|) connects commands and stages into a data processing chain. Each stage receives records from the previous stage, transforms them, and passes results forward. Pipelines are the fundamental composition mechanism in fshell.\n\nStages can be built-in operators (filter, map, sort, grep, count, limit), external commands, or serialization boundaries (@json).",
        syntax: "<command> | <stage> [| <stage>...]",
        examples: &[
            Example {
                input: "ls | filter size > 1000 | sort name",
                explanation: "List files over 1KB sorted by name.",
            },
            Example {
                input: "ls | map name size | limit 5",
                explanation: "First 5 entries showing only name and size.",
            },
        ],
        related: &["filter", "map", "@json"],
    },
    HelpTopic {
        name: "variables",
        category: HelpCategory::Language,
        summary: "Bind and use variables",
        description: "Variables are declared with `let` and hold shell values (strings, ints, booleans, records, lists). They are scoped to the current block and support mutation with `=`.",
        syntax: "let <name> = <value>  |  <name> = <new_value>",
        examples: &[
            Example {
                input: "let x = 42",
                explanation: "Bind x to integer 42.",
            },
            Example {
                input: "let count = 0",
                explanation: "Bind count to integer 0.",
            },
            Example {
                input: "count = count + 1",
                explanation: "Mutate an existing variable.",
            },
        ],
        related: &["expressions", "types"],
    },
    HelpTopic {
        name: "expressions",
        category: HelpCategory::Language,
        summary: "Arithmetic, comparison, and logic",
        description: "Expressions combine values with operators to produce new values. Supported: arithmetic (+, -, *, /, %), comparison (==, !=, <, >, <=, >=), boolean logic (and, or, not), and string concatenation.",
        syntax: "<operand> <operator> <operand>",
        examples: &[
            Example {
                input: "let x = (1 + 2) * 3",
                explanation: "Arithmetic with grouping.",
            },
            Example {
                input: "ls | filter size > 1000 and type == \"file\"",
                explanation: "Compound boolean expression in a filter.",
            },
            Example {
                input: "\"hello \" + \"world\"",
                explanation: "String concatenation.",
            },
        ],
        related: &["filter", "variables", "types"],
    },
    HelpTopic {
        name: "reactive-cells",
        category: HelpCategory::Language,
        summary: "Declare reactive cells with $=",
        description: "Reactive cells are auto-updating values declared with the $= operator. When a cell's dependencies change, the cell automatically recomputes. This enables spreadsheet-like reactivity in the shell.\n\nCells track their dependencies automatically. Direct mutation of reactive cells requires an `unsafe { }` block.",
        syntax: "$= <name> = <pipeline>",
        examples: &[
            Example {
                input: "$= hot_processes = ps | filter cpu > 50.0",
                explanation: "Declare a cell tied to a pipeline.",
            },
            Example {
                input: "echo $hot_processes",
                explanation: "Reading the cell gives its latest snapshot.",
            },
        ],
        related: &["unsafe-blocks", "variables"],
    },
    HelpTopic {
        name: "unsafe-blocks",
        category: HelpCategory::Language,
        summary: "Bypass the read-only query guard on reactive cells",
        description: "An `unsafe { ... }` block bypasses the read-only query guard on reactive cells. It does not bypass capability or sandbox checks. To run one external command with no kernel confinement, use the `unsafe` command.",
        syntax: "unsafe { <commands> }",
        examples: &[Example {
            input: "unsafe { mkdir /tmp/scratch_dir }",
            explanation: "Run the block's commands past the query guard.",
        }],
        related: &["reactive-cells", "unsafe", "variables"],
    },
    HelpTopic {
        name: "try-catch",
        category: HelpCategory::Language,
        summary: "Handle errors gracefully",
        description: "The try/catch construct captures runtime errors during block evaluation. If an error occurs in the try block, the catch block is executed with the error value bound to a variable. This prevents pipeline failures from propagating. A command that merely fails is not an engine error and only sets `$?`; `try --status` catches it as well.",
        syntax: "try [--status] { <body> } catch |<err_var>| { <handler> }",
        examples: &[
            Example {
                input: "try { let port: Int = \"8080\" } catch |err| { echo \"failed [{err.code}]: {err.message}\" }",
                explanation: "Catch an engine error and report its code and message.",
            },
            Example {
                input: "try --status { cd /missing } catch |err| { echo \"cd failed with {err.status}\" }",
                explanation: "Catch a failing command too, and read its exit status.",
            },
        ],
        related: &["pipeline"],
    },
    HelpTopic {
        name: "types",
        category: HelpCategory::Language,
        summary: "Value types in fshell",
        description: "fshell supports a rich type system: string (\"hello\"), int (42), float (3.14), bool (true/false), null, datetime, record (key-value map), and list (ordered collection). Types are dynamic — values carry their type at runtime.",
        syntax: "<value>  // type is inferred",
        examples: &[
            Example {
                input: "let s = \"hello\"",
                explanation: "String value.",
            },
            Example {
                input: "let n = 42",
                explanation: "Integer value.",
            },
            Example {
                input: "let b = true",
                explanation: "Boolean value.",
            },
            Example {
                input: "let rec = { name: \"fshell\", ver: 1 }",
                explanation: "Record/map value.",
            },
            Example {
                input: "let list = [1, 2, 3]",
                explanation: "List value.",
            },
        ],
        related: &["expressions", "variables"],
    },
    HelpTopic {
        name: "capabilities",
        category: HelpCategory::Security,
        summary: "Capability security model",
        description: "fshell uses a capability-based security model where every operation (file read, network connect, process spawn) requires a capability token. By default, capabilities are auto-granted silently with audit logging — no prompts. Use `with caps()` to explicitly scope capabilities for a block, or use the `strict` builtin when running untrusted scripts.\n\nIn strict mode (`strict on`, `strict COMMAND`, or `fsh --strict`) every capability the session does not hold prompts interactively:\n  [g] Grant once — allows it for this session\n  [a] Grant always — allows it and saves it to caps.json in the configuration directory\n  [d] Deny (default) — refuses the request\n\nUse `caps-audit` to view active capabilities and audit log entries.",
        syntax: "with caps( <tag>, ... ) { <commands> }\nstrict <command> [args...]",
        examples: &[
            Example {
                input: "caps-audit",
                explanation: "List all active capabilities and audit log.",
            },
            Example {
                input: "strict ls /etc",
                explanation: "Run ls under strict mode (prompts for non-granted capabilities).",
            },
        ],
        related: &["with-caps", "strict"],
    },
    HelpTopic {
        name: "with-caps",
        category: HelpCategory::Security,
        summary: "Grant capabilities to a scope",
        description: "The `with caps()` construct temporarily elevates security capabilities for a block of code. Capability tags specify what is being granted: file read/write, network access, environment access, or process spawning. Capabilities are automatically revoked when the block exits.\n\nEach argument is a capability value (net.all, process.spawn, or one made by fs-read and the other capability commands), a list of them, or a tag as text: fs.read[:<path>], fs.write[:<path>], net.all, net.<host-glob>, env.read:<glob>, env.write:<glob>, process.spawn[:<glob>].",
        syntax: "with caps( <tag>, ... ) { <commands> }",
        examples: &[
            Example {
                input: "with caps(\"fs.read:/etc\") { ls /etc }",
                explanation: "Grant read access to /etc for a single command.",
            },
            Example {
                input: "with caps(\"fs.read:.\", \"fs.write:out\") { ls | map name | limit 5 }",
                explanation: "Grant read and scoped write capabilities.",
            },
        ],
        related: &["capabilities"],
    },
    HelpTopic {
        name: "jobs-system",
        category: HelpCategory::Concepts,
        summary: "Job control: background processes",
        description: "fshell supports job control similar to POSIX shells. Commands followed by & run in the background. Ctrl+Z suspends the foreground job. Use jobs, fg, and bg to manage running and suspended jobs. Each job gets a numeric ID.",
        syntax: "<command> &   |   Ctrl+Z   |   jobs   |   fg [id]   |   bg [id]",
        examples: &[
            Example {
                input: "sleep 30 &",
                explanation: "Start a command in the background.",
            },
            Example {
                input: "jobs",
                explanation: "List all jobs with their IDs.",
            },
            Example {
                input: "fg 1",
                explanation: "Bring job #1 to the foreground.",
            },
        ],
        related: &["jobs", "fg", "bg"],
    },
    HelpTopic {
        name: "environment",
        category: HelpCategory::Concepts,
        summary: "Environment variables and scope",
        description: "Environment variables are key-value string pairs inherited from the parent process. Use export to set new variables and env to view them. Variables set with export are available to spawned subprocesses.",
        syntax: "export KEY VALUE  |  env",
        examples: &[
            Example {
                input: "export PATH /usr/local/bin:$PATH",
                explanation: "Prepend a directory to PATH.",
            },
            Example {
                input: "env",
                explanation: "Print all environment variables.",
            },
        ],
        related: &["export", "env"],
    },
    HelpTopic {
        name: "startup",
        category: HelpCategory::Concepts,
        summary: "Startup files and configuration",
        description: "A command (`fsh -c`) or script runs no startup file unless started with --login or -i. A login shell sources /etc/profile, the first of ~/.bash_profile, ~/.bash_login and ~/.profile, then ~/.zprofile. An interactive shell first applies the options saved in ~/.config/fsh/settings.toml, then sources the host rc files the host_rc option names, the functions saved with funcsave, defines the saved aliases, sources ~/.config/fsh/init.fsh and registers the saved hooks. init.fsh is yours: the shell only reads it, and saves what you ask with --save to settings.toml. $options holds every option's current value.",
        syntax: "Run automatically on shell start.",
        examples: &[
            Example {
                input: "cat ~/.config/fsh/init.fsh",
                explanation: "View the startup script to see what runs on shell start.",
            },
            Example {
                input: "config set --save host_rc \"~/.bashrc\"",
                explanation: "Also source ~/.bashrc in every later interactive shell.",
            },
        ],
        related: &["environment", "export", "config", "setopt"],
    },
    HelpTopic {
        name: "mutability",
        category: HelpCategory::Language,
        summary: "Variable reassignment and mutation",
        description: "Variables bound with 'let' can be reassigned or mutated using assignment (=) and compound assignment (+=, -=, *=, /=) operators. Variables can also be evaluated by writing their bare name.",
        syntax: "<name> = <expr>  |  <name> += <expr>  |  <name> -= <expr>  |  <name> *= <expr>  |  <name> /= <expr>",
        examples: &[
            Example {
                input: "let a = 10",
                explanation: "Declare variable a.",
            },
            Example {
                input: "a = 5",
                explanation: "Reassign variable a to 5.",
            },
            Example {
                input: "a += 3",
                explanation: "Add 3 to variable a (a becomes 8).",
            },
            Example {
                input: "a",
                explanation: "Print the current value of variable a.",
            },
        ],
        related: &["environment"],
    },
    HelpTopic {
        name: "source",
        category: HelpCategory::Language,
        summary: "Execute a script file in the current scope",
        description: "Loads and executes an fshell script file (.fsh) in the current shell environment. All variables, functions, and aliases defined in the script become available in the current session. The script runs with the current capability context.",
        syntax: "source <path>",
        examples: &[
            Example {
                input: "source ~/.config/fsh/init.fsh",
                explanation: "Re-source the init script to apply changes.",
            },
            Example {
                input: "source ./utils.fsh",
                explanation: "Load utility functions from a local script.",
            },
        ],
        related: &["reload", "startup"],
    },
    HelpTopic {
        name: "match",
        category: HelpCategory::Language,
        summary: "Pattern matching expression",
        description: "Match a value against a series of patterns. Each arm has a pattern and an expression. The first matching arm's expression is evaluated and returned. Supports literal patterns, map patterns with field destructuring, and wildcard (_). Arms are separated by commas.",
        syntax: "match <expr> { <pattern> => <expr>, ... }",
        examples: &[
            Example {
                input: "let x = 42; match x { 42 => \"answer\", _ => \"unknown\" }",
                explanation: "Match integer against literals with wildcard default.",
            },
            Example {
                input: "let item = {type: \"file\", name: \"a\"}; match item { {type: \"file\", name: n} => n, _ => \"unknown\" }",
                explanation: "Destructure a map and bind fields to variables.",
            },
        ],
        related: &["types", "expressions"],
    },
    HelpTopic {
        name: "while",
        category: HelpCategory::Language,
        summary: "Loop while a condition is true",
        description: "Repeatedly execute a block of statements as long as the condition expression evaluates to true. The condition is evaluated before each iteration. Returns null — loops are used for side effects.",
        syntax: "while <condition> { <statements> }",
        examples: &[Example {
            input: "let i = 0; while i < 5 { echo \"{i}\"; i = i + 1 }",
            explanation: "Count from 0 to 4.",
        }],
        related: &["expressions", "if"],
    },
    HelpTopic {
        name: "if",
        category: HelpCategory::Language,
        summary: "Conditional expression",
        description: "Evaluate one of two branches based on a boolean condition. if/else is expression-oriented in fshell — it produces a value. Supports chaining via else if. If the false branch is omitted and the condition is false, returns null.",
        syntax: "if <condition> { <expr> } else { <expr> }",
        examples: &[
            Example {
                input: "let size = 2048; let is_large = if size > 1000 { true } else { false }",
                explanation: "Assign based on a condition.",
            },
            Example {
                input: "let x = 5; let cat = if x > 0 { \"positive\" } else if x < 0 { \"negative\" } else { \"zero\" }",
                explanation: "Chained conditions with else if.",
            },
        ],
        related: &["while", "expressions", "match"],
    },
    HelpTopic {
        name: "functions",
        category: HelpCategory::Language,
        summary: "Define reusable functions with fn",
        description: "Define named functions that encapsulate reusable pipeline logic. Functions take the parameters they declare, return values, and be composed in pipelines.\n\nFunction bodies are blocks of shell statements. Functions capture their enclosing scope's variables at definition time and can reference them when called.",
        syntax: "fn <name>(<arg1>, <arg2>, ...) { <body> }",
        examples: &[
            Example {
                input: "fn greet(name) { echo \"Hello, {name}!\" }",
                explanation: "Define a function with a parameter.",
            },
            Example {
                input: "fn large-files { ls | filter size > 1000 }",
                explanation: "Define a pipeline function.",
            },
            Example {
                input: "greet world",
                explanation: "Call a user-defined function.",
            },
        ],
        related: &["variables", "pipeline", "return", "source"],
    },
    HelpTopic {
        name: "for",
        category: HelpCategory::Language,
        summary: "Iterate over values with for-in loops",
        description: "Loop over elements in a list or pipeline output, binding each element to a variable. The loop body executes once per element.\n\nSupports iterating over inline lists, range expressions, and pipeline output.",
        syntax: "for <var> in <expr> { <body> }",
        examples: &[
            Example {
                input: "for server in [\"srv-1\", \"srv-2\"] { echo \"pinging {server}\" }",
                explanation: "Iterate over a list.",
            },
            Example {
                input: "for f in (ls) { echo $f }",
                explanation: "Iterate over pipeline output.",
            },
        ],
        related: &["while", "break", "continue", "pipeline", "variables"],
    },
    HelpTopic {
        name: "loop-control",
        category: HelpCategory::Language,
        summary: "Exit or skip loop iterations with break and continue",
        description: "Control loop execution from within the loop body.\n\n  break     — Exit the nearest enclosing loop immediately.\n  continue  — Skip the rest of the current iteration and proceed to the next one.\n\nBoth apply to while and for loops.",
        syntax: "break [<count>] | continue",
        examples: &[
            Example {
                input: "for i in {1..3} { if $i == 2 { break } }",
                explanation: "Exit the loop when i equals 2.",
            },
            Example {
                input: "for i in {1..3} { if $i == 2 { continue }; echo $i }",
                explanation: "Skip the value 2, printing only 1 and 3.",
            },
        ],
        related: &["for", "while", "if"],
    },
    HelpTopic {
        name: "return",
        category: HelpCategory::Language,
        summary: "Return a value from a function",
        description: "Exit the current function and optionally return a value to the caller. When used outside a function, return exits the current script or source evaluation.\n\nThe returned value becomes the function's output in the pipeline.",
        syntax: "return [<value>]",
        examples: &[
            Example {
                input: "fn is-big(size) { if size > 1000 { return true } }",
                explanation: "Return early from a function based on a condition.",
            },
            Example {
                input: "fn add(a, b) { return a + b }",
                explanation: "Return the sum of two arguments.",
            },
        ],
        related: &["functions", "source", "try-catch"],
    },
    HelpTopic {
        name: "every",
        category: HelpCategory::Language,
        summary: "Execute a block on a timer",
        description: "Run a block of code repeatedly at a fixed interval (`s`, `m` or `h`). The block is a loop body: `continue` waits for the next tick and `break` ends the loop; Ctrl+C cancels it. To recompute a value whenever the files it reads change, declare a reactive cell instead (`$= live = ls src`).",
        syntax: "every <duration> { <body> }",
        examples: &[Example {
            input: "every 5s { help }",
            explanation: "Rerun the block every 5 seconds.",
        }],
        related: &["reactive-cells", "reactive-cell-every"],
    },
    HelpTopic {
        name: "reactive-cell-every",
        category: HelpCategory::Language,
        summary: "Declare a periodic reactive cell with $= every",
        description: "Declare a reactive cell that recalculates on a timer, combining the $= reactive syntax with periodic execution. The cell's value is recomputed at the specified interval.\n\nSyntax: $= <name> = every <duration> { <body> }\n\nUnlike a plain $= cell (which recalculates when its inputs change), $= every cells recalculate unconditionally on a timer.",
        syntax: "$= <name> = every <duration> { <body> }",
        examples: &[Example {
            input: "$= disk_free = every 10s { df | filter mount == \"/\" | map available }",
            explanation: "A cell that is recomputed every ten seconds.",
        }],
        related: &["reactive-cells", "every", "unsafe-blocks", "variables"],
    },
    HelpTopic {
        name: "@yaml",
        category: HelpCategory::Pipeline,
        summary: "YAML serialization boundary",
        description: "A bidirectional serialization format boundary operator. @yaml serializes pipeline values to YAML or deserializes YAML input into structured shell records. Supports nested maps and lists.",
        syntax: "| @yaml",
        examples: &[Example {
            input: "ls | @yaml",
            explanation: "Output directory listing as YAML.",
        }],
        related: &["@json", "@msgpack", "@text"],
    },
    HelpTopic {
        name: "@msgpack",
        category: HelpCategory::Pipeline,
        summary: "MessagePack serialization boundary",
        description: "A bidirectional binary serialization format boundary operator. @msgpack serializes pipeline values to MessagePack binary format or deserializes MessagePack input into structured shell records. More compact than JSON.",
        syntax: "| @msgpack",
        examples: &[Example {
            input: "ls | @msgpack",
            explanation: "Output directory listing as MessagePack binary.",
        }],
        related: &["@json", "@yaml", "@text"],
    },
    HelpTopic {
        name: "@text",
        category: HelpCategory::Pipeline,
        summary: "Plain text serialization boundary",
        description: "A unidirectional serialization format boundary operator. @text converts pipeline values to plain text strings: a record becomes one JSON object per line, a list one item per line, and every other value its string representation.",
        syntax: "| @text",
        examples: &[
            Example {
                input: "ls | map name | @text",
                explanation: "Output file names as plain text lines.",
            },
            Example {
                input: "cat README.md | @text",
                explanation: "Read a file as plain text pipeline data.",
            },
        ],
        related: &["@json", "@yaml", "@msgpack"],
    },
    HelpTopic {
        name: "@csv",
        category: HelpCategory::Pipeline,
        summary: "CSV serialization boundary",
        description: "A bidirectional CSV serialization boundary operator. Parses CSV text from stdin into structured Val::Map records, or serializes structured data back to CSV format. Type coercion is applied: numeric strings become Int/Float values, empty fields become Null. When writing, the header names every field the records carry, in the order they first name it, and a record that lacks a field leaves its cell empty.",
        syntax: "| @csv",
        examples: &[Example {
            input: "echo $'name,size\\nmain.rs,14230' | @csv",
            explanation: "Parses the header and one row into a record with 'name' and 'size' fields.",
        }],
        related: &["@json", "@table", "@bar"],
    },
    HelpTopic {
        name: "@table",
        category: HelpCategory::Pipeline,
        summary: "ASCII table renderer",
        description: "Renders structured data as an aligned ASCII table with column headers. Collects all pipeline records, determines column widths, and formats output as a readable table. Supports up to 100,000 records.",
        syntax: "| @table",
        examples: &[Example {
            input: "ls | @table",
            explanation: "Render directory listing as an ASCII table.",
        }],
        related: &["@json", "@bar", "@csv"],
    },
    HelpTopic {
        name: "@bar",
        category: HelpCategory::Pipeline,
        summary: "Horizontal bar chart renderer",
        description: "Renders numeric data as a horizontal bar chart with unicode block characters. The first string field becomes the label, the first numeric field determines bar length. Bars are sorted by value descending.",
        syntax: "| @bar",
        examples: &[Example {
            input: "ls | map name size | sort size desc | limit 5 | @bar",
            explanation: "Show the five largest entries as a bar chart.",
        }],
        related: &["@table", "chart", "@csv"],
    },
];
