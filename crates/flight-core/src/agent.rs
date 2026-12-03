//! Shared boundaries for ready-made commands.
use std::fmt;
pub mod child;
pub mod input;
pub mod prompt;
pub mod reply;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Refused,
    Failed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentError {
    pub outcome: Outcome,
    pub phrase: &'static str,
}
impl AgentError {
    pub fn refused(phrase: &'static str) -> Self {
        Self {
            outcome: Outcome::Refused,
            phrase,
        }
    }
    pub fn failed(phrase: &'static str) -> Self {
        Self {
            outcome: Outcome::Failed,
            phrase,
        }
    }
}
impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.phrase)
    }
}
impl std::error::Error for AgentError {}
impl From<crate::contract::ContractError> for AgentError {
    fn from(e: crate::contract::ContractError) -> Self {
        Self::failed(e.phrase())
    }
}
impl From<crate::config::ConfigError> for AgentError {
    fn from(e: crate::config::ConfigError) -> Self {
        Self::failed(e.phrase())
    }
}

pub mod options;
