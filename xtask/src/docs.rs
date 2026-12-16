//! Checks that the documentation every reader relies on exists and has the agreed form.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::Context;

use crate::cfg::entries;

const TEMPLATE: &str = "0000-template.md";
const STATUSES: &[&str] = &["Accepted", "Proposed", "Superseded"];

/// Returns one message per violation.
pub(crate) fn check(root: &Path) -> anyhow::Result<Vec<String>> {
    let mut violations = Vec::new();
    for path in entries(&root.join("crates"))? {
        if path.is_dir() && !path.join("AGENTS.md").is_file() {
            violations.push(format!(
                "{} has no AGENTS.md. Each crate documents what it is responsible for and what it \
                 may depend on, because the next reader starts without that context. See \
                 docs/adr/0001-workspace-structure.md.",
                path.strip_prefix(root).unwrap_or(&path).display()
            ));
        }
    }

    let directory = root.join("docs/adr");
    let read = |path: &Path| {
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))
    };
    let template = read(&directory.join(TEMPLATE))?;
    let mut names_by_number: BTreeMap<String, String> = BTreeMap::new();
    for path in entries(&directory)? {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut problems = adr_problems(&name, &read(&path)?, &template);
        if let Some(number) = name.get(..4)
            && let Some(other) = names_by_number.insert(number.to_owned(), name.clone())
        {
            problems.push(format!("the number {number} is already used by {other}"));
        }
        violations.extend(problems.into_iter().map(|problem| {
            format!("docs/adr/{name}: {problem}. The format is in docs/adr/{TEMPLATE}.")
        }));
    }
    Ok(violations)
}

fn adr_problems(name: &str, text: &str, template: &str) -> Vec<String> {
    let mut problems = Vec::new();

    let number = name.get(..4).unwrap_or_default();
    let slug = name.get(4..).and_then(|rest| rest.strip_prefix('-'));
    let slug = slug.and_then(|slug| slug.strip_suffix(".md"));
    let valid_slug = slug.is_some_and(|slug| {
        !slug.is_empty()
            && slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    if number.len() != 4 || !number.chars().all(|c| c.is_ascii_digit()) || !valid_slug {
        problems.push("the file name must look like `0001-short-title.md`".into());
    }

    let title = text.lines().next().unwrap_or_default();
    if title
        .strip_prefix(&format!("# {number}. "))
        .is_none_or(|title| title.trim().is_empty())
    {
        problems.push(format!("the first line must be `# {number}. Title`"));
    }

    let status = text
        .lines()
        .find_map(|line| line.strip_prefix("- Status: "));
    if !status.is_some_and(|status| STATUSES.iter().any(|known| status.starts_with(known))) {
        problems.push(format!(
            "it needs a line `- Status: ` followed by one of {}",
            STATUSES.join(", ")
        ));
    }
    if !text.lines().any(|line| {
        line.strip_prefix("- Date: ")
            .is_some_and(|date| date.len() == 10 && date.matches('-').count() == 2)
    }) {
        problems.push("it needs a line `- Date: YYYY-MM-DD`".into());
    }

    let sections = sections(text);
    let expected: Vec<_> = self::sections(template)
        .into_iter()
        .map(|(heading, _)| heading)
        .collect();
    if !sections.iter().map(|(heading, _)| heading).eq(&expected) {
        problems.push(format!(
            "its sections must be exactly, in this order: {}",
            expected.join(", ")
        ));
    }
    for (heading, body) in sections {
        if body.trim().is_empty() {
            problems.push(format!("the section \"{heading}\" is empty"));
        }
    }
    problems
}

/// Returns the second-level headings and the text below each.
fn sections(text: &str) -> Vec<(&str, String)> {
    let mut sections: Vec<(&str, String)> = Vec::new();
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            sections.push((heading.trim(), String::new()));
        } else if let Some((_, body)) = sections.last_mut() {
            body.push_str(line);
            body.push('\n');
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "# 0001. Title\n\n- Status: Accepted\n- Date: 2026-01-01\n\n\
                        ## Context\n\nText.\n\n## Decision\n\nText.\n";

    #[test]
    fn a_complete_adr_passes() {
        assert_eq!(adr_problems("0001-title.md", GOOD, GOOD), [""; 0]);
    }

    #[test]
    fn each_deviation_is_reported() {
        for (name, text) in [
            ("1-title.md", GOOD.to_owned()),
            ("0001-Title.md", GOOD.to_owned()),
            ("0001-title.md", GOOD.replace("0001", "0002")),
            ("0001-title.md", GOOD.replace("Accepted", "Maybe")),
            ("0001-title.md", GOOD.replace("- Date: 2026-01-01\n", "")),
            ("0001-title.md", GOOD.replace("## Context", "## Background")),
            (
                "0001-title.md",
                GOOD.replace("## Decision\n\nText.", "## Decision"),
            ),
        ] {
            assert!(
                !adr_problems(name, &text, GOOD).is_empty(),
                "{name}\n{text}"
            );
        }
    }
}
