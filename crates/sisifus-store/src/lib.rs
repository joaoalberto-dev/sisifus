//! Stores a session as an append-only log of events, one JSON object per line.
//!
//! Every line carries a `schema_version`, so a log can be read without knowing which
//! version of the program wrote it.

mod error;
mod log;
mod migrations;

pub use error::StoreError;
pub use log::{SessionLog, read_events};
pub use migrations::SCHEMA_VERSION;
