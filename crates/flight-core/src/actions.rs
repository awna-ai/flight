//! Actions performed with the person's tools.
use std::fmt;

pub mod ci_explain;
pub mod pr_review;
pub mod pr_summarize;
mod reply;

/// A fixed phrase that never contains input text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionError(pub(crate) &'static str);
impl ActionError {
    /// The fixed phrase safe to show to the requester.
    pub fn phrase(&self) -> &'static str {
        self.0
    }
}
impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ActionError {}
