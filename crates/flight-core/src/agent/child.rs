use super::AgentError;
use std::{
    ffi::{OsStr, OsString},
    io::{Read, Write},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    thread,
};

pub const AGENT_OUTPUT_MAX_BYTES: usize = 4 * 1024 * 1024;
#[derive(Debug)]
pub struct AgentRun {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
}

/// Inherit the command's environment and process group unchanged.
/// The agent's stderr is discarded: it may hold what the agent read. There is no
/// separate timer: the runner's time limit kills the whole group, including this child.
pub fn run_agent(
    program: &OsStr,
    args: &[OsString],
    cwd: &Path,
    stdin: &[u8],
) -> Result<AgentRun, AgentError> {
    let failed = AgentError::failed("the agent run failed");
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            AgentError::failed(if error.kind() == std::io::ErrorKind::NotFound {
                "the agent CLI is not on PATH"
            } else {
                "the agent CLI could not start"
            })
        })?;
    let Some(mut input) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed);
    };
    let Some(output) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(failed);
    };
    let stdin = stdin.to_vec();
    let writer = match thread::Builder::new().spawn(move || input.write_all(&stdin)) {
        Ok(writer) => writer,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed);
        }
    };
    let mut stdout = Vec::new();
    let read = output
        .take((AGENT_OUTPUT_MAX_BYTES + 1) as u64)
        .read_to_end(&mut stdout);
    if read.is_err() || stdout.len() > AGENT_OUTPUT_MAX_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        let _ = writer.join();
        return Err(if stdout.len() > AGENT_OUTPUT_MAX_BYTES {
            AgentError::failed("the agent's output is too large")
        } else {
            failed
        });
    }
    let status = child.wait().map_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
        failed
    });
    let written = writer.join();
    if !matches!(written, Ok(Ok(()))) {
        return Err(failed);
    }
    Ok(AgentRun {
        status: status?,
        stdout,
    })
}
