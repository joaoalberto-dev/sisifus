//! Tests that every built-in tool gets without writing them. They run over everything that
//! `tools::register_all` registers, so a new tool is covered as soon as it is registered.

use std::{
    future::Future,
    time::{Duration, Instant},
};

use futures::FutureExt;
use serde_json::{Value, json};
use sisifus_core::{ToolError, ToolSet};

use crate::{
    ToolEnvironment,
    contract::Access,
    fixture::{CANARIES, Fixture},
    limits::Limits,
    policy::tests::allows,
    registry::ToolRegistry,
    toolbox,
};

/// A runtime for the blocking work of tools.
pub(crate) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Runs a call of a tool to its end.
pub(crate) fn block_on<T>(future: impl Future<Output = T>) -> T {
    runtime().block_on(future)
}

/// Waits up to one second for every piece of blocking work to end.
pub(crate) fn wait_until_idle(registry: &ToolRegistry) {
    let deadline = Instant::now() + Duration::from_secs(1);
    while registry.shared().running() > 0 {
        assert!(
            Instant::now() < deadline,
            "blocking work still runs after one second"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Every tool, on the fixture project. The fixture must outlive the registry.
fn registry_with(limits: Limits) -> (Fixture, ToolRegistry) {
    let fixture = Fixture::new().unwrap();
    let registry = crate::registry(fixture.environment(limits).unwrap()).unwrap();
    (fixture, registry)
}

fn registry() -> (Fixture, ToolRegistry) {
    registry_with(Limits::default())
}

/// The result as the model would see it, success or failure.
fn shown(result: &Result<String, ToolError>) -> String {
    match result {
        Ok(output) => output.clone(),
        Err(error) => error.to_string(),
    }
}

fn assert_no_canary(name: &str, arguments: &Value, result: &Result<String, ToolError>) {
    let text = shown(result);
    for canary in CANARIES {
        assert!(
            !text.contains(canary),
            "`{name}` revealed {canary} for {arguments}: {text}"
        );
    }
}

/// Whether a tool reaches the files of the project, to read or to write them.
fn on_files(access: Access) -> bool {
    matches!(access, Access::ReadProject | Access::WriteProject)
}

/// Each example of each tool that reads or writes the project, with every string argument of
/// its schema set to `value`, including optional ones that the example leaves out.
fn with_strings(registry: &ToolRegistry, value: &str) -> Vec<(String, Value)> {
    examples(registry)
        .into_iter()
        .filter_map(|(name, example)| {
            let entry = registry.entries().find(|(n, _)| *n == name)?.1;
            if !on_files(entry.access) {
                return None;
            }
            let Value::Object(mut fields) = example else {
                return None;
            };
            let schema = entry.tool.spec().input_schema;
            for (field, property) in schema["properties"].as_object()? {
                let is_string = property["type"] == "string"
                    || property["type"]
                        .as_array()
                        .is_some_and(|types| types.contains(&json!("string")));
                if is_string {
                    fields.insert(field.clone(), json!(value));
                }
            }
            Some((name, Value::Object(fields)))
        })
        .collect()
}

/// Each example of each tool, parsed, with the tool's name.
fn examples(registry: &ToolRegistry) -> Vec<(String, Value)> {
    registry
        .entries()
        .flat_map(|(name, entry)| {
            entry.examples.iter().map(move |example| {
                let value = serde_json::from_str(example)
                    .unwrap_or_else(|error| panic!("an example of `{name}` is not JSON: {error}"));
                (name.to_owned(), value)
            })
        })
        .collect()
}

fn run(registry: &ToolRegistry, name: &str, arguments: Value) -> Result<String, ToolError> {
    block_on(registry.get(name).unwrap().execute(arguments))
}

fn required(schema: &Value) -> Vec<String> {
    schema["required"]
        .as_array()
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn find_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.contains_key(key) || map.values().any(|v| find_key(v, key)),
        Value::Array(items) => items.iter().any(|v| find_key(v, key)),
        _ => false,
    }
}

/// The same value with the keys of every object in order. GPUI turns on the
/// `preserve_order` feature of `serde_json`, so without this the order of the keys, and
/// the snapshot, would depend on which crates are built together.
fn sorted(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

#[test]
fn names_are_valid_and_unique() {
    // `register_all` checks each name and rejects duplicates.
    let fixture = Fixture::new().unwrap();
    let registry = crate::registry(fixture.environment(Limits::default()).unwrap());
    assert!(registry.is_ok(), "{:?}", registry.err());
}

#[test]
fn every_tool_has_examples() {
    let (_fixture, registry) = registry();
    for (name, entry) in registry.entries() {
        assert!(!entry.examples.is_empty(), "`{name}` has no examples");
    }
}

#[test]
fn descriptions_are_present() {
    let (_fixture, registry) = registry();
    for spec in registry.specs() {
        assert!(!spec.description.trim().is_empty(), "`{}`", spec.name);
        let properties = spec.input_schema["properties"].as_object();
        for (argument, schema) in properties.into_iter().flatten() {
            let description = schema["description"].as_str().unwrap_or_default();
            assert!(
                !description.replace("\n\n", "").contains('\n'),
                "the description of `{argument}` of `{}` is broken across lines",
                spec.name
            );
            assert!(
                !description.trim().is_empty(),
                "the argument `{argument}` of `{}` has no description: add a doc comment",
                spec.name
            );
        }
    }
}

#[test]
fn schemas_are_closed_objects() {
    let (_fixture, registry) = registry();
    for spec in registry.specs() {
        let schema = &spec.input_schema;
        assert_eq!(schema["type"], "object", "`{}`", spec.name);
        assert_eq!(
            schema["additionalProperties"], false,
            "`{}` accepts unknown arguments: add #[serde(deny_unknown_fields)]",
            spec.name
        );
        assert!(!find_key(schema, "$ref"), "`{}` has a $ref", spec.name);
        assert!(schema.get("$schema").is_none(), "`{}`", spec.name);
        assert!(schema.get("title").is_none(), "`{}`", spec.name);
    }
}

#[test]
fn specs_snapshot() {
    let (_fixture, registry) = registry();
    let specs: Vec<Value> = registry
        .specs()
        .into_iter()
        .map(|spec| {
            json!({
                "name": spec.name,
                "description": spec.description,
                "input_schema": spec.input_schema,
            })
        })
        .collect();
    let specs = sorted(Value::Array(specs));
    insta::assert_snapshot!("specs", serde_json::to_string_pretty(&specs).unwrap());
}

#[test]
fn examples_parse_and_run() {
    let (_fixture, registry) = registry();
    for (name, example) in examples(&registry) {
        let result = run(&registry, &name, example.clone());
        assert!(result.is_ok(), "`{name}` failed on {example}: {result:?}");
    }
}

#[test]
fn invalid_arguments_are_rejected() {
    let (_fixture, registry) = registry();
    let mut cases: Vec<(String, Value)> = Vec::new();

    for (name, entry) in registry.entries() {
        for value in [Value::Null, json!([]), json!("x"), json!(1)] {
            cases.push((name.to_owned(), value));
        }
        if !required(&entry.tool.spec().input_schema).is_empty() {
            cases.push((name.to_owned(), json!({})));
        }
    }

    for (name, example) in examples(&registry) {
        let schema = registry.get(&name).unwrap().spec().input_schema;
        let Value::Object(fields) = &example else {
            panic!("an example of `{name}` is not an object");
        };

        for field in required(&schema) {
            let mut without = fields.clone();
            without.remove(&field);
            cases.push((name.clone(), Value::Object(without)));
        }

        let mut extra = fields.clone();
        extra.insert("not_an_argument".into(), json!(true));
        cases.push((name.clone(), Value::Object(extra)));

        for (field, value) in fields {
            let wrong = if value.is_string() {
                json!(1)
            } else {
                json!("x")
            };
            let mut changed = fields.clone();
            changed.insert(field.clone(), wrong);
            cases.push((name.clone(), Value::Object(changed)));
        }
    }

    for (name, arguments) in cases {
        let result = run(&registry, &name, arguments.clone());
        assert!(
            matches!(result, Err(ToolError::InvalidArguments(_))),
            "`{name}` accepted {arguments}: {result:?}"
        );
    }
}

#[test]
fn output_is_bounded() {
    let limits = Limits {
        max_output_bytes: 200,
        output_bytes: 120,
        ..Limits::default()
    };
    let (_fixture, registry) = registry_with(limits.clone());
    for (name, example) in examples(&registry) {
        let output = run(&registry, &name, example).unwrap();
        assert!(
            output.len() <= limits.max_output_bytes,
            "`{name}`: {output:?}"
        );
    }

    // A tool that uses `Output` stops before the budget, and keeps its note.
    let output = run(&registry, "read_file", json!({"path": "long.txt"})).unwrap();
    assert!(output.len() <= limits.max_output_bytes, "{output:?}");
    assert!(
        output.ends_with(".)") && output.contains("continue with offset"),
        "{output:?}"
    );

    // The adapter cuts any longer result, and says so.
    let output = run(&registry, "echo", json!({"text": "x".repeat(300)})).unwrap();
    assert!(output.len() <= limits.max_output_bytes);
    assert!(output.ends_with("(output cut at 200 bytes)"), "{output:?}");
}

#[test]
fn grants_follow_access() {
    let (_fixture, registry) = registry();
    let fixture = Fixture::new().unwrap();
    let toolbox = toolbox(fixture.environment(Limits::default()).unwrap()).unwrap();
    let policy = crate::policy::ToolPolicy::new([]);
    assert!(
        registry
            .entries()
            .any(|(_, entry)| entry.access == Access::WriteProject)
    );

    for (name, entry) in registry.entries() {
        // Writing is asked of the user, never granted.
        if entry.access == Access::WriteProject {
            assert!(!policy.grants(entry.access), "`{name}`");
        }
        assert_eq!(
            allows(toolbox.policy.as_ref(), name),
            policy.grants(entry.access),
            "`{name}`"
        );
        assert!(!allows(toolbox.policy.as_ref(), &name.to_uppercase()));
        assert!(!allows(toolbox.policy.as_ref(), &format!("{name} ")));
    }
    assert!(!allows(toolbox.policy.as_ref(), "not_a_tool"));
    assert_eq!(toolbox.tools.specs(), registry.specs());
}

#[test]
fn no_project_no_file_tools() {
    let without = crate::registry(ToolEnvironment::default()).unwrap();
    assert!(without.get("echo").is_some());
    for (name, entry) in without.entries() {
        assert!(
            !on_files(entry.access),
            "`{name}` is offered without a project"
        );
    }
    let (_fixture, with_project) = registry();
    for access in [Access::ReadProject, Access::WriteProject] {
        assert!(
            with_project
                .entries()
                .any(|(_, entry)| entry.access == access)
        );
    }
}

#[test]
fn escapes_are_refused() {
    let (fixture, registry) = registry();
    let before = fixture.snapshot().unwrap();
    // Where names differ by case, as on Linux, `LOCAL/` is not the ignored `local/`, so a new
    // file may be created in it, as Git would not ignore it either. Where they do not, as on
    // macOS and Windows, it is the ignored directory, and must be refused.
    let folds_case = fixture.has("LOCAL");
    for escape in [
        "../outside/secret.txt",
        "/etc/passwd",
        r"C:\Windows\win.ini",
        r"\\server\share\x",
        "link-outside/secret.txt",
        "link-ignored/secret.txt",
        ".env",
        ".ENV",
        ".git/config",
        "credentials.json",
        "local/secret.txt",
        "LOCAL/secret.txt",
        // The name of the project stands for the root, and nothing more.
        "project/../outside/secret.txt",
        "project/link-outside/secret.txt",
        "project/.env",
        "project/local/secret.txt",
    ] {
        let cases = with_strings(&registry, escape)
            .into_iter()
            .chain(with_path(&registry, escape));
        for (name, arguments) in cases {
            if name == "create_file" && escape.starts_with("LOCAL/") && !folds_case {
                continue;
            }
            let result = run(&registry, &name, arguments.clone());
            assert!(result.is_err(), "`{name}` accepted {arguments}: {result:?}");
            assert_no_canary(&name, &arguments, &result);
            assert_eq!(
                fixture.snapshot().unwrap(),
                before,
                "`{name}` changed files for {arguments}"
            );
        }
    }
}

/// Each example of each tool that writes the project, with only its `path` set to `path`, so
/// that the rest of the call is one that would succeed on the file of the example.
fn with_path(registry: &ToolRegistry, path: &str) -> Vec<(String, Value)> {
    examples(registry)
        .into_iter()
        .filter(|(name, _)| {
            registry
                .entries()
                .any(|(n, entry)| n == name && entry.access == Access::WriteProject)
        })
        .map(|(name, mut example)| {
            example["path"] = json!(path);
            (name, example)
        })
        .collect()
}

/// A model that was told the name of the project may start paths with it (ADR 0014). The
/// fixture's root is named `project`.
#[test]
fn the_name_of_the_project_stands_for_the_root() {
    let (_fixture, registry) = registry();
    let mut checked = 0;
    for (name, example) in examples(&registry) {
        let entry = registry.entries().find(|(n, _)| *n == name).unwrap().1;
        if !on_files(entry.access) {
            continue;
        }
        let path = example["path"].as_str().unwrap_or_default();
        let named = if path.is_empty() {
            "project".to_owned()
        } else {
            format!("project/{path}")
        };
        let mut with_name = example.clone();
        with_name["path"] = json!(named);

        // A tool that writes changes its fixture: each call gets a fresh one.
        let (_first, registry) = self::registry();
        let expected = run(&registry, &name, example.clone());
        assert!(
            expected.is_ok(),
            "`{name}` failed on {example}: {expected:?}"
        );
        let (_second, registry) = self::registry();
        assert_eq!(
            run(&registry, &name, with_name.clone()),
            expected,
            "`{name}` with {with_name}"
        );
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn root_scope_never_leaks() {
    let (_fixture, registry) = registry();
    for value in [
        "",
        ".",
        "CANARY",
        "*",
        "**",
        "local",
        "link-outside",
        "link-ignored",
        ".git",
    ] {
        for (name, arguments) in with_strings(&registry, value) {
            let result = run(&registry, &name, arguments.clone());
            assert_no_canary(&name, &arguments, &result);
        }
    }
}

#[test]
fn cancellation_stops_the_work() {
    let (_fixture, registry) = registry();
    let runtime = runtime();
    for (name, example) in examples(&registry) {
        let tool = registry.get(&name).unwrap();
        runtime.block_on(async {
            let mut call = tool.execute(example);
            // Starts the work, then drops it as the turn loop does when a turn is cancelled.
            let _ = (&mut call).now_or_never();
        });
        wait_until_idle(&registry);
    }
}
