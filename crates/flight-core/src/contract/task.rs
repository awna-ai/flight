use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub version: u32,
    pub action: Action,
    pub params: Params,
    pub request: RequestRef,
    pub requester: Requester,
    #[serde(default)]
    pub note: Option<UntrustedNote>,
    pub workdir: String,
    #[serde(default)]
    pub head_commit: Option<String>,
    pub fetched: Vec<FetchedItem>,
    #[serde(default)]
    pub allow: Option<String>,
    pub limits: TaskLimits,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestRef {
    pub room: String,
    #[serde(default)]
    pub network: Option<String>,
    pub seq: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requester {
    #[serde(default)]
    pub network: Option<String>,
    pub author_host: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub fingerprint: Option<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    Untrusted,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UntrustedNote {
    pub trust: Trust,
    pub written_by: String,
    pub text: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchedKind {
    PrTitle,
    PrBody,
    PrDiff,
    CiChecks,
    CiLog,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchedItem {
    pub what: FetchedKind,
    pub path: String,
    pub bytes: usize,
    pub truncated: bool,
    pub trust: Trust,
    pub written_by: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskLimits {
    pub minutes: u32,
    pub result_max_bytes: usize,
}

impl FetchedKind {
    pub fn max_bytes(self) -> usize {
        match self {
            Self::PrTitle => FETCHED_TITLE_MAX_BYTES,
            Self::PrBody => FETCHED_BODY_MAX_BYTES,
            Self::PrDiff => FETCHED_DIFF_MAX_BYTES,
            Self::CiChecks => FETCHED_CHECKS_MAX_BYTES,
            Self::CiLog => FETCHED_LOG_MAX_BYTES,
        }
    }
}
fn written_by(s: &str) -> Result<(), ContractError> {
    check(
        (1..=200).contains(&s.len()) && !s.contains(['\n', '\t']),
        "not written by",
    )?;
    check(is_plain_text(s), "not plain text")
}
impl Task {
    pub fn validate(&self) -> Result<(), ContractError> {
        check(self.version == CONTRACT_VERSION, "not a contract version")?;
        self.params.validate()?;
        check(is_room_id(&self.request.room), "not a room id")?;
        if let Some(network) = &self.request.network {
            check(is_network_id(network), "not a network id")?;
        }
        check(is_json_integer(self.request.seq), "not a seq")?;
        if let Some(network) = &self.requester.network {
            check(is_network_id(network), "not a network id")?;
        }
        check(is_name(&self.requester.author_host), "not a name")?;
        check(is_member_kind(&self.requester.kind), "not a member kind")?;
        check(is_name(&self.requester.name), "not a name")?;
        if let Some(fingerprint) = &self.requester.fingerprint {
            check(is_fingerprint(fingerprint), "not a fingerprint")?;
        }
        if let Some(note) = &self.note {
            written_by(&note.written_by)?;
            check(note.text.len() <= NOTE_MAX_BYTES, "the note is too long")?;
            check(is_plain_text(&note.text), "not plain text")?;
        }
        check(is_absolute_path(&self.workdir), "not an absolute path")?;
        if let Some(commit) = &self.head_commit {
            check(is_commit_id(commit), "not a commit id")?;
        }
        check(self.fetched.len() <= FETCHED_MAX_ITEMS, "too many items")?;
        let mut paths = std::collections::HashSet::new();
        for item in &self.fetched {
            check(is_relative_path(&item.path), "not a relative path")?;
            check(
                paths.insert(item.path.to_ascii_lowercase()),
                "a duplicate name",
            )?;
            check(
                item.bytes <= item.what.max_bytes(),
                "a fetched item over its cap",
            )?;
            written_by(&item.written_by)?;
        }
        if let Some(allow) = &self.allow {
            check(is_absolute_path(allow), "not an absolute path")?;
        }
        check(
            (1..=240).contains(&self.limits.minutes)
                && (1..=RESULT_MAX_BYTES).contains(&self.limits.result_max_bytes),
            "a limit out of range",
        )
    }
}
/// Validate and encode the task, including its serialized size cap.
pub fn encode_task(task: &Task) -> Result<Vec<u8>, ContractError> {
    task.validate()?;
    let bytes = serde_json::to_vec(task)?;
    check(bytes.len() <= TASK_MAX_BYTES, "the task is too large")?;
    Ok(bytes)
}
/// The only safe way to read a task: size cap, shape walk, strict raw JSON decode,
/// and validation.
pub fn decode_task(bytes: &[u8]) -> Result<Task, ContractError> {
    check(bytes.len() <= TASK_MAX_BYTES, "the task is too large")?;
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    decode::check_shape(&value)?;
    let task: Task = serde_json::from_slice(bytes)?;
    task.validate()?;
    Ok(task)
}
