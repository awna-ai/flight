use crate::actions::{
    ActionError,
    pr_review::{post_review, read_head},
};
use crate::config::effective_uid;
use crate::contract::{self, Action, Reason, ResultPost, Review, Status};
use crate::gh::Gh;
use crate::run::{RunKey, StateDir, make_private, private};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};

pub const HELD_MAX_SECS: u64 = 7 * 24 * 60 * 60;
pub const HELD_MAX_BYTES: usize = 2_097_152;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeldItem {
    pub version: u32,
    pub room: String,
    pub seq: u64,
    pub flight: String,
    pub action: Action,
    pub repo: String,
    pub pr: u64,
    pub head_commit: Option<String>,
    pub held_at: u64,
    pub summary: String,
    pub review: Option<Review>,
    pub head_moved: bool,
}
pub struct HeldQueue {
    state: PathBuf,
}
fn damaged() -> ActionError {
    ActionError("a held result is damaged")
}
fn stored() -> ActionError {
    ActionError("the held result could not be stored")
}
impl HeldQueue {
    pub fn open(state: &StateDir) -> Result<Self, ActionError> {
        make_private(&state.path().join("held")).map_err(|_| stored())?;
        Ok(Self {
            state: state.path().to_owned(),
        })
    }
    fn path(&self, key: &RunKey) -> PathBuf {
        self.state
            .join("held")
            .join(format!("{}.json", key.file_stem()))
    }
    fn check_folder(&self) -> Result<(), ActionError> {
        private(&self.state.join("held")).map_err(|_| damaged())
    }
    fn sync(&self) -> Result<(), ActionError> {
        fs::File::open(self.state.join("held"))
            .and_then(|f| f.sync_all())
            .map_err(|_| stored())
    }
    pub fn hold(&self, item: &HeldItem) -> Result<(), ActionError> {
        let key = validate(item).ok_or_else(damaged)?;
        let bytes = serde_json::to_vec(item).map_err(|_| stored())?;
        if bytes.len() > HELD_MAX_BYTES {
            return Err(stored());
        }
        self.check_folder()?;
        self.write_item(&key, &bytes, false)
    }

    pub fn get(&self, key: &RunKey) -> Result<Option<HeldItem>, ActionError> {
        self.check_folder()?;
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(key))
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(damaged()),
        };
        let meta = file.metadata().map_err(|_| damaged())?;
        if !meta.is_file()
            || meta.uid() != effective_uid()
            || meta.mode() & 0o7077 != 0
            || meta.len() > HELD_MAX_BYTES as u64
        {
            return Err(damaged());
        }
        let mut bytes = Vec::new();
        file.take((HELD_MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| damaged())?;
        if bytes.len() > HELD_MAX_BYTES {
            return Err(damaged());
        }
        let item: HeldItem = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
        if validate(&item).as_ref() != Some(key) {
            return Err(damaged());
        }
        Ok(Some(item))
    }
    pub fn list(&self) -> Result<Vec<HeldItem>, ActionError> {
        self.check_folder()?;
        let mut items = Vec::new();
        for entry in fs::read_dir(self.state.join("held")).map_err(|_| damaged())? {
            let entry = entry.map_err(|_| damaged())?;
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .and_then(RunKey::from_file_stem)
            else {
                continue;
            };
            if let Ok(Some(item)) = self.get(&key) {
                items.push(item);
            }
        }
        items.sort_by(|a, b| (&a.room, a.seq).cmp(&(&b.room, b.seq)));
        Ok(items)
    }
    fn rewrite(&self, key: &RunKey, item: &HeldItem) -> Result<(), ActionError> {
        self.check_folder()?;
        let bytes = serde_json::to_vec(item).map_err(|_| stored())?;
        self.write_item(key, &bytes, true)
    }
    fn write_item(&self, key: &RunKey, bytes: &[u8], replace: bool) -> Result<(), ActionError> {
        let temporary = self
            .state
            .join("held")
            .join(format!(".{}.tmp", key.file_stem()));
        let write = || -> Result<(), ActionError> {
            match fs::remove_file(&temporary) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(_) => return Err(stored()),
            }
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&temporary)
                .map_err(|_| stored())?;
            file.write_all(bytes)
                .and_then(|_| file.sync_all())
                .map_err(|_| stored())?;
            if !replace {
                match fs::symlink_metadata(self.path(key)) {
                    Ok(_) => return Err(ActionError("the result is already held")),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(_) => return Err(stored()),
                }
            }
            fs::rename(&temporary, self.path(key)).map_err(|_| stored())?;
            Ok(())
        };
        if let Err(error) = write() {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        let _ = self.sync();
        Ok(())
    }
    fn remove_best_effort(&self, key: &RunKey) {
        if self.check_folder().is_err() {
            return;
        }
        let _ = fs::remove_file(self.path(key));
        let _ = self.remove_work(key);
        let _ = self.sync();
    }
    fn remove_work(&self, key: &RunKey) -> Result<(), ActionError> {
        let work = self.state.join("work").join(key.file_stem());
        match fs::symlink_metadata(&work) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    fs::remove_file(work)
                } else {
                    fs::remove_dir_all(work)
                }
                .map_err(|_| stored())?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(stored()),
        }
        Ok(())
    }
    fn remove(&self, key: &RunKey) -> Result<(), ActionError> {
        self.check_folder()?;
        self.remove_work(key)?;
        fs::remove_file(self.path(key)).map_err(|_| stored())?;
        self.sync()
    }
}
fn validate(item: &HeldItem) -> Option<RunKey> {
    let key = RunKey::new(&item.room, item.seq).ok()?;
    if item.version != 1
        || !contract::is_name(&item.flight)
        || !contract::is_repository(&item.repo)
        || !contract::is_json_integer(item.pr)
        || !contract::is_json_integer(item.held_at)
        || item
            .head_commit
            .as_ref()
            .is_some_and(|h| !contract::is_commit_id(h))
        || item.summary.is_empty()
        || item.summary.len() > contract::SUMMARY_MAX_BYTES
        || !contract::is_plain_text(&item.summary)
        || item
            .review
            .as_ref()
            .is_some_and(|r| contract::validate_review(r).is_err())
        || item.head_commit.is_none()
        || (item.action == Action::PrReview) != item.review.is_some()
    {
        return None;
    }
    Some(key)
}
fn expired(item: &HeldItem, now: u64) -> bool {
    item.held_at
        .checked_add(HELD_MAX_SECS)
        .is_some_and(|expiry| now >= expiry)
}
fn declined(seq: u64, reason: Option<Reason>) -> ResultPost {
    ResultPost {
        request: seq,
        status: Status::Declined,
        reason,
        summary: None,
        link: None,
    }
}
pub enum Approval {
    Posted(ResultPost),
    Expired(ResultPost),
    Closed,
    HeadMoved,
}
pub fn approve(
    gh: &Gh,
    queue: &HeldQueue,
    key: &RunKey,
    now: u64,
) -> Result<Approval, ActionError> {
    let mut item = queue.get(key)?.ok_or(ActionError("no such held result"))?;
    if expired(&item, now) {
        queue.remove(key)?;
        return Ok(Approval::Expired(declined(item.seq, Some(Reason::Expired))));
    }
    if let Some(pinned) = &item.head_commit {
        let (head, state) = read_head(gh, &item.repo, item.pr)?;
        if state != "OPEN" {
            return Ok(Approval::Closed);
        }
        if &head != pinned {
            item.head_moved = true;
            queue.rewrite(key, &item)?;
            return Ok(Approval::HeadMoved);
        }
    }
    let link = if let Some(review) = &item.review {
        let head = item.head_commit.as_deref().ok_or_else(damaged)?;
        post_review(gh, &item.repo, item.pr, head, review)?
    } else {
        None
    };
    let post =
        contract::fit_summary(item.seq, &item.summary, link.as_deref()).map_err(|_| damaged())?;
    queue.remove_best_effort(key);
    Ok(Approval::Posted(post))
}
pub fn decline(queue: &HeldQueue, key: &RunKey) -> Result<ResultPost, ActionError> {
    let item = queue.get(key)?.ok_or(ActionError("no such held result"))?;
    queue.remove(key)?;
    Ok(declined(
        item.seq,
        item.head_moved.then_some(Reason::HeadMoved),
    ))
}
pub fn expire(queue: &HeldQueue, now: u64) -> Result<Vec<(RunKey, ResultPost)>, ActionError> {
    let mut posts = Vec::new();
    for item in queue.list()? {
        if expired(&item, now) {
            let key = RunKey::new(&item.room, item.seq).map_err(|_| damaged())?;
            if queue.remove(&key).is_ok() {
                posts.push((key, declined(item.seq, Some(Reason::Expired))));
            }
        }
    }
    Ok(posts)
}
