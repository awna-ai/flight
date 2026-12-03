//! The read-only sandbox ready-made command.
mod output;
use flight_core::{
    agent::{
        AgentError,
        child::run_agent,
        input::{read_output, read_task, read_untrusted},
        options::parse_model,
        prompt::{build_prompt_fresh, fresh_nonce},
        reply::{emit, failure, result_from_reply},
    },
    contract::RESULT_MAX_BYTES,
};
use output::OutputFolder;
use std::{
    ffi::{OsStr, OsString},
    io::{Read, Write},
    path::Path,
};

/// Web search is disabled; the read-only sandbox stops writes and the shell's
/// network. User config (including
/// MCP, profiles, plugins and hook trust) and exec rules are ignored; overrides
/// still apply. Ephemeral mode keeps no session. Project docs and skill discovery
/// are disabled, as are features that load user setup or reach outside the run.
/// Approval policy never asks. The agent's global home instructions still load.
pub fn codex_args(workdir: &Path, last_message: &Path, model: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "exec",
        "--sandbox",
        "read-only",
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--skip-git-repo-check",
        "-c",
        "approval_policy=\"never\"",
        "-c",
        "project_doc_max_bytes=0",
        "-c",
        "skills.include_instructions=false",
        "-c",
        "skills.bundled.enabled=false",
        "-c",
        "web_search=\"disabled\"",
        "--enable",
        "skip_host_skill_discovery",
        "--disable",
        "hooks",
        "--disable",
        "apps",
        "--disable",
        "plugins",
        "--disable",
        "memories",
        "--disable",
        "shell_snapshot",
        "--disable",
        "skill_mcp_dependency_install",
        "--disable",
        "browser_use",
        "--disable",
        "browser_use_external",
        "--disable",
        "browser_use_full_cdp_access",
        "--disable",
        "computer_use",
        "--disable",
        "in_app_browser",
        "--disable",
        "image_generation",
        "--disable",
        "multi_agent",
        "--disable",
        "remote_plugin",
        "--disable",
        "plugin_sharing",
        "--disable",
        "tool_suggest",
        "--disable",
        "skill_search",
        "--color",
        "never",
        "-C",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    args.extend([
        workdir.as_os_str().to_owned(),
        "-o".into(),
        last_message.as_os_str().to_owned(),
    ]);
    if let Some(model) = model {
        args.extend(["--model".into(), model.into()]);
    }
    args.push("-".into());
    args
}

pub fn run(args: &[OsString], stdin: impl Read, stdout: impl Write) -> i32 {
    let mut action = None;
    let mut max_bytes = RESULT_MAX_BYTES;
    let result = (|| {
        let model = parse_model(args)?;
        let task = read_task(stdin)?;
        action = Some(task.action);
        max_bytes = task.limits.result_max_bytes;
        if task.allow.is_some() {
            return Err(AgentError::refused(
                "this command takes no allowlist: its agent cannot hold a run to a tool list",
            ));
        }
        let items = read_untrusted(&task)?;
        let prompt = build_prompt_fresh(&task, &items, fresh_nonce)?;
        let output = OutputFolder::new()?;
        let last_message = output.last_message();
        let argv = codex_args(Path::new(&task.workdir), &last_message, model.as_deref());
        let run = run_agent(
            OsStr::new("codex"),
            &argv,
            Path::new(&task.workdir),
            prompt.as_bytes(),
        )?;
        if !run.status.success() {
            return Err(AgentError::failed("the agent run failed"));
        }
        let bytes = read_output(&last_message)?;
        let reply =
            std::str::from_utf8(&bytes).map_err(|_| AgentError::failed("the agent run failed"))?;
        result_from_reply(task.action, reply)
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
