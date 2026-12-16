//! Tests with real files.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows unwrap in test functions, but not in their helpers"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use sisifus_config::{ConfigError, Selection, load};

/// Returns a path inside Cargo's own scratch space for this test, where nothing exists.
fn scratch(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory).unwrap();
    }
    directory
}

#[test]
fn the_first_use_creates_a_file_and_later_ones_keep_it() {
    let directory = scratch("first_use").join("missing").join("directories");
    let path = directory.join("config.toml");

    load(&directory).unwrap();
    let created = fs::read_to_string(&path).unwrap();
    assert!(created.starts_with("# Version of this file's format."));

    let edited = created.replace("\"openrouter\"", "\"mine\"");
    fs::write(&path, &edited).unwrap();
    load(&directory).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
}

#[test]
fn an_invalid_file_is_kept() {
    let directory = scratch("invalid");
    let path = directory.join("config.toml");
    fs::create_dir_all(&directory).unwrap();
    fs::write(&path, "").unwrap();

    let error = load(&directory).unwrap_err();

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
    let error = load(&blocked.join("sisifus")).unwrap_err();
    assert!(
        matches!(error, ConfigError::Create { .. } | ConfigError::Read { .. }),
        "{error}"
    );

    let directory = scratch("unreadable");
    fs::create_dir_all(directory.join("config.toml")).unwrap();
    let error = load(&directory).unwrap_err();
    assert!(matches!(error, ConfigError::Read { .. }), "{error}");
}

#[test]
fn a_provider_without_a_key_can_be_used_right_away() {
    let config = load(&scratch("local")).unwrap();

    let connection = config
        .connect(&Selection {
            provider: Some("ollama".into()),
            model: Some("qwen3:4b".into()),
        })
        .unwrap();

    assert_eq!(connection.provider_id, "ollama");
    assert_eq!(connection.model, "qwen3:4b");
}
