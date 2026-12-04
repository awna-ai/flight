use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandOutcome {
    Done,
    Refused,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResult {
    pub version: u32,
    pub status: CommandOutcome,
    pub summary: String,
    #[serde(default)]
    pub review: Option<Review>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub body: String,
    pub comments: Vec<LineComment>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Side {
    Left,
    Right,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineComment {
    pub path: String,
    pub line: u64,
    pub side: Side,
    pub body: String,
}

impl CommandResult {
    pub fn validate(&self, action: Action) -> Result<(), ContractError> {
        check(self.version == CONTRACT_VERSION, "not a contract version")?;
        check(
            self.summary.len() <= SUMMARY_MAX_BYTES,
            "the summary is too long",
        )?;
        check(is_plain_text(&self.summary), "not plain text")?;
        check(
            self.status != CommandOutcome::Done || !self.summary.is_empty(),
            "a summary is missing",
        )?;
        match action {
            Action::PrReview => {
                check(
                    self.review.is_none() || self.status == CommandOutcome::Done,
                    "a review without done",
                )?;
                check(
                    self.status != CommandOutcome::Done || self.review.is_some(),
                    "a review is missing",
                )?;
            }
            Action::PrSummarize | Action::CiExplain => {
                check(self.review.is_none(), "an output for another action")?
            }
        }
        if let Some(review) = &self.review {
            validate_review(review)?;
        }
        Ok(())
    }
}
/// The only safe way to read a result: size cap, shape walk, strict raw JSON decode,
/// and validation for its action.
pub fn decode_result(bytes: &[u8], action: Action) -> Result<CommandResult, ContractError> {
    check(bytes.len() <= RESULT_MAX_BYTES, "the result is too large")?;
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    decode::check_shape(&value)?;
    let result: CommandResult = serde_json::from_slice(bytes)?;
    result.validate(action)?;
    Ok(result)
}
/// Map every unexpected exit, including a signal, to failure.
pub fn outcome_from_exit(code: Option<i32>) -> CommandOutcome {
    match code {
        Some(EXIT_DONE) => CommandOutcome::Done,
        Some(EXIT_REFUSED) => CommandOutcome::Refused,
        _ => CommandOutcome::Failed,
    }
}

/// The only safe way to write a result, mirroring encode_task.
pub fn encode_result(
    result: &CommandResult,
    action: Action,
    max_bytes: usize,
) -> Result<Vec<u8>, ContractError> {
    result.validate(action)?;
    let bytes = serde_json::to_vec(result)?;
    check(
        bytes.len() <= max_bytes.min(RESULT_MAX_BYTES),
        "the result is too large",
    )?;
    Ok(bytes)
}

/// Validate the bounded review shared by command results and held results.
pub fn validate_review(review: &Review) -> Result<(), ContractError> {
    check(
        review.body.len() <= REVIEW_BODY_MAX_BYTES,
        "the review is too long",
    )?;
    check(is_plain_text(&review.body), "not plain text")?;
    check(review.comments.len() <= COMMENTS_MAX, "too many items")?;
    for comment in &review.comments {
        check(is_relative_path(&comment.path), "not a relative path")?;
        check(is_json_integer(comment.line), "not a line number")?;
        check(
            (1..=COMMENT_BODY_MAX_BYTES).contains(&comment.body.len()),
            "not a comment body",
        )?;
        check(is_plain_text(&comment.body), "not plain text")?;
    }
    Ok(())
}
