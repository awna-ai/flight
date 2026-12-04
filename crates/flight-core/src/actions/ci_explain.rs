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
use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf};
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
            actions_run: if text("bucket") == "fail" && is_link(text("link")) {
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
struct LogCache(Option<PathBuf>);
impl LogCache {
    fn remove(mut self) -> std::io::Result<()> {
        self.0.take().map_or(Ok(()), fs::remove_dir_all)
    }
}
impl Drop for LogCache {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_dir_all(path);
        }
    }
}
fn checks_bytes(entries: &[Check]) -> std::io::Result<(Vec<u8>, bool)> {
    let mut lengths = entries
        .iter()
        .map(|entry| serde_json::to_vec(entry).map(|bytes| bytes.len()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut count = entries.len();
    let mut size = 2 + lengths.iter().sum::<usize>() + count.saturating_sub(1);
    let mut truncated = false;
    for has_log in [false, true] {
        for (entry, length) in entries.iter().zip(&mut lengths).rev() {
            if size <= FETCHED_CHECKS_MAX_BYTES {
                break;
            }
            if *length != 0 && entry.log.is_some() == has_log {
                size -= *length + usize::from(count > 1);
                count -= 1;
                *length = 0;
                truncated = true;
            }
        }
    }
    let kept = entries
        .iter()
        .zip(lengths)
        .filter_map(|(entry, length)| (length != 0).then_some(entry))
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&kept)?;
    if bytes.len() > FETCHED_CHECKS_MAX_BYTES {
        return Err(std::io::Error::other("the fetch could not be stored"));
    }
    Ok((bytes, truncated))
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
    let mut cache = None;
    for entry in &entries {
        let Some(id) = entry.actions_run else {
            continue;
        };
        if seen.contains(&id) || seen.len() == CI_LOGS_MAX {
            continue;
        }
        seen.push(id);
        let id_text = id.to_string();
        let Ok(output) = gh.call(
            &["run", "view", &id_text, &repo, "--json", "headSha"],
            Vec::new(),
            GH_JSON_MAX_BYTES,
        ) else {
            continue;
        };
        if output.stop.is_some() || output.exit_code != Some(0) {
            continue;
        }
        let run: serde_json::Value = match serde_json::from_slice(&output.output) {
            Ok(run) => run,
            Err(_) => continue,
        };
        if run
            .as_object()
            .and_then(|run| run.get("headSha"))
            .and_then(serde_json::Value::as_str)
            != Some(head.as_str())
        {
            continue;
        }
        if cache.is_none() {
            let path = workdir.path().join(".cache");
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(|_| ActionError("the fetch could not be stored"))?;
            cache = Some(LogCache(Some(path)));
        }
        let cache = cache
            .as_ref()
            .ok_or(ActionError("the fetch could not be stored"))?;
        let output = gh.call_with_cache(
            &["run", "view", &id_text, &repo, "--log-failed"],
            Vec::new(),
            FETCHED_LOG_MAX_BYTES,
            cache
                .0
                .as_deref()
                .ok_or(ActionError("the fetch could not be stored"))?,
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
    if let Some(cache) = cache.take() {
        cache
            .remove()
            .map_err(|_| ActionError("the fetch could not be stored"))?;
    }
    if !matches!(fs::symlink_metadata(workdir.path().join(".cache")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(ActionError("the fetch could not be stored"));
    }
    let (next, state) = read_head(gh, &params.repo, params.pr)?;
    if next != head || state != "OPEN" {
        return Err(ActionError("the head moved during the fetch"));
    }
    let store = || -> std::io::Result<Vec<FetchedItem>> {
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
        let (bytes, truncated) = checks_bytes(&entries)?;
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
