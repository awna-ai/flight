use super::ActionError;
use crate::{
    contract::*,
    diff::DiffLines,
    gh::{GH_JSON_MAX_BYTES, Gh},
    held::{HeldItem, HeldQueue},
    process::Stop,
    run::{RunKey, Workdir},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
};
pub const TITLE_FILE: &str = "pr/title.txt";
pub const BODY_FILE: &str = "pr/body.md";
pub const DIFF_FILE: &str = "pr/diff.patch";
pub const MOVED_HEADING: &str = "Comments on lines outside the diff:";
pub const REVIEW_CUT_MARK: &str = "\n[cut to fit the review]";
pub struct Fetched {
    pub repo: String,
    pub pr: u64,
    pub head_commit: String,
    pub items: Vec<FetchedItem>,
    pub diff: DiffLines,
}
impl Fetched {
    pub fn apply(&self, task: &mut Task) {
        task.head_commit = Some(self.head_commit.clone());
        task.fetched = self.items.clone();
    }
}
fn view(gh: &Gh, repo: &str, pr: u64, fields: &str) -> Result<serde_json::Value, ActionError> {
    let number = pr.to_string();
    let repo = format!("--repo={repo}");
    let out = gh.call(
        &["pr", "view", &number, &repo, "--json", fields],
        Vec::new(),
        GH_JSON_MAX_BYTES,
    )?;
    if out.stop.is_some() || out.exit_code != Some(0) {
        return Err(ActionError("gh could not read the pull request"));
    }
    let value: serde_json::Value = serde_json::from_slice(&out.output)
        .map_err(|_| ActionError("gh printed something unexpected"))?;
    if !value.is_object() {
        return Err(ActionError("gh printed something unexpected"));
    }
    Ok(value)
}
fn head(value: &serde_json::Value) -> Result<(String, String), ActionError> {
    let head = value
        .get("headRefOid")
        .and_then(|v| v.as_str())
        .filter(|v| is_commit_id(v))
        .ok_or(ActionError("gh printed something unexpected"))?;
    let state = value
        .get("state")
        .and_then(|v| v.as_str())
        .ok_or(ActionError("gh printed something unexpected"))?;
    Ok((head.into(), state.into()))
}
pub(crate) fn read_head(gh: &Gh, repo: &str, pr: u64) -> Result<(String, String), ActionError> {
    head(&view(gh, repo, pr, "headRefOid,state")?)
}
pub(crate) fn cut(text: &str, max: usize) -> (&str, bool) {
    let mut n = text.len().min(max);
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    (&text[..n], text.len() > max)
}
pub(crate) fn check_repo(flight: &FlightConfig, params: &Params) -> Result<(), ActionError> {
    if params.validate().is_err()
        || !flight
            .repos
            .iter()
            .any(|r| r.eq_ignore_ascii_case(&params.repo))
    {
        return Err(ActionError("the repository is not in the flight"));
    }
    Ok(())
}
pub(crate) fn write_new(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .write_all(bytes)
}
pub(crate) fn cut_at_line(bytes: &[u8], max: usize) -> Vec<u8> {
    let bytes = &bytes[..bytes.len().min(max)];
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
    bytes[..end].to_vec()
}
pub fn fetch(
    gh: &Gh,
    flight: &FlightConfig,
    params: &Params,
    workdir: &Workdir,
) -> Result<Fetched, ActionError> {
    check_repo(flight, params)?;
    let value = view(
        gh,
        &params.repo,
        params.pr,
        "baseRefOid,body,headRefOid,state,title",
    )?;
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .ok_or(ActionError("gh printed something unexpected"))?;
    let body = value
        .get("body")
        .and_then(|v| v.as_str())
        .ok_or(ActionError("gh printed something unexpected"))?;
    let (head_commit, state) = head(&value)?;
    if state != "OPEN" {
        return Err(ActionError("the pull request is not open"));
    }
    let base = value
        .get("baseRefOid")
        .and_then(|v| v.as_str())
        .filter(|v| is_commit_id(v))
        .ok_or(ActionError("gh printed something unexpected"))?;
    let endpoint = format!("repos/{}/compare/{base}...{head_commit}", params.repo);
    let output = gh.call(
        &[
            "api",
            "-H",
            "Accept: application/vnd.github.diff",
            &endpoint,
        ],
        Vec::new(),
        FETCHED_DIFF_MAX_BYTES,
    )?;
    let (diff, truncated) = match output.stop {
        Some(Stop::TooMuchOutput) => (cut_at_line(&output.output, FETCHED_DIFF_MAX_BYTES), true),
        None if output.exit_code == Some(0) => (output.output, false),
        _ => return Err(ActionError("gh could not read the diff")),
    };
    let (next, state) = read_head(gh, &params.repo, params.pr)?;
    if next != head_commit || state != "OPEN" {
        return Err(ActionError("the head moved during the fetch"));
    }
    let (title, title_cut) = cut(title, FETCHED_TITLE_MAX_BYTES);
    let (body, body_cut) = cut(body, FETCHED_BODY_MAX_BYTES);
    let store = || -> std::io::Result<Vec<FetchedItem>> {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(workdir.path().join("pr"))?;
        let mut items = Vec::new();
        for (what, path, bytes, truncated) in [
            (
                FetchedKind::PrTitle,
                TITLE_FILE,
                title.as_bytes(),
                title_cut,
            ),
            (FetchedKind::PrBody, BODY_FILE, body.as_bytes(), body_cut),
            (FetchedKind::PrDiff, DIFF_FILE, diff.as_slice(), truncated),
        ] {
            write_new(&workdir.path().join(path), bytes)?;
            items.push(FetchedItem {
                what,
                path: path.into(),
                bytes: bytes.len(),
                truncated,
                trust: Trust::Untrusted,
                written_by: "the pull request's author".into(),
            });
        }
        Ok(items)
    };
    let items = store().map_err(|_| ActionError("the fetch could not be stored"))?;
    Ok(Fetched {
        repo: params.repo.clone(),
        pr: params.pr,
        head_commit,
        items,
        diff: DiffLines::parse(&diff),
    })
}
pub fn check_review(review: &Review, diff: &DiffLines, summary: &str) -> Review {
    let mut result = Review {
        body: review.body.clone(),
        comments: Vec::new(),
    };
    let mut moved = Vec::new();
    for comment in &review.comments {
        if diff.contains(&comment.path, comment.side, comment.line) {
            result.comments.push(comment.clone());
        } else {
            let side = match comment.side {
                Side::Left => "left",
                Side::Right => "right",
            };
            moved.push(format!(
                "- {}, line {} ({side} side): {}",
                comment.path, comment.line, comment.body
            ));
        }
    }
    if !moved.is_empty() {
        if !result.body.is_empty() {
            result.body.push_str("\n\n");
        }
        result.body.push_str(MOVED_HEADING);
        result.body.push_str("\n\n");
        result.body.push_str(&moved.join("\n"));
    }
    if result.body.is_empty() {
        result.body = summary.into();
    }
    if result.body.len() > REVIEW_BODY_MAX_BYTES {
        result.body = format!(
            "{}{REVIEW_CUT_MARK}",
            cut(&result.body, REVIEW_BODY_MAX_BYTES - REVIEW_CUT_MARK.len()).0
        );
    }
    result
}
pub fn post_review(
    gh: &Gh,
    repo: &str,
    pr: u64,
    head_commit: &str,
    review: &Review,
) -> Result<Option<String>, ActionError> {
    if !is_repository(repo) || !is_json_integer(pr) || !is_commit_id(head_commit) {
        return Err(ActionError("the review was not posted"));
    }
    let input = serde_json::to_vec(&serde_json::json!({
        "commit_id": head_commit,
        "body": review.body,
        "event": "COMMENT",
        "comments": review.comments
    }))
    .map_err(|_| ActionError("the review was not posted"))?;
    let endpoint = format!("repos/{repo}/pulls/{pr}/reviews");
    let out = gh.call(
        &[
            "api",
            "--method",
            "POST",
            "-H",
            "Accept: application/vnd.github+json",
            &endpoint,
            "--input",
            "-",
        ],
        input,
        GH_JSON_MAX_BYTES,
    )?;
    if out.stop.is_some() || out.exit_code != Some(0) {
        return Err(ActionError("the review was not posted"));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&out.output).unwrap_or(serde_json::Value::Null);
    Ok(value
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|v| is_link(v))
        .map(str::to_owned))
}
#[allow(clippy::too_many_arguments)]
pub fn finish(
    gh: &Gh,
    flight: &FlightConfig,
    key: &RunKey,
    fetched: &Fetched,
    result: &CommandResult,
    workdir: Workdir,
    held: &HeldQueue,
    now: u64,
) -> Result<ResultPost, ActionError> {
    let Some(review) = result.review.as_ref().filter(|_| {
        workdir.key() == key
            && flight
                .repos
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&fetched.repo))
            && flight.matches.action == Action::PrReview
            && result.validate(Action::PrReview).is_ok()
            && result.status == CommandOutcome::Done
    }) else {
        let _ = workdir.remove();
        return Err(ActionError("not a review"));
    };
    let checked = check_review(review, &fetched.diff, &result.summary);
    if flight.post == PostMode::Held {
        if let Err(error) = held.hold(&HeldItem {
            version: 1,
            room: key.room().into(),
            seq: key.seq(),
            flight: flight.name.clone(),
            action: Action::PrReview,
            repo: fetched.repo.clone(),
            pr: fetched.pr,
            head_commit: Some(fetched.head_commit.clone()),
            held_at: now,
            summary: result.summary.clone(),
            review: Some(checked),
            head_moved: false,
        }) {
            let _ = workdir.remove();
            return Err(error);
        }
        return Ok(ResultPost {
            request: key.seq(),
            status: Status::Held,
            reason: None,
            summary: None,
            link: None,
        });
    }
    let posted = if flight.post == PostMode::Direct {
        post_review(
            gh,
            &fetched.repo,
            fetched.pr,
            &fetched.head_commit,
            &checked,
        )
    } else {
        Ok(None)
    };
    let _ = workdir.remove();
    let link = posted?;
    fit_summary(key.seq(), &result.summary, link.as_deref())
        .map_err(|_| ActionError("not a review"))
}
