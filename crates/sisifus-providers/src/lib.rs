//! Implementations of [`sisifus_core::Provider`].
//!
//! [`OpenAiCompatible`] talks to any service that imitates the Chat Completions API of
//! OpenAI. [`FakeProvider`] plays back a script.

mod fake;
mod openai_compatible;

pub use fake::{FakeProvider, FakeStep};
pub use openai_compatible::{OpenAiCompatible, OpenAiCompatibleSettings, SettingsError};
