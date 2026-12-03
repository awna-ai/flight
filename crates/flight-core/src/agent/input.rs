use super::{AgentError, child::AGENT_OUTPUT_MAX_BYTES};
use crate::contract::{FetchedKind, TASK_MAX_BYTES, Task, decode_task, plain_text_lossy};
use std::{fs::OpenOptions, io::Read, os::unix::fs::OpenOptionsExt, path::Path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    RequestNote,
    Fetched(FetchedKind),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UntrustedText {
    pub label: Label,
    pub truncated: bool,
    pub written_by: String,
    pub text: String,
}

pub fn read_task(r: impl Read) -> Result<Task, AgentError> {
    let mut bytes = Vec::new();
    r.take((TASK_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| AgentError::failed("the task could not be read"))?;
    if bytes.len() > TASK_MAX_BYTES {
        return Err(AgentError::failed("the task is too large"));
    }
    Ok(decode_task(&bytes)?)
}

fn read_regular(
    path: &Path,
    cap: usize,
    invalid: &'static str,
    oversized: &'static str,
) -> Result<Vec<u8>, AgentError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| AgentError::failed(invalid))?;
    let meta = file.metadata().map_err(|_| AgentError::failed(invalid))?;
    if !meta.is_file() {
        return Err(AgentError::failed(invalid));
    }
    let mut bytes = Vec::new();
    file.take((cap + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| AgentError::failed(invalid))?;
    if bytes.len() > cap {
        return Err(AgentError::failed(oversized));
    }
    Ok(bytes)
}

pub fn read_untrusted(task: &Task) -> Result<Vec<UntrustedText>, AgentError> {
    let mut items = Vec::new();
    if let Some(note) = &task.note {
        items.push(UntrustedText {
            label: Label::RequestNote,
            truncated: false,
            written_by: plain_text_lossy(&note.written_by),
            text: plain_text_lossy(&note.text),
        });
    }
    for item in &task.fetched {
        let path = Path::new(&item.path);
        let reserved_file = path.file_name().is_some_and(|name| {
            [
                "CLAUDE.md",
                "CLAUDE.local.md",
                "AGENTS.md",
                "AGENTS.override.md",
            ]
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
        });
        let reserved_component = path.components().any(|component| {
            [".claude", ".codex", ".agents"]
                .iter()
                .any(|reserved| component.as_os_str().eq_ignore_ascii_case(reserved))
        });
        if reserved_file || reserved_component {
            return Err(AgentError::failed("a fetched file has a reserved name"));
        }
        let bytes = read_regular(
            &Path::new(&task.workdir).join(&item.path),
            item.what.max_bytes(),
            "a fetched file is missing or not a regular file",
            "a fetched file is over its cap",
        )?;
        items.push(UntrustedText {
            label: Label::Fetched(item.what),
            truncated: item.truncated,
            written_by: plain_text_lossy(&item.written_by),
            text: plain_text_lossy(&String::from_utf8_lossy(&bytes)),
        });
    }
    Ok(items)
}

/// Read the agent's final message without following a symlink or blocking on a device.
pub fn read_output(path: &Path) -> Result<Vec<u8>, AgentError> {
    let bytes = read_regular(
        path,
        AGENT_OUTPUT_MAX_BYTES,
        "the agent run failed",
        "the agent's output is too large",
    )?;
    if bytes.is_empty() {
        return Err(AgentError::failed("the agent run failed"));
    }
    Ok(bytes)
}
