use super::{
    ActionError,
    pr_review::{check_repo, cut, cut_at_line, read_head, write_new},
    reply::finish_reply,
};
use crate::{
    contract::*,
    gh::{GH_JSON_MAX_BYTES, Gh},
    held::HeldQueue,
    process::Stop,
    run::{RunKey, Workdir},
};
use serde::Serialize;
use std::{fs, os::unix::fs::DirBuilderExt};
pub const CHECKS_FILE: &str = "ci/checks.json";
pub const CI_LOGS_MAX: usize = 5;
pub const CHECK_TEXT_MAX_BYTES: usize = 256;
pub struct Fetched {
    pub repo: String,
    pub pr: u64,
    pub head_commit: String,
    pub items: Vec<FetchedItem>,
}
impl Fetched {
    pub fn apply(&self, task: &mut Task) {
        task.head_commit = Some(self.head_commit.clone());
        task.fetched = self.items.clone();
    }
}
pub fn actions_run_id(repo: &str, link: &str) -> Option<u64> {
    let (owner, name) = repo.split_once('/')?;
    let mut parts = link.strip_prefix("https://github.com/")?.splitn(5, '/');
    if !parts.next()?.eq_ignore_ascii_case(owner)
        || !parts.next()?.eq_ignore_ascii_case(name)
        || parts.next()? != "actions"
        || parts.next()? != "runs"
    {
        return None;
    }
    let tail = parts.next()?;
    let end = tail.find(['/', '?', '#']).unwrap_or(tail.len());
    let digits = &tail[..end];
    if digits.is_empty() || digits.len() > 16 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|id| is_json_integer(*id))
}
#[derive(Serialize)]
struct Check {
    name: String,
    workflow: String,
    state: String,
    bucket: String,
    link: Option<String>,
    actions_run: Option<u64>,
    log: Option<String>,
}
fn entries(bytes: &[u8], repo: &str) -> Result<Vec<Check>, ActionError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|_| ActionError("gh printed something unexpected"))?;
    let array = value
        .as_array()
        .ok_or(ActionError("gh printed something unexpected"))?;
    let mut entries = Vec::new();
    for value in array {
        if !value.is_object() {
            return Err(ActionError("gh printed something unexpected"));
        }
        let text = |field| {
            value
                .get(field)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
        };
        let bounded = |field| cut(text(field), CHECK_TEXT_MAX_BYTES).0.to_owned();
        entries.push(Check {
            name: bounded("name"),
            workflow: bounded("workflow"),
            state: bounded("state"),
            bucket: bounded("bucket"),
            link: is_link(text("link")).then(|| text("link").to_owned()),
            actions_run: if text("bucket") == "fail" {
                actions_run_id(repo, text("link"))
            } else {
                None
            },
            log: None,
        });
    }
    entries.sort_by_key(|entry| entry.bucket != "fail");
    Ok(entries)
}
pub fn fetch(
    gh: &Gh,
    flight: &FlightConfig,
    params: &Params,
    workdir: &Workdir,
) -> Result<Fetched, ActionError> {
    check_repo(flight, params)?;
    let (head, state) = read_head(gh, &params.repo, params.pr)?;
    if state != "OPEN" {
        return Err(ActionError("the pull request is not open"));
    }
    let number = params.pr.to_string();
    let repo = format!("--repo={}", params.repo);
    let output = gh.call(
        &[
            "pr",
            "checks",
            &number,
            &repo,
            "--json",
            "bucket,link,name,state,workflow",
        ],
        Vec::new(),
        GH_JSON_MAX_BYTES,
    )?;
    if output.stop.is_some() || !matches!(output.exit_code, Some(0) | Some(8)) {
        return Err(ActionError("gh could not read the checks"));
    }
    let mut entries = entries(&output.output, &params.repo)?;
    let mut seen = Vec::new();
    let mut logs = Vec::new();
    for entry in &entries {
        let Some(id) = entry.actions_run else {
            continue;
        };
        if seen.contains(&id) || seen.len() == CI_LOGS_MAX {
            continue;
        }
        seen.push(id);
        let output = gh.call(
            &["run", "view", &id.to_string(), &repo, "--log-failed"],
            Vec::new(),
            FETCHED_LOG_MAX_BYTES,
        )?;
        let (bytes, truncated) = match output.stop {
            Some(Stop::TooMuchOutput) => (cut_at_line(&output.output, FETCHED_LOG_MAX_BYTES), true),
            None if output.exit_code == Some(0) => (output.output, false),
            _ => continue,
        };
        logs.push((id, format!("ci/run-{id}.log"), bytes, truncated));
    }
    for entry in &mut entries {
        if let Some((_, path, _, _)) = logs
            .iter()
            .find(|(id, _, _, _)| Some(*id) == entry.actions_run)
        {
            entry.log = Some(path.clone());
        }
    }
    let (next, state) = read_head(gh, &params.repo, params.pr)?;
    if next != head || state != "OPEN" {
        return Err(ActionError("the head moved during the fetch"));
    }
    let mut store = || -> std::io::Result<Vec<FetchedItem>> {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(workdir.path().join("ci"))?;
        let mut items = Vec::new();
        for (_, path, bytes, truncated) in &logs {
            write_new(&workdir.path().join(path), bytes)?;
            items.push(FetchedItem {
                what: FetchedKind::CiLog,
                path: path.clone(),
                bytes: bytes.len(),
                truncated: *truncated,
                trust: Trust::Untrusted,
                written_by: "the pull request's CI run".into(),
            });
        }
        let mut bytes = serde_json::to_vec(&entries)?;
        let mut truncated = false;
        while bytes.len() > FETCHED_CHECKS_MAX_BYTES {
            let index = entries
                .iter()
                .rposition(|entry| entry.log.is_none())
                .ok_or_else(|| std::io::Error::other("the fetch could not be stored"))?;
            entries.remove(index);
            truncated = true;
            bytes = serde_json::to_vec(&entries)?;
        }
        write_new(&workdir.path().join(CHECKS_FILE), &bytes)?;
        items.insert(
            0,
            FetchedItem {
                what: FetchedKind::CiChecks,
                path: CHECKS_FILE.into(),
                bytes: bytes.len(),
                truncated,
                trust: Trust::Untrusted,
                written_by: "the pull request's checks".into(),
            },
        );
        Ok(items)
    };
    let items = store().map_err(|_| ActionError("the fetch could not be stored"))?;
    Ok(Fetched {
        repo: params.repo.clone(),
        pr: params.pr,
        head_commit: head,
        items,
    })
}
pub fn finish(
    flight: &FlightConfig,
    key: &RunKey,
    fetched: &Fetched,
    result: &CommandResult,
    workdir: Workdir,
    held: &HeldQueue,
    now: u64,
) -> Result<ResultPost, ActionError> {
    finish_reply(
        Action::CiExplain,
        "not an explanation",
        flight,
        key,
        &fetched.repo,
        fetched.pr,
        &fetched.head_commit,
        result,
        workdir,
        held,
        now,
    )
}
