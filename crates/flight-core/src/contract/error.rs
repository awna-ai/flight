use std::fmt;

/// A fixed phrase that never contains input text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractError(pub(crate) &'static str);
impl ContractError {
    /// The fixed phrase safe to show to the requester.
    pub fn phrase(&self) -> &'static str {
        self.0
    }
}
impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ContractError {}
impl From<serde_json::Error> for ContractError {
    fn from(error: serde_json::Error) -> Self {
        let message = error.to_string();
        Self(if message.starts_with("unknown field") {
            "an unknown field"
        } else if message.starts_with("missing field") {
            "a missing field"
        } else {
            "a malformed field"
        })
    }
}
pub(crate) fn check(valid: bool, phrase: &'static str) -> Result<(), ContractError> {
    if valid {
        Ok(())
    } else {
        Err(ContractError(phrase))
    }
}
