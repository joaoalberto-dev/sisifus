//! Checks the dependencies between the crates of the workspace.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;
use serde_json::Value;

const ADR: &str = "See docs/adr/0001-workspace-structure.md.";
const PREFIX: &str = "sisifus-";
const CORE: &str = "sisifus-core";

/// What each crate may depend on inside the workspace. Covers normal, dev and build
/// dependencies.
const ALLOWED: &[(&str, &[&str])] = &[
    (CORE, &[]),
    ("sisifus-platform", &[]),
    ("sisifus-providers", &[CORE]),
    ("sisifus-tools", &[CORE, "sisifus-platform"]),
    ("sisifus-store", &[CORE, "sisifus-platform"]),
    (
        "sisifus-config",
        &[CORE, "sisifus-platform", "sisifus-providers"],
    ),
    ("sisifus-cli", BINARY_DEPENDENCIES),
    ("sisifus-ui", BINARY_DEPENDENCIES),
];
const BINARY_DEPENDENCIES: &[&str] = &[
    CORE,
    "sisifus-config",
    "sisifus-platform",
    "sisifus-providers",
    "sisifus-store",
    "sisifus-tools",
];

/// The tokio features that perform I/O.
const IO_FEATURES: &[&str] = &["fs", "full", "net", "process"];

/// Checks the output of `cargo metadata`. Returns one message per violation.
pub(crate) fn check(metadata: &Value) -> anyhow::Result<Vec<String>> {
    let mut violations = Vec::new();
    let packages = array(metadata, "packages")?;

    for package in packages {
        let name = string(package, "name")?;
        if !name.starts_with(PREFIX) {
            continue;
        }
        let Some((_, allowed)) = ALLOWED.iter().find(|(known, _)| *known == name) else {
            violations.push(format!(
                "{name} has no place in the dependency graph yet. Decide what it may depend on \
                 and add it to ALLOWED in xtask/src/arch.rs and to the ADR. {ADR}"
            ));
            continue;
        };
        for dependency in array(package, "dependencies")? {
            let target = string(dependency, "name")?;
            if target.starts_with(PREFIX) && !allowed.contains(&target) {
                violations.push(format!(
                    "{name} must not depend on {target}. Dependencies point towards {CORE}, so \
                     that the domain can be tested and reused without the outer layers. {ADR}"
                ));
            }
            if name == CORE && target == "tokio" {
                for feature in array(dependency, "features")? {
                    if feature.as_str().is_some_and(|f| IO_FEATURES.contains(&f)) {
                        violations.push(format!(
                            "{CORE} must not enable the tokio feature {feature}. It performs no \
                             I/O: whatever it needs arrives through its traits. {ADR}"
                        ));
                    }
                }
            }
        }
    }

    violations.extend(check_core_tree(metadata, packages)?);
    Ok(violations)
}

/// Looks at everything core pulls in, however indirectly.
fn check_core_tree(metadata: &Value, packages: &[Value]) -> anyhow::Result<Vec<String>> {
    let mut names = BTreeMap::new();
    for package in packages {
        names.insert(string(package, "id")?, string(package, "name")?);
    }
    let mut dependencies = BTreeMap::new();
    for node in array(&metadata["resolve"], "nodes")? {
        dependencies.insert(string(node, "id")?, array(node, "dependencies")?);
    }
    let core = names
        .iter()
        .find_map(|(id, name)| (*name == CORE).then_some(*id))
        .with_context(|| format!("{CORE} is not in the workspace"))?;

    let mut seen = BTreeSet::from([core]);
    let mut pending = vec![(core, CORE.to_owned())];
    let mut violations = Vec::new();
    while let Some((id, path)) = pending.pop() {
        for dependency in dependencies.get(id).copied().unwrap_or_default() {
            let dependency = dependency.as_str().context("a package id is not text")?;
            if !seen.insert(dependency) {
                continue;
            }
            let name = names
                .get(dependency)
                .with_context(|| format!("unknown package {dependency}"))?;
            let path = format!("{path} -> {name}");
            if name.starts_with(PREFIX) || name.starts_with("gpui") {
                violations.push(format!(
                    "{CORE} must not reach {name}, but does: {path}. The domain has to work \
                     without a UI and without the outer layers. {ADR}"
                ));
            } else {
                pending.push((dependency, path));
            }
        }
    }
    Ok(violations)
}

fn array<'a>(value: &'a Value, key: &str) -> anyhow::Result<&'a [Value]> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("cargo metadata has no list `{key}`"))
}

fn string<'a>(value: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    value[key]
        .as_str()
        .with_context(|| format!("cargo metadata has no text `{key}`"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Builds metadata from `(package, dependencies)` pairs.
    fn metadata(packages: &[(&str, &[&str])]) -> Value {
        let dependency = |name: &&str| json!({"name": name, "features": []});
        json!({
            "packages": packages.iter().map(|(name, dependencies)| json!({
                "id": name,
                "name": name,
                "dependencies": dependencies.iter().map(dependency).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "resolve": {"nodes": packages.iter().map(|(name, dependencies)| json!({
                "id": name,
                "dependencies": dependencies,
            })).collect::<Vec<_>>()},
        })
    }

    fn assert_single_violation(metadata: &Value, expected: &str) {
        let violations = check(metadata).unwrap();
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains(expected), "{violations:?}");
        assert!(violations[0].contains("docs/adr/0001"));
    }

    #[test]
    fn allowed_edges_pass() {
        let metadata = metadata(&[
            ("serde", &[]),
            (CORE, &["serde"]),
            ("sisifus-store", &[CORE]),
            ("sisifus-cli", &[CORE, "sisifus-store"]),
        ]);
        assert_eq!(check(&metadata).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn edges_between_siblings_fail() {
        let metadata = metadata(&[
            (CORE, &[]),
            ("sisifus-providers", &[]),
            ("sisifus-tools", &["sisifus-providers"]),
        ]);
        assert_single_violation(
            &metadata,
            "sisifus-tools must not depend on sisifus-providers",
        );
    }

    #[test]
    fn core_must_not_reach_gpui_indirectly() {
        let metadata = metadata(&[(CORE, &["helper"]), ("helper", &["gpui"]), ("gpui", &[])]);
        assert_single_violation(&metadata, "sisifus-core -> helper -> gpui");
    }

    #[test]
    fn crates_missing_from_the_table_fail() {
        let metadata = metadata(&[(CORE, &[]), ("sisifus-new", &[])]);
        assert_single_violation(&metadata, "sisifus-new has no place");
    }

    #[test]
    fn core_must_not_enable_tokio_io() {
        let mut metadata = metadata(&[(CORE, &["tokio"]), ("tokio", &[])]);
        metadata["packages"][0]["dependencies"][0]["features"] = json!(["sync", "net"]);
        assert_single_violation(&metadata, "tokio feature \"net\"");
    }
}
