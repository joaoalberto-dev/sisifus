//! The tools a session can use and the policies that decide whether they may run.
//!
//! Nothing runs unless a policy allows it: [`DenyAll`] is the default, and [`AllowList`]
//! allows only the names it was given.

mod echo;
mod policy;
mod registry;

pub use echo::Echo;
pub use policy::{AllowList, DenyAll};
pub use registry::{DuplicateToolError, ToolRegistry};
