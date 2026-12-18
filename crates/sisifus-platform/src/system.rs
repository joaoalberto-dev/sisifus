//! The name of the operating system, as a person writes it.

/// The name of the operating system Sisifus runs on: `"Linux"`, `"macOS"` or `"Windows"`,
/// or else the name Rust gives it, such as `"freebsd"`. A model is told it, so that it does
/// not suggest commands for another system. See
/// `docs/adr/0014-tell-the-model-the-project-name.md`.
pub fn system_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_of_ci_have_their_usual_names() {
        assert!(
            ["Linux", "macOS", "Windows"].contains(&system_name()),
            "{}",
            system_name()
        );
    }
}
