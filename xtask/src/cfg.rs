//! Checks that OS-specific code stays in one crate.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context;

const PLATFORM: &str = "sisifus-platform";
const OS_PREDICATES: &[&str] = &["target_family", "target_os", "unix", "windows"];

/// Returns one message per violation.
pub(crate) fn check(root: &Path) -> anyhow::Result<Vec<String>> {
    let mut violations = Vec::new();
    let mut pending = vec![root.join("crates")];
    while let Some(directory) = pending.pop() {
        for path in entries(&directory)? {
            if path.is_dir() {
                if path != root.join("crates").join(PLATFORM) {
                    pending.push(path);
                }
                continue;
            }
            let is_manifest = path.file_name().is_some_and(|name| name == "Cargo.toml");
            if !is_manifest && path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let text = fs::read_to_string(&path)
                .with_context(|| format!("could not read {}", path.display()))?;
            let mut found = os_conditions(&text);
            if is_manifest {
                found.extend(target_tables(&text));
            }
            for (line, condition) in found {
                violations.push(format!(
                    "{}:{line}: `{condition}` is only allowed in {PLATFORM}. Put the difference \
                     behind a function there, so that every other crate behaves the same on every \
                     system. See docs/adr/0007-cross-platform-strategy.md.",
                    path.strip_prefix(root).unwrap_or(&path).display()
                ));
            }
        }
    }
    violations.sort();
    Ok(violations)
}

/// Lists a directory in a stable order.
pub(crate) fn entries(directory: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let context = || format!("could not list {}", directory.display());
    let mut paths = fs::read_dir(directory)
        .with_context(context)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .with_context(context)?;
    paths.sort();
    Ok(paths)
}

/// Finds conditions on the operating system, with their line numbers.
///
/// This reads text, not syntax, so it also reports conditions in comments. That is on
/// purpose: a false alarm is easy to fix, and a missed condition is not noticed.
fn os_conditions(text: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    for (start, _) in text.match_indices("cfg") {
        let is_word_start = text[..start]
            .chars()
            .next_back()
            .is_none_or(|previous| !is_identifier(previous));
        if !is_word_start {
            continue;
        }
        let word_length = text[start..]
            .find(|character| !is_identifier(character))
            .unwrap_or(text.len() - start);
        let word = &text[start..start + word_length];
        let rest = text[start + word_length..].trim_start();
        let line = text[..start].matches('\n').count() + 1;

        match word {
            "cfg" | "cfg_attr" => {
                let rest = rest.strip_prefix('!').unwrap_or(rest).trim_start();
                if let Some(rest) = rest.strip_prefix('(') {
                    let predicate = first_argument(rest);
                    if names_os(predicate) {
                        found.push((line, format!("{word}({})", predicate.trim())));
                    }
                }
            }
            // Its predicates are mixed with code, so it is reported whatever they are.
            "cfg_select" if rest.starts_with('!') => found.push((line, "cfg_select!".into())),
            _ => {}
        }
    }
    found
}

/// Finds manifest tables for one target triple, such as `[target.x86_64-apple-darwin]`.
/// Tables that use `cfg(...)` are found by [`os_conditions`].
fn target_tables(manifest: &str) -> Vec<(usize, String)> {
    manifest
        .lines()
        .enumerate()
        .filter(|(_, line)| line.trim_start().starts_with("[target.") && !line.contains("cfg"))
        .map(|(index, line)| (index + 1, line.trim().to_owned()))
        .collect()
}

/// Returns the text up to the first `,` or `)` that is not nested or quoted.
fn first_argument(text: &str) -> &str {
    let mut depth = 0_usize;
    let mut quoted = false;
    for (index, character) in text.char_indices() {
        match character {
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' => depth += 1,
            ')' | ',' if depth == 0 => return &text[..index],
            ')' => depth -= 1,
            _ => {}
        }
    }
    text
}

fn names_os(predicate: &str) -> bool {
    predicate
        .split('"')
        .step_by(2) // Skips what is between quotes.
        .flat_map(|code| code.split(|character| !is_identifier(character)))
        .any(|word| OS_PREDICATES.contains(&word))
}

fn is_identifier(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_form_of_os_condition() {
        for text in [
            r#"#[cfg(target_os = "linux")]"#,
            "#[cfg(windows)]",
            "#[cfg(unix)]",
            "#![cfg( not( unix ) )]",
            "#[cfg(any(test, all(windows, feature = \"x\")))]",
            "#[cfg(\n    any(\n        windows,\n    )\n)]",
            "if cfg!(windows) {}",
            "#[cfg_attr(target_family = \"unix\", path = \"a.rs\")]",
            "[target.'cfg(windows)'.dependencies]",
            "cfg_select! { windows => {} }",
        ] {
            assert_eq!(os_conditions(text).len(), 1, "{text}");
        }
    }

    #[test]
    fn ignores_other_conditions() {
        for text in [
            "#[cfg(test)]",
            r#"#[cfg(feature = "windows")]"#,
            r#"#[cfg_attr(test, path = "unix.rs")]"#,
            "#[cfg_attr(test, allow(windows))]",
            "let windows = my_cfg(windows);",
            "mod cfg;",
        ] {
            assert_eq!(os_conditions(text), [], "{text}");
        }
    }

    #[test]
    fn reports_the_line() {
        assert_eq!(
            os_conditions("a\nb\n#[cfg(unix)]"),
            [(3, "cfg(unix)".into())]
        );
    }

    #[test]
    fn finds_tables_for_target_triples() {
        let manifest = "[dependencies]\n[target.x86_64-pc-windows-msvc.dependencies]\n";
        assert_eq!(target_tables(manifest).len(), 1);
        assert_eq!(target_tables("[target.'cfg(unix)'.dependencies]"), []);
    }
}
