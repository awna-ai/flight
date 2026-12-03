use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    #[serde(rename = "pr.review")]
    PrReview,
    #[serde(rename = "pr.summarize")]
    PrSummarize,
    #[serde(rename = "ci.explain")]
    CiExplain,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Params {
    pub repo: String,
    pub pr: u64,
}
impl Params {
    pub fn validate(&self) -> Result<(), ContractError> {
        check(is_repository(&self.repo), "not a repository")?;
        check(is_json_integer(self.pr), "not a pull request number")
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestPost {
    pub to: String,
    pub action: Action,
    pub params: Params,
    #[serde(default)]
    pub note: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimPost {
    pub request: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Taken,
    Held,
    Done,
    Declined,
    NotTaken,
    Busy,
    Failed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Expired,
    HeadMoved,
    Refused,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultPost {
    pub request: u64,
    pub status: Status,
    #[serde(default)]
    pub reason: Option<Reason>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Post {
    #[serde(rename = "flight/request/1")]
    Request(RequestPost),
    #[serde(rename = "flight/claim/1")]
    Claim(ClaimPost),
    #[serde(rename = "flight/result/1")]
    Result(ResultPost),
}

/// The suffix added to a shortened room summary.
pub const CUT_MARK: &str = "\n[cut to fit the room]";

impl RequestPost {
    pub fn validate(&self) -> Result<(), ContractError> {
        check(is_name(&self.to), "not a name")?;
        self.params.validate()?;
        if let Some(note) = &self.note {
            check(note.len() <= NOTE_MAX_BYTES, "the note is too long")?;
            check(is_plain_text(note), "not plain text")?;
        }
        Ok(())
    }
}
impl ResultPost {
    pub fn validate(&self) -> Result<(), ContractError> {
        check(is_json_integer(self.request), "not a seq")?;
        check(
            self.reason.is_none() || self.status == Status::Declined,
            "a reason without declined",
        )?;
        check(
            (self.summary.is_none() && self.link.is_none()) || self.status == Status::Done,
            "a summary or link without done",
        )?;
        if let Some(summary) = &self.summary {
            check(is_plain_text(summary), "not plain text")?;
        }
        if let Some(link) = &self.link {
            check(is_link(link), "not a link")?;
        }
        Ok(())
    }
}
impl Post {
    pub fn validate(&self) -> Result<(), ContractError> {
        match self {
            Self::Request(request) => request.validate(),
            Self::Claim(claim) => check(is_json_integer(claim.request), "not a seq"),
            Self::Result(result) => result.validate(),
        }
    }
}

pub(crate) fn check_action(value: &serde_json::Value) -> Result<(), ContractError> {
    if let Some(action) = value.get("action").and_then(serde_json::Value::as_str) {
        check(
            matches!(action, "pr.review" | "pr.summarize" | "ci.explain"),
            "not an action",
        )?;
    }
    Ok(())
}

/// Decode only Flight's posts, refusing oversized input before parsing.
pub fn decode_post(body: &str) -> Result<Option<Post>, ContractError> {
    check(
        body.len() <= POST_BODY_MAX_BYTES,
        "the post is larger than 4 KiB",
    )?;
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Ok(None);
    };
    let Some(kind) = value.get("kind").and_then(serde_json::Value::as_str) else {
        return Ok(None);
    };
    let post: Post = match kind {
        "flight/request/1" => {
            check_action(&value)?;
            serde_json::from_str(body)?
        }
        "flight/claim/1" => serde_json::from_str(body)?,
        "flight/result/1" => serde_json::from_str(body)?,
        kind if kind.starts_with("flight/") => return Err(ContractError("not a flight kind")),
        _ => return Ok(None),
    };
    post.validate()?;
    Ok(Some(post))
}

/// Encode a validated compact post without shortening any field.
pub fn encode_post(post: &Post) -> Result<String, ContractError> {
    post.validate()?;
    let body = serde_json::to_string(post)?;
    check(
        body.len() <= POST_BODY_MAX_BYTES,
        "the post is larger than 4 KiB",
    )?;
    Ok(body)
}

/// Fit a done summary to the encoded room body using a character-boundary binary search.
pub fn fit_summary(
    request: u64,
    summary: &str,
    link: Option<&str>,
) -> Result<ResultPost, ContractError> {
    let mut reply = ResultPost {
        request,
        status: Status::Done,
        reason: None,
        summary: Some(summary.to_owned()),
        link: link.map(str::to_owned),
    };
    reply.validate()?;
    if encode_post(&Post::Result(reply.clone())).is_ok() {
        return Ok(reply);
    }
    let boundaries: Vec<_> = summary
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(summary.len()))
        .collect();
    let (mut low, mut high) = (0, boundaries.len());
    while low < high {
        let mid = low + (high - low) / 2;
        reply.summary = Some(format!("{}{CUT_MARK}", &summary[..boundaries[mid]]));
        if encode_post(&Post::Result(reply.clone())).is_ok() {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let Some(index) = low.checked_sub(1) else {
        return Err(ContractError("the post is larger than 4 KiB"));
    };
    reply.summary = Some(format!("{}{CUT_MARK}", &summary[..boundaries[index]]));
    Ok(reply)
}
