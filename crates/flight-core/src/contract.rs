//! Validated JSON boundaries for Flight's contract.
//!
//! Use the public decode functions as the only safe way to read these types. They
//! enforce applicable size caps, walk object shapes, strictly decode the original
//! JSON and validate. A direct `serde_json::from_*` of these types skips these boundary checks.

mod decode;
mod text;
pub use text::*;
mod limits;
pub use limits::*;
mod error;
pub use error::*;
mod post;
use error::check;
pub use post::*;
mod task;
pub use task::*;
mod result;
pub use result::*;
mod config;
pub use config::*;
