//! Tests of the session log against real files.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows unwrap in test functions, but not in their helpers"
)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use sisifus_core::{SessionEvent, TurnId, TurnOutcome};
use sisifus_store::{SessionLog, StoreError, read_events};

/// Returns an empty directory inside Cargo's own scratch space for this test.
fn scratch(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory).unwrap();
    }
    fs::create_dir_all(&directory).unwrap();
    directory
}

fn events() -> Vec<SessionEvent> {
    let turn_id = TurnId::FIRST;
    vec![
        SessionEvent::UserMessage {
            turn_id,
            text: "first line\nsecond line \u{2028} 👋".into(),
        },
        SessionEvent::TurnFinished {
            turn_id,
            outcome: TurnOutcome::Completed,
        },
    ]
}

#[test]
fn events_survive_a_round_trip() {
    let mut log = SessionLog::create(&scratch("round_trip").join("created")).unwrap();
    for event in events() {
        log.append(&event).unwrap();
    }

    assert_eq!(read_events(log.path()).unwrap(), events());
    let text = fs::read_to_string(log.path()).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(
        text.lines()
            .all(|line| line.starts_with(r#"{"schema_version":1,"#))
    );
}

#[test]
fn logs_created_at_the_same_moment_do_not_collide() {
    let directory = scratch("collisions");
    let logs: Vec<_> = (0..20)
        .map(|_| SessionLog::create(&directory).unwrap())
        .collect();

    let mut ids: Vec<_> = logs.iter().map(|log| log.id().as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 20);
}

#[test]
fn unknown_schema_version_is_rejected() {
    let path = scratch("unknown_schema").join("log.jsonl");
    let known = r#"{"schema_version":1,"event":{"type":"error","turn_id":1,"message":"x"}}"#;
    let unknown = r#"{"schema_version":999,"event":{"type":"from_the_future"}}"#;
    fs::write(&path, format!("{known}\n{unknown}\n")).unwrap();

    let error = read_events(&path).unwrap_err();

    assert!(matches!(
        error,
        StoreError::UnsupportedSchema {
            line: 2,
            found: 999,
            ..
        }
    ));
}

#[test]
fn damaged_records_are_rejected() {
    let directory = scratch("damaged");
    for (name, content) in [
        ("truncated", r#"{"schema_version":1,"event":{"ty"#),
        (
            "no_version",
            r#"{"event":{"type":"error","turn_id":1,"message":"x"}}"#,
        ),
        ("bad_event", r#"{"schema_version":1,"event":{}}"#),
    ] {
        let path = directory.join(name);
        fs::write(&path, content).unwrap();

        let error = read_events(&path).unwrap_err();
        assert!(
            matches!(error, StoreError::InvalidRecord { line: 1, .. }),
            "{name}"
        );
    }
}
