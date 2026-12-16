//! Upgrades records written by older versions of the program.
//!
//! There is only one schema so far, so nothing is upgraded yet. Until Sisifus 1.0, the
//! format may change without a new version: see `docs/adr/0008-unstable-log-format.md`.
//! After that, when the format changes, increment [`SCHEMA_VERSION`] and turn [`migrate`] into a chain that takes a record
//! from its version to the next one until it is current. Logs are never rewritten.

/// The schema version of the records this program writes.
pub const SCHEMA_VERSION: u32 = 1;

/// Upgrades the JSON of an event to [`SCHEMA_VERSION`]. Returns `None` if `version` is
/// not a version this program knows.
pub(crate) fn migrate(version: u32, event: serde_json::Value) -> Option<serde_json::Value> {
    (version == SCHEMA_VERSION).then_some(event)
}
