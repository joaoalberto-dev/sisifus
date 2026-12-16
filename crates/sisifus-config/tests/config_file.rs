//! Tests with real files.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows unwrap in test functions, but not in their helpers"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use secrecy::SecretString;
use sisifus_config::{Config, ConfigError, Directories, KeyOrigin, Selection, load};

/// Returns a path inside Cargo's own scratch space for this test, where nothing exists.
fn scratch(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory).unwrap();
    }
    directory
}

/// For tests that use no keys.
fn only_config(directory: &Path) -> Directories {
    Directories {
        config: directory.into(),
        data: directory.join("data"),
    }
}

#[test]
fn the_first_use_creates_a_file_and_later_ones_keep_it() {
    let directory = scratch("first_use").join("missing").join("directories");
    let path = directory.join("config.toml");

    load(&only_config(&directory)).unwrap();
    let created = fs::read_to_string(&path).unwrap();
    assert!(created.starts_with("# Version of this file's format."));

    let edited = created.replace("\"openrouter\"", "\"mine\"");
    fs::write(&path, &edited).unwrap();
    load(&only_config(&directory)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
}

#[test]
fn an_invalid_file_is_kept() {
    let directory = scratch("invalid");
    let path = directory.join("config.toml");
    fs::create_dir_all(&directory).unwrap();
    fs::write(&path, "").unwrap();

    let error = load(&only_config(&directory)).unwrap_err();

    assert!(matches!(error, ConfigError::Syntax { line: 1, .. }));
    assert!(error.to_string().starts_with(path.to_str().unwrap()));
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
}

#[test]
fn problems_with_the_disk_are_reported() {
    let directory = scratch("blocked");
    let blocked = directory.join("file");
    fs::create_dir_all(&directory).unwrap();
    fs::write(&blocked, "a file where a directory is needed").unwrap();
    let error = load(&only_config(&blocked.join("sisifus"))).unwrap_err();
    assert!(
        matches!(error, ConfigError::Create { .. } | ConfigError::Read { .. }),
        "{error}"
    );

    let directory = scratch("unreadable");
    fs::create_dir_all(directory.join("config.toml")).unwrap();
    let error = load(&only_config(&directory)).unwrap_err();
    assert!(matches!(error, ConfigError::Read { .. }), "{error}");
}

#[test]
fn a_provider_without_a_key_can_be_used_right_away() {
    let config = load(&only_config(&scratch("local"))).unwrap();

    let connection = config
        .connect(&Selection {
            provider: Some("ollama".into()),
            model: Some("qwen3:4b".into()),
        })
        .unwrap();

    assert_eq!(connection.provider_id, "ollama");
    assert_eq!(connection.model, "qwen3:4b");
}

const KEY: &str = "sk-or-v1-0123456789abcdef";

/// Loads a file with the given providers: ids with their addresses. The environment
/// variable that the first one names does not exist.
fn with_providers(directory: &Path, providers: &[(&str, &str)]) -> Config {
    let mut text = format!(
        "schema_version = 1\ndefault_provider = \"{}\"\n",
        providers[0].0
    );
    for (index, (id, base_url)) in providers.iter().enumerate() {
        text += &format!(
            "[[providers]]\nid = \"{id}\"\nkind = \"openai_compatible\"\n\
             base_url = \"{base_url}\"\ndefault_model = \"model\"\n"
        );
        if index == 0 {
            text += "api_key = { env = \"SISIFUS_TEST_VARIABLE_THAT_DOES_NOT_EXIST\" }\n";
        }
    }
    fs::create_dir_all(directory).unwrap();
    fs::write(directory.join("config.toml"), text).unwrap();
    load(&only_config(directory)).unwrap()
}

fn saved(directory: &Path) -> serde_json::Value {
    let content = fs::read(directory.join("data").join("credentials.json")).unwrap();
    serde_json::from_slice(&content).unwrap()
}

fn connect_error(config: &Config) -> ConfigError {
    config.connect(&Selection::default()).err().unwrap()
}

#[test]
fn a_key_is_saved_replaced_used_and_removed() {
    let directory = scratch("save");
    let providers = [
        ("cloud", "https://example.com"),
        ("other", "https://example.org"),
    ];
    let config = with_providers(&directory, &providers);
    assert!(matches!(
        connect_error(&config),
        ConfigError::MissingKey { .. }
    ));
    assert!(!config.remove_key("cloud").unwrap());
    assert!(!directory.join("data").exists());

    config.save_key("cloud", &"old".into()).unwrap();
    config.save_key("other", &"another".into()).unwrap();
    config
        .save_key("cloud", &format!(" {KEY}\n").into())
        .unwrap();
    assert_eq!(
        saved(&directory),
        serde_json::json!({"schema_version": 1, "keys": {"cloud": KEY, "other": "another"}})
    );
    config.connect(&Selection::default()).unwrap();

    assert!(config.remove_key("cloud").unwrap());
    assert!(!config.remove_key("cloud").unwrap());
    assert_eq!(
        saved(&directory)["keys"],
        serde_json::json!({"other": "another"})
    );
    assert!(matches!(
        connect_error(&config),
        ConfigError::MissingKey { .. }
    ));
}

#[test]
fn a_key_is_saved_only_for_a_provider_of_the_file() {
    let directory = scratch("unknown_provider");
    let both = [
        ("cloud", "https://example.com"),
        ("old", "https://example.org"),
    ];
    with_providers(&directory, &both)
        .save_key("old", &KEY.into())
        .unwrap();

    // The provider leaves the file, but its key can still be removed.
    let config = with_providers(&directory, &both[..1]);
    let error = config.save_key("old", &KEY.into()).unwrap_err();
    assert!(matches!(error, ConfigError::UnknownProvider { .. }));
    assert!(config.remove_key("old").unwrap());
}

#[test]
fn a_key_that_cannot_be_sent_is_not_saved() {
    let directory = scratch("invalid_key");
    let remote = ("remote", "http://example.com");
    let config = with_providers(&directory, &[("cloud", "https://example.com"), remote]);

    for key in ["", " \n", &format!("{KEY}\n{KEY}")] {
        let error = config
            .save_key("cloud", &SecretString::from(key))
            .unwrap_err();
        assert!(
            matches!(
                &error,
                ConfigError::InvalidKey {
                    origin: KeyOrigin::Entered,
                    ..
                }
            ),
            "{error}"
        );
        assert!(!format!("{error} {error:?}").contains(KEY));
    }
    // This provider is valid without a key, but a key would travel unencrypted.
    let error = config.save_key("remote", &KEY.into()).unwrap_err();
    assert!(error.to_string().contains("https://"), "{error}");

    assert!(!directory.join("data").exists());
}

#[test]
fn a_saved_key_is_checked_again_when_it_is_used() {
    let directory = scratch("check_again");
    with_providers(
        &directory,
        &[("cloud", "https://example.com"), ("box", "https://box")],
    )
    .save_key("box", &KEY.into())
    .unwrap();

    // The address changes after the key was saved.
    let config = with_providers(
        &directory,
        &[("cloud", "https://example.com"), ("box", "http://box")],
    );
    let selection = Selection {
        provider: Some("box".into()),
        model: None,
    };
    let error = config.connect(&selection).err().unwrap();

    assert!(error.to_string().contains("https://"), "{error}");
}

#[test]
fn a_damaged_file_of_keys_is_reported_and_kept() {
    let directory = scratch("damaged");
    let config = with_providers(&directory, &[("cloud", "https://example.com")]);
    let path = directory.join("data").join("credentials.json");
    fs::create_dir_all(directory.join("data")).unwrap();

    for content in [
        String::new(),
        format!("{{\"schema_version\":1,\"keys\":{{\"cloud\":\"{KEY}"),
        format!("{{\"schema_version\":1,\"keys\":\"{KEY}\"}}"),
        format!("{{\"schema_version\":2,\"keys\":{{\"cloud\":\"{KEY}\"}}}}"),
        format!("{{\"schema_version\":1,\"keys\":{{}},\"{KEY}\":1}}"),
    ] {
        fs::write(&path, &content).unwrap();
        for error in [
            connect_error(&config),
            config.save_key("cloud", &"new".into()).unwrap_err(),
            config.remove_key("cloud").unwrap_err(),
        ] {
            assert!(matches!(error, ConfigError::Credentials { .. }), "{error}");
            assert!(error.to_string().contains("credentials.json"));
            assert!(!format!("{error} {error:?}").contains(KEY));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }
}
