use std::process::Stdio;

use tokio::process::Command;

/// Prepares `script` to run in the shell of the system: `sh` on Unix, `cmd` on Windows.
///
/// The child gets no standard input, and is killed if its handle is dropped. Only the
/// shell itself is killed: programs it started may outlive it.
///
/// `script` is interpreted by the shell. Never build it from untrusted text.
pub fn shell_command(script: &str) -> Command {
    let mut command = system_shell(script);
    command.stdin(Stdio::null()).kill_on_drop(true);
    command
}

#[cfg(unix)]
fn system_shell(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script);
    command
}

#[cfg(windows)]
fn system_shell(script: &str) -> Command {
    let mut command = Command::new("cmd");
    // `/D` skips AutoRun commands from the registry. With `/S`, cmd strips exactly the
    // outer quotes and takes the rest literally, so `script` must not be escaped the way
    // `arg` would.
    command
        .args(["/D", "/S", "/C"])
        .raw_arg(format!("\"{script}\""));
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_a_command_and_captures_its_output() {
        let output = shell_command("echo hello").output().await.unwrap();

        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "hello");
    }

    #[tokio::test]
    async fn reports_the_exit_code() {
        let status = shell_command("exit 3").status().await.unwrap();

        assert_eq!(status.code(), Some(3));
    }

    #[tokio::test]
    async fn quotes_in_the_script_reach_the_shell() {
        // Both shells accept this; a wrongly escaped quote would break the `&&`.
        let output = shell_command(r#"echo "a b" && echo c"#)
            .output()
            .await
            .unwrap();

        let stdout = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<_> = stdout.lines().map(str::trim).collect();
        assert_eq!(lines.len(), 2, "{stdout}");
        assert!(lines[0].contains("a b"));
        assert_eq!(lines[1], "c");
    }
}
