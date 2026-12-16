//! Workspace automation, run as `cargo xtask <command>`.

mod arch;
mod cfg;
mod docs;

use std::{path::Path, process::Command};

use anyhow::{Context, bail, ensure};

const USAGE: &str = "\
usage: cargo xtask <command>

  ci          run everything CI runs, in the same order
  check-arch  check the dependencies between crates
  check-cfg   check that only sisifus-platform contains OS-specific code
  check-docs  check that every crate has an AGENTS.md and every ADR follows the template";

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .without_time()
        .with_target(false)
        .init();

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .context("xtask is not inside the workspace")?;
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["ci"] => ci(root),
        ["check-arch"] => check_arch(root),
        ["check-cfg"] => report("check-cfg", &cfg::check(root)?),
        ["check-docs"] => report("check-docs", &docs::check(root)?),
        _ => bail!("{USAGE}"),
    }
}

fn ci(root: &Path) -> anyhow::Result<()> {
    cargo(root, &["fmt", "--all", "--check"])?;
    cargo(
        root,
        &[
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
    )?;
    cargo(root, &["nextest", "run", "--workspace"])?;
    cargo(root, &["test", "--workspace", "--doc"])?;
    cargo(root, &["deny", "check"])?;
    check_arch(root)?;
    report("check-cfg", &cfg::check(root)?)?;
    report("check-docs", &docs::check(root)?)?;
    tracing::info!("everything passed");
    Ok(())
}

fn check_arch(root: &Path) -> anyhow::Result<()> {
    let output = cargo_command(root)
        .args(["metadata", "--format-version", "1", "--all-features"])
        .output()
        .context("could not run cargo metadata")?;
    ensure!(
        output.status.success(),
        "cargo metadata failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata = serde_json::from_slice(&output.stdout)?;
    report("check-arch", &arch::check(&metadata)?)
}

fn cargo(root: &Path, arguments: &[&str]) -> anyhow::Result<()> {
    let line = format!("cargo {}", arguments.join(" "));
    tracing::info!("{line}");
    let status = cargo_command(root)
        .args(arguments)
        .status()
        .with_context(|| format!("could not run `{line}`"))?;
    ensure!(
        status.success(),
        "`{line}` failed. If the subcommand is missing, see \"Development tools\" in README.md."
    );
    Ok(())
}

fn cargo_command(root: &Path) -> Command {
    // Cargo sets CARGO to itself when it runs this program, which keeps the toolchain.
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(root);
    command
}

fn report(check: &str, violations: &[String]) -> anyhow::Result<()> {
    for violation in violations {
        tracing::error!("{violation}");
    }
    ensure!(
        violations.is_empty(),
        "{check} found {} problem(s)",
        violations.len()
    );
    tracing::info!("{check} passed");
    Ok(())
}
