//! What the user asked for on the command line.

use anyhow::bail;
use sisifus_config::Selection;

const USAGE: &str = "\
Usage:
  sisifus-cli [--provider ID] [--model MODEL] [--root DIR] [--] MESSAGE...
  sisifus-cli auth set ID
  sisifus-cli auth remove ID

--root is the directory of the project. Without it, the current directory.";

#[derive(Debug, PartialEq)]
pub(crate) enum Command {
    /// Run one turn.
    Turn {
        selection: Selection,
        /// The directory of the project, if one was given.
        root: Option<String>,
        message: String,
    },
    /// Ask for the key of a provider and save it.
    SaveKey { provider: String },
    /// Remove the saved key of a provider.
    RemoveKey { provider: String },
}

/// Reads the arguments, without the name of the program.
///
/// Errors never repeat an argument that was not understood, because it may be a key.
pub(crate) fn parse(arguments: &[String]) -> anyhow::Result<Command> {
    match arguments {
        [first, rest @ ..] if first == "auth" => parse_auth(rest),
        _ => parse_turn(arguments),
    }
}

fn parse_auth(arguments: &[String]) -> anyhow::Result<Command> {
    match arguments {
        [action, provider] if action == "set" => Ok(Command::SaveKey {
            provider: provider.clone(),
        }),
        [action, provider] if action == "remove" => Ok(Command::RemoveKey {
            provider: provider.clone(),
        }),
        [action, _, _, ..] if action == "set" => bail!(
            "\"auth set\" takes only the id of a provider. It asks for the key, because other \
             programs can see arguments.\n\n{USAGE}"
        ),
        _ => bail!(
            "\"auth\" needs \"set\" or \"remove\" and the id of a provider. To send a message \
             that starts with \"auth\", write \"--\" before it.\n\n{USAGE}"
        ),
    }
}

fn parse_turn(arguments: &[String]) -> anyhow::Result<Command> {
    let mut selection = Selection::default();
    let mut root = None;
    let mut rest = arguments;
    while let [flag, after @ ..] = rest
        && flag.starts_with('-')
    {
        rest = after;
        let (name, target) = match flag.as_str() {
            "--" => break,
            "--provider" => ("--provider", &mut selection.provider),
            "--model" => ("--model", &mut selection.model),
            "--root" => ("--root", &mut root),
            _ => bail!("unknown option. To send it as a message, write \"--\" before.\n\n{USAGE}"),
        };
        let [value, after @ ..] = rest else {
            bail!("{name} needs a value.\n\n{USAGE}");
        };
        if value.is_empty() || value.starts_with('-') {
            bail!("{name} needs a value.\n\n{USAGE}");
        }
        if target.replace(value.clone()).is_some() {
            bail!("{name} appears twice.\n\n{USAGE}");
        }
        rest = after;
    }

    let message = rest.join(" ");
    if message.trim().is_empty() {
        bail!("there is no message.\n\n{USAGE}");
    }
    Ok(Command::Turn {
        selection,
        root,
        message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> anyhow::Result<Command> {
        let arguments: Vec<_> = arguments.iter().map(|&text| text.into()).collect();
        super::parse(&arguments)
    }

    fn turn(provider: Option<&str>, model: Option<&str>, message: &str) -> Command {
        Command::Turn {
            selection: Selection {
                provider: provider.map(Into::into),
                model: model.map(Into::into),
            },
            root: None,
            message: message.into(),
        }
    }

    fn with_root(command: Command, directory: &str) -> Command {
        match command {
            Command::Turn {
                selection, message, ..
            } => Command::Turn {
                selection,
                root: Some(directory.into()),
                message,
            },
            other => other,
        }
    }

    #[test]
    fn every_form_is_understood() {
        let cases: [(&[&str], Command); 11] = [
            (
                &["--root", "app", "hi"],
                with_root(turn(None, None, "hi"), "app"),
            ),
            (
                &["--model", "m", "--root", "../app", "hi"],
                with_root(turn(None, Some("m"), "hi"), "../app"),
            ),
            (&["hello", "there"], turn(None, None, "hello there")),
            (&["--model", "m", "hi"], turn(None, Some("m"), "hi")),
            (
                &["--model", "m", "--provider", "p", "hi"],
                turn(Some("p"), Some("m"), "hi"),
            ),
            // After the first word, everything belongs to the message.
            (
                &["what", "does", "--model", "do"],
                turn(None, None, "what does --model do"),
            ),
            (&["--", "--model"], turn(None, None, "--model")),
            (&["--", "auth", "set"], turn(None, None, "auth set")),
            (&["--model", "m", "auth"], turn(None, Some("m"), "auth")),
            (
                &["auth", "set", "p"],
                Command::SaveKey {
                    provider: "p".into(),
                },
            ),
            (
                &["auth", "remove", "p"],
                Command::RemoveKey {
                    provider: "p".into(),
                },
            ),
        ];

        for (arguments, expected) in cases {
            assert_eq!(parse(arguments).unwrap(), expected, "{arguments:?}");
        }
    }

    #[test]
    fn mistakes_show_the_usage_and_never_the_argument() {
        const KEY: &str = "sk-very-secret";
        let with_equals = format!("--key={KEY}");
        let cases: [(&[&str], &str); 17] = [
            (&["--root"], "--root needs a value"),
            (
                &["--root", "a", "--root", "b", "hi"],
                "--root appears twice",
            ),
            (&[], "no message"),
            (&[" "], "no message"),
            (&["--"], "no message"),
            (&["--model", "m"], "no message"),
            (&["--model"], "--model needs a value"),
            (&["--provider", "--model", "m"], "--provider needs a value"),
            (&["--model", "", "hi"], "--model needs a value"),
            (
                &["--model", "a", "--model", "b", "hi"],
                "--model appears twice",
            ),
            (&["--key", KEY, "hi"], "unknown option"),
            (&[&with_equals, "hi"], "unknown option"),
            (&["-m", "m"], "unknown option"),
            (&["auth"], "\"auth\" needs"),
            (&["auth", "set"], "\"auth\" needs"),
            (&["auth", KEY, "p"], "\"auth\" needs"),
            (&["auth", "set", "p", KEY], "takes only the id"),
        ];

        for (arguments, expected) in cases {
            let error = parse(arguments).unwrap_err().to_string();
            assert!(error.contains(expected), "{arguments:?}: {error}");
            assert!(error.contains(USAGE));
            assert!(!error.contains(KEY));
        }
    }
}
