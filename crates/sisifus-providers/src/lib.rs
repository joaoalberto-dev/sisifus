//! Implementations of [`sisifus_core::Provider`].
//!
//! The only one so far is [`FakeProvider`], which plays back a script.

mod fake;

pub use fake::{FakeProvider, FakeStep};
