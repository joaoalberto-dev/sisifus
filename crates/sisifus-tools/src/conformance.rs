//! Tests that every built-in tool gets without writing them. They run over everything that
//! `tools::register_all` registers, so a new tool is covered as soon as it is registered.

use futures::executor::block_on;
use serde_json::{Value, json};
use sisifus_core::{ToolError, ToolSet};

use crate::{
    ToolEnvironment, limits::Limits, policy::tests::allows, registry::ToolRegistry, toolbox,
};

fn registry_with(limits: Limits) -> ToolRegistry {
    crate::registry(ToolEnvironment { limits }).unwrap()
}

fn registry() -> ToolRegistry {
    registry_with(Limits::default())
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
    let registry = crate::registry(ToolEnvironment::default());
    assert!(registry.is_ok(), "{:?}", registry.err());
}

#[test]
fn every_tool_has_examples() {
    for (name, entry) in registry().entries() {
        assert!(!entry.examples.is_empty(), "`{name}` has no examples");
    }
}

#[test]
fn descriptions_are_present() {
    for spec in registry().specs() {
        assert!(!spec.description.trim().is_empty(), "`{}`", spec.name);
        let properties = spec.input_schema["properties"].as_object();
        for (argument, schema) in properties.into_iter().flatten() {
            let description = schema["description"].as_str().unwrap_or_default();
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
    for spec in registry().specs() {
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
    let specs: Vec<Value> = registry()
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
    let registry = registry();
    for (name, example) in examples(&registry) {
        let result = run(&registry, &name, example.clone());
        assert!(result.is_ok(), "`{name}` failed on {example}: {result:?}");
    }
}

#[test]
fn invalid_arguments_are_rejected() {
    let registry = registry();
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
    let max_output_bytes = 40;
    let registry = registry_with(Limits { max_output_bytes });
    for (name, example) in examples(&registry) {
        let output = run(&registry, &name, example).unwrap();
        assert!(output.len() <= max_output_bytes, "`{name}`: {output:?}");
    }

    // A result longer than the limit is cut, and says so.
    let output = run(&registry, "echo", json!({"text": "x".repeat(100)})).unwrap();
    assert!(output.len() <= max_output_bytes);
    assert!(output.ends_with("(output cut at 40 bytes)"), "{output:?}");
}

#[test]
fn grants_follow_access() {
    let registry = registry();
    let toolbox = toolbox(ToolEnvironment::default()).unwrap();
    let policy = crate::policy::AccessPolicy::new([]);

    for (name, entry) in registry.entries() {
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
