//! The restricted-mode ready-made command.
mod allowlist;
pub use allowlist::{ALLOWLIST_MAX_BYTES, CheckedAllowlist, read_allowlist};
use flight_core::{
    agent::{
        AgentError,
        child::run_agent,
        input::{read_task, read_untrusted},
        options::parse_model,
        prompt::{build_prompt_fresh, fresh_nonce},
        reply::{emit, failure, result_from_reply},
    },
    contract::RESULT_MAX_BYTES,
};
use serde::Deserialize;
use std::{
    ffi::{OsStr, OsString},
    io::{Read, Write},
    path::Path,
};

/// Restricted mode drops user settings; only checked permission settings are added.
/// The tool list excludes skills, MCP stays empty, and no prompt reaches argv.
pub fn claude_args(tools: &str, settings: Option<&str>, model: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--output-format",
        "json",
        "--restricted",
        "--tools",
        tools,
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(settings) = settings {
        args.extend(["--settings".into(), settings.into()]);
    }
    args.extend(
        [
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ]
        .into_iter()
        .map(OsString::from),
    );
    if let Some(model) = model {
        args.extend(["--model".into(), model.into()]);
    }
    args
}
#[derive(Deserialize)]
struct Envelope {
    is_error: bool,
    subtype: String,
    result: Option<String>,
}

pub fn run(args: &[OsString], stdin: impl Read, stdout: impl Write) -> i32 {
    let mut action = None;
    let mut max_bytes = RESULT_MAX_BYTES;
    let result = (|| {
        let model = parse_model(args)?;
        let task = read_task(stdin)?;
        action = Some(task.action);
        max_bytes = task.limits.result_max_bytes;
        let allow = task
            .allow
            .as_deref()
            .map(Path::new)
            .map(read_allowlist)
            .transpose()?;
        let items = read_untrusted(&task)?;
        let prompt = build_prompt_fresh(&task, &items, fresh_nonce)?;
        let argv = claude_args(
            allow.as_ref().map_or("", |a| a.tools.as_str()),
            allow.as_ref().map(|a| a.settings.as_str()),
            model.as_deref(),
        );
        let run = run_agent(
            OsStr::new("claude"),
            &argv,
            Path::new(&task.workdir),
            prompt.as_bytes(),
        )?;
        let failed = AgentError::failed("the agent run failed");
        if !run.status.success() {
            return Err(failed);
        }
        let envelope: Envelope = serde_json::from_slice(&run.stdout).map_err(|_| failed)?;
        if envelope.is_error || envelope.subtype != "success" {
            return Err(failed);
        }
        result_from_reply(task.action, &envelope.result.ok_or(failed)?)
    })();
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "{}", error.phrase);
            failure(error.outcome, error.phrase)
        }
    };
    emit(&result, action, max_bytes, stdout)
}
