//! Domain types, session events and the agent turn loop.
//!
//! This crate performs no I/O and knows nothing about a UI, an operating system or a
//! specific LLM provider. Everything it needs from outside arrives through the traits
//! [`Provider`], [`ToolSet`], [`PermissionPolicy`] and [`EventSink`].

mod capabilities;
mod duration;
mod event;
mod id;
mod message;
mod notice;
mod policy;
mod provider;
mod session;
mod sink;
mod tool;

pub use capabilities::{ModelCapabilities, Support};
pub use event::{SessionEvent, TurnOutcome};
pub use id::{SessionId, ToolCallId, TurnId};
pub use message::{Message, ToolCall, ToolOutcome};
pub use notice::Notice;
pub use policy::{DecidedBy, PermissionDecision, PermissionPolicy};
pub use provider::{Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream};
pub use session::Session;
pub use sink::{EventSink, SinkError};
pub use tool::{Tool, ToolError, ToolSet, ToolSpec};
