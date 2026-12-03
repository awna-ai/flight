use super::{AgentError, Outcome};
use crate::contract::*;
use serde::Deserialize;
use std::io::Write;

#[derive(Deserialize)]
struct ReplyReview {
    body: String,
    comments: Vec<ReplyComment>,
}
#[derive(Deserialize)]
struct ReplyComment {
    path: String,
    line: u64,
    side: Side,
    body: String,
}
#[derive(Deserialize)]
struct ReplySummary {
    summary: String,
}

fn json_object(text: &str) -> Result<&str, AgentError> {
    let mut text = text.trim();
    if text.starts_with("```") {
        text = text.split_once('\n').map_or("", |(_, rest)| rest).trim();
        if let Some((body, last)) = text.rsplit_once('\n')
            && last.trim() == "```"
        {
            text = body.trim();
        }
    }
    if !text.starts_with('{') {
        let start = text.find('{');
        let end = text.rfind('}');
        if let (Some(start), Some(end)) = (start, end)
            && start <= end
        {
            return Ok(&text[start..=end]);
        }
        return Err(AgentError::failed("the agent's reply holds no JSON object"));
    }
    Ok(text)
}

pub fn result_from_reply(action: Action, text: &str) -> Result<CommandResult, AgentError> {
    let text = json_object(text)?;
    let invalid_json = |_| AgentError::failed("the agent's reply is not the expected JSON");
    match action {
        Action::PrReview => {
            let reply: ReplyReview = serde_json::from_str(text).map_err(invalid_json)?;
            let mut comments = Vec::new();
            for comment in reply.comments {
                let path = plain_text_lossy(&comment.path);
                if !is_relative_path(&path) || !is_json_integer(comment.line) {
                    return Err(AgentError::failed(
                        "the agent's reply is not a valid review",
                    ));
                }
                let body = plain_text_lossy(&comment.body);
                let body = cut_at_char(&body, COMMENT_BODY_MAX_BYTES);
                if !body.is_empty() && comments.len() < COMMENTS_MAX {
                    comments.push(LineComment {
                        path,
                        line: comment.line,
                        side: comment.side,
                        body: body.to_owned(),
                    });
                }
            }
            let count = comments.len();
            let ending = if count == 1 { "comment" } else { "comments" };
            let body = plain_text_lossy(&reply.body);
            Ok(CommandResult {
                version: CONTRACT_VERSION,
                status: CommandOutcome::Done,
                summary: format!("Review ready: {count} line {ending}."),
                review: Some(Review {
                    body: cut_at_char(&body, REVIEW_BODY_MAX_BYTES).to_owned(),
                    comments,
                }),
            })
        }
        Action::PrSummarize | Action::CiExplain => {
            let reply: ReplySummary = serde_json::from_str(text).map_err(invalid_json)?;
            let summary = plain_text_lossy(&reply.summary);
            let summary = cut_at_char(summary.trim(), SUMMARY_MAX_BYTES);
            if summary.is_empty() {
                return Err(AgentError::failed("the agent's reply is empty"));
            }
            Ok(CommandResult {
                version: CONTRACT_VERSION,
                status: CommandOutcome::Done,
                summary: summary.to_owned(),
                review: None,
            })
        }
    }
}

pub fn failure(outcome: Outcome, phrase: &'static str) -> CommandResult {
    CommandResult {
        version: CONTRACT_VERSION,
        status: match outcome {
            Outcome::Refused => CommandOutcome::Refused,
            Outcome::Failed => CommandOutcome::Failed,
        },
        summary: phrase.to_owned(),
        review: None,
    }
}

pub fn emit(
    result: &CommandResult,
    action: Option<Action>,
    max_bytes: usize,
    mut out: impl Write,
) -> i32 {
    let action = action.unwrap_or(Action::PrSummarize);
    let (bytes, status) = match encode_result(result, action, max_bytes) {
        Ok(bytes) => (bytes, result.status),
        Err(error) => {
            let fallback = failure(Outcome::Failed, error.phrase());
            match encode_result(&fallback, action, RESULT_MAX_BYTES) {
                Ok(bytes) => (bytes, CommandOutcome::Failed),
                Err(_) => return EXIT_FAILED,
            }
        }
    };
    if out
        .write_all(&bytes)
        .and_then(|()| out.write_all(b"\n"))
        .is_err()
    {
        return EXIT_FAILED;
    }
    match status {
        CommandOutcome::Done => EXIT_DONE,
        CommandOutcome::Refused => EXIT_REFUSED,
        CommandOutcome::Failed => EXIT_FAILED,
    }
}
