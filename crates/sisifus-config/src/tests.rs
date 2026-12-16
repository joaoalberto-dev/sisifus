use std::{error::Error, time::Duration};

use futures::FutureExt;
use sisifus_core::{ModelCapabilities, Support};
use tempfile::TempDir;

use super::*;

/// Looks like a key of OpenRouter.
const KEY: &str = "sk-or-v1-0123456789abcdef";

/// A valid file. Tests replace one part of it.
const FILE: &str = r#"schema_version = 1
default_provider = "cloud"

[[providers]]
id = "cloud"
kind = "openai_compatible"
base_url = "https://example.com/v1"
api_key = { env = "CLOUD_KEY" }
default_model = "vendor/model"

[[providers]]
id = "local"
kind = "openai_compatible"
base_url = "http://127.0.0.1:11434/v1"
"#;

fn parse(text: &str) -> Result<Config, ConfigError> {
    let path = PathBuf::from("config.toml");
    let file = file::parse(text, &path)?;
    Ok(Config {
        path,
        file,
        // Nothing is ever written there, so there are no saved keys.
        credentials: Credentials::new(Path::new("does-not-exist")),
    })
}

fn replaced(from: &str, to: &str) -> String {
    assert_eq!(FILE.matches(from).count(), 1, "{from}");
    FILE.replace(from, to)
}

fn error_for(from: &str, to: &str) -> ConfigError {
    parse(&replaced(from, to)).unwrap_err()
}

fn select(provider: Option<&str>, model: Option<&str>) -> Selection {
    Selection {
        provider: provider.map(Into::into),
        model: model.map(Into::into),
    }
}

/// An environment with one variable.
fn variable(name: &'static str, value: &'static str) -> impl Fn(&str) -> Option<OsString> {
    move |asked| (asked == name).then(|| value.into())
}

fn nothing(_name: &str) -> Option<OsString> {
    None
}

/// Turns the commented settings of the template into real ones.
fn with_options(template: &str) -> String {
    let uncommented = template.lines().map(|line| match line.strip_prefix("# ") {
        Some(setting) if setting.contains(" = ") || setting.starts_with("[[") => setting,
        _ => line,
    });
    uncommented.collect::<Vec<_>>().join("\n")
}

#[test]
fn the_template_is_valid_with_and_without_its_options() {
    let plain = parse(TEMPLATE).unwrap();
    assert_eq!(plain.file.default_provider, "openrouter");
    assert_eq!(plain.file.providers.len(), 2);

    let enabled = with_options(TEMPLATE);
    for setting in [
        "\nheaders = ",
        "\nidle_timeout_seconds = 120",
        "\n[[providers.models]]",
        "\ntools = ",
        "\ntool_call_streaming = ",
        "\nvision = ",
        "\ncontext_window = ",
    ] {
        assert!(enabled.contains(setting), "{setting}");
    }
    parse(&enabled).unwrap();
}

#[test]
fn editors_on_windows_do_not_break_the_file() {
    parse(&format!("\u{feff}{}", FILE.replace('\n', "\r\n"))).unwrap();
}

#[test]
fn every_broken_rule_has_its_own_message() {
    let local = "base_url = \"http://127.0.0.1:11434/v1\"";
    let with_models =
        |models: &str| error_for(local, &format!("{local}\nmodels = [{models}]")).to_string();
    let errors = [
        error_for("schema_version = 1", "schema_version = 2").to_string(),
        error_for("default_provider = \"cloud\"", "default_provider = \"x\"").to_string(),
        parse("schema_version = 1\ndefault_provider = \"cloud\"")
            .unwrap_err()
            .to_string(),
        error_for("id = \"local\"", "id = \"cloud\"").to_string(),
        error_for("id = \"local\"", "id = \"Local\"").to_string(),
        error_for("\"CLOUD_KEY\"", "\"cloud_key\"").to_string(),
        error_for("https://example.com", "http://example.com").to_string(),
        error_for("https://example.com", "ftp://example.com").to_string(),
        error_for(local, &format!("{local}\nidle_timeout_seconds = 0")).to_string(),
        error_for(local, &format!("{local}\nheaders = {{ Host = \"x\" }}")).to_string(),
        with_models("{ id = \"\" }"),
        with_models("{ id = \"a\" }, { id = \"a\" }"),
    ];

    insta::assert_snapshot!(errors.join("\n"));
}

#[test]
fn ids_and_variable_names_have_limits() {
    let longest = "a".repeat(32);
    for id in ["a", "my-provider_2", &longest] {
        parse(&replaced("\"local\"", &format!("\"{id}\""))).unwrap();
    }
    let too_long = "a".repeat(33);
    for id in ["", "with space", "é", &too_long] {
        error_for("\"local\"", &format!("\"{id}\""));
    }

    for name in ["A", "_A", "KEY_2"] {
        parse(&replaced("\"CLOUD_KEY\"", &format!("\"{name}\""))).unwrap();
    }
    for name in ["", "2KEY", "KEY-2", "KEY 2", "key"] {
        error_for("\"CLOUD_KEY\"", &format!("\"{name}\""));
    }
}

#[test]
fn mistakes_in_the_format_name_the_line() {
    let cases = [
        // A misspelled field, a wrong type, an unknown kind, and text that is not TOML.
        ("default_model", "default_modle", 9),
        ("\"vendor/model\"", "1", 9),
        ("\"https://example.com/v1\"", "[]", 7),
        ("{ env = \"CLOUD_KEY\" }", "= 1", 8),
    ];

    for (from, to, expected) in cases {
        let error = error_for(from, to);
        assert!(
            matches!(error, ConfigError::Syntax { line, .. } if line == expected),
            "{to}: {error}"
        );
    }
    let unknown_kind = FILE.replacen("openai_compatible", "other", 1);
    assert!(matches!(
        parse(&unknown_kind).unwrap_err(),
        ConfigError::Syntax { line: 6, .. }
    ));
}

#[test]
fn another_version_is_reported_even_if_its_fields_are_unknown() {
    let error = parse("schema_version = 7\nsomething_new = true").unwrap_err();

    assert!(matches!(error, ConfigError::Version { found: 7, .. }));
}

#[test]
fn a_key_in_the_wrong_place_is_never_repeated() {
    let pasted = [
        ("{ env = \"CLOUD_KEY\" }", format!("\"{KEY}\"")),
        ("{ env = \"CLOUD_KEY\" }", KEY.into()),
        ("{ env = \"CLOUD_KEY\" }", format!("\"{KEY}")),
        ("{ env = \"CLOUD_KEY\" }", format!("{{ key = \"{KEY}\" }}")),
        (
            "{ env = \"CLOUD_KEY\" }",
            format!("{{ env = \"CLOUD_KEY\", {KEY} = 1 }}"),
        ),
        ("\"CLOUD_KEY\"", format!("\"{KEY}\"")),
        ("\"https://example.com/v1\"", format!("\"{KEY}\"")),
        (
            "https://example.com/v1",
            format!("https://{KEY}@example.com/v1"),
        ),
        (
            "https://example.com/v1",
            format!("https://example.com/v1?key={KEY}"),
        ),
        (
            "default_model = \"vendor/model\"",
            format!("headers = {{ Authorization = \"Bearer {KEY}\" }}"),
        ),
        (
            "default_model = \"vendor/model\"",
            format!("headers = {{ \"{KEY} \" = \"x\" }}"),
        ),
        ("schema_version = 1", format!("schema_version = \"{KEY}\"")),
        ("schema_version = 1", format!("schema_version = 1\n{KEY}")),
    ];

    for (from, to) in pasted {
        let error = error_for(from, &to);
        let mut output = format!("{error}\n{error:?}");
        let mut source = error.source();
        while let Some(cause) = source {
            output += &format!("\n{cause}\n{cause:?}");
            source = cause.source();
        }
        // Any recognizable part would be a leak too.
        assert!(!output.contains("0123456789"), "{to}: {output}");
    }
}

#[test]
fn headers_do_not_appear_in_debug_output() {
    let config = parse(&replaced(
        "default_model = \"vendor/model\"",
        &format!("headers = {{ X-Token = \"{KEY}\" }}"),
    ))
    .unwrap();

    assert!(!format!("{config:?}").contains(KEY));
}

#[test]
fn the_defaults_of_the_file_are_used() {
    let connection = parse(FILE)
        .unwrap()
        .connect_with(&Selection::default(), variable("CLOUD_KEY", KEY))
        .unwrap();

    assert_eq!(connection.provider_id, "cloud");
    assert_eq!(connection.model, "vendor/model");
}

#[test]
fn a_selection_wins_over_the_defaults() {
    let config = parse(FILE).unwrap();

    let model = config
        .connect_with(&select(None, Some("other")), variable("CLOUD_KEY", KEY))
        .unwrap();
    assert_eq!(
        (model.provider_id.as_str(), model.model.as_str()),
        ("cloud", "other")
    );

    // This one has no model of its own and needs no key.
    let provider = config
        .connect_with(&select(Some("local"), Some("llama")), nothing)
        .unwrap();
    assert_eq!(
        (provider.provider_id.as_str(), provider.model.as_str()),
        ("local", "llama")
    );
}

#[test]
fn what_is_missing_is_explained() {
    let config = parse(FILE).unwrap();
    let error = |config: &Config, selection: &Selection, environment: &dyn Fn(&str) -> _| {
        config
            .connect_with(selection, environment)
            .err()
            .unwrap()
            .to_string()
    };
    let default = Selection::default();
    let errors = [
        error(&config, &select(Some("typo"), None), &nothing),
        error(&config, &select(Some("local"), None), &nothing),
        error(&config, &select(Some("local"), Some("")), &nothing),
        error(&config, &default, &nothing),
        error(&config, &default, &variable("CLOUD_KEY", " \n")),
        error(&config, &default, &variable("CLOUD_KEY", "a\nb")),
        // What everyone sees on the first start.
        error(&parse(TEMPLATE).unwrap(), &default, &nothing),
    ];

    insta::assert_snapshot!(errors.join("\n\n"));
}

#[test]
fn an_invalid_key_is_never_repeated() {
    let environment = |_: &str| Some(format!("{KEY}\n{KEY}").into());
    let error = parse(FILE)
        .unwrap()
        .connect_with(&Selection::default(), environment)
        .err()
        .unwrap();

    assert!(matches!(error, ConfigError::InvalidKey { .. }));
    assert!(!format!("{error} {error:?}").contains("0123456789"));
}

#[test]
fn the_settings_of_the_file_reach_the_adapter() {
    let config = parse(&replaced(
        "default_model = \"vendor/model\"\n",
        "default_model = \"vendor/model\"\n\
         headers = { X-Title = \"Sisifus\" }\n\
         idle_timeout_seconds = 7\n\
         [[providers.models]]\n\
         id = \"vendor/model\"\n\
         tools = false\n\
         tool_call_streaming = true\n\
         context_window = 4096\n",
    ))
    .unwrap();

    // Spaces around a key are a common accident.
    let connection = config
        .connect_with(&Selection::default(), variable("CLOUD_KEY", " key\n"))
        .unwrap();
    assert_eq!(
        connection.provider.capabilities().now_or_never().unwrap(),
        ModelCapabilities {
            tools: Support::Unsupported,
            tool_call_streaming: Support::Supported,
            vision: Support::Unknown,
            context_window: Some(4096),
        }
    );

    let settings = config.file.providers[0].settings("another/model", None);
    assert_eq!(settings.base_url, "https://example.com/v1");
    assert_eq!(settings.model, "another/model");
    assert_eq!(settings.idle_timeout, Duration::from_secs(7));
    assert_eq!(settings.headers["X-Title"], "Sisifus");
    assert_eq!(settings.capabilities, ModelCapabilities::default());
}

#[test]
fn creating_never_overwrites_a_file_that_appeared_in_the_meantime() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join(FILE_NAME);
    fs::write(&path, "mine").unwrap();

    create(&path).unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
}

/// Which key a provider gets, and from where.
fn find_key(
    config: &Config,
    provider: usize,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Option<(String, KeyOrigin)> {
    config
        .find_key(&config.file.providers[provider], environment)
        .unwrap()
        .map(|(key, origin)| (key.expose_secret().into(), origin))
}

#[test]
fn the_environment_variable_wins_over_a_saved_key() {
    let directory = TempDir::new().unwrap();
    let mut config = parse(FILE).unwrap();
    config.credentials = Credentials::new(directory.path());
    config.save_key("cloud", &"saved".into()).unwrap();
    let from_variable = Some((
        "from variable".into(),
        KeyOrigin::Environment("CLOUD_KEY".into()),
    ));

    assert_eq!(
        find_key(&config, 0, variable("CLOUD_KEY", "from variable")),
        from_variable
    );
    for environment in [variable("CLOUD_KEY", " "), variable("OTHER", "x")] {
        assert_eq!(
            find_key(&config, 0, environment),
            Some(("saved".into(), KeyOrigin::Saved))
        );
    }

    // A damaged file does not matter when the variable exists.
    fs::write(directory.path().join("credentials.json"), "damaged").unwrap();
    assert_eq!(
        find_key(&config, 0, variable("CLOUD_KEY", "from variable")),
        from_variable
    );
}

#[test]
fn a_provider_that_needs_no_key_uses_a_saved_one() {
    let directory = TempDir::new().unwrap();
    let mut config = parse(FILE).unwrap();
    config.credentials = Credentials::new(directory.path());
    assert_eq!(find_key(&config, 1, nothing), None);

    config.save_key("local", &"saved".into()).unwrap();

    assert_eq!(
        find_key(&config, 1, nothing),
        Some(("saved".into(), KeyOrigin::Saved))
    );
}

#[test]
fn an_invalid_saved_key_is_reported_as_saved() {
    let directory = TempDir::new().unwrap();
    let mut config = parse(FILE).unwrap();
    config.credentials = Credentials::new(directory.path());
    // Edited by hand, because an invalid key cannot be saved.
    let content = format!(r#"{{"schema_version":1,"keys":{{"cloud":"{KEY}\n"}}}}"#);
    fs::write(directory.path().join("credentials.json"), content).unwrap();

    let error = config
        .connect_with(&Selection::default(), nothing)
        .err()
        .unwrap()
        .to_string();

    assert_eq!(
        error,
        "The key of provider \"cloud\" is not valid: it is empty or has characters that cannot \
         be sent. It is a saved key."
    );
}
