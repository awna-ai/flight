use flight_core::config::effective_uid;
use flight_core::{
    contract::{Action, Reason, ResultPost, Status},
    run::{RunKey, StateDir},
};
use radio_client::Member;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub version: u32,
    pub room: String,
    pub seq: u64,
    pub to: String,
    pub action: Action,
    pub repo: String,
    pub pr: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub asked_at: u64,
    pub replies: Vec<Reply>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub seq: u64,
    pub host: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    pub at: u64,
}
pub struct AskStore {
    folder: PathBuf,
}
impl AskStore {
    pub fn new(state: &StateDir) -> Self {
        Self {
            folder: state.path().join("asked"),
        }
    }
    fn private_folder(&self) -> Result<(), &'static str> {
        let error = "the asked folder is not private";
        match fs::DirBuilder::new().mode(0o700).create(&self.folder) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(error),
        }
        let meta = fs::symlink_metadata(&self.folder).map_err(|_| error)?;
        if !meta.is_dir() || meta.uid() != effective_uid() || meta.mode() & 0o077 != 0 {
            return Err(error);
        }
        Ok(())
    }
    fn path(&self, key: &RunKey) -> PathBuf {
        self.folder.join(format!("{}.json", key.file_stem()))
    }
    fn write(&self, ask: &Ask) -> Result<(), &'static str> {
        let error = "the request could not be recorded";
        let key = RunKey::new(&ask.room, ask.seq).map_err(|_| error)?;
        let bytes = serde_json::to_vec(ask).map_err(|_| error)?;
        if ask.version != 1 || bytes.len() > 65536 {
            return Err(error);
        }
        let temporary = self.folder.join(format!("{}.json.tmp", key.file_stem()));
        match fs::remove_file(&temporary) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(error),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)
            .map_err(|_| error)?;
        file.write_all(&bytes).map_err(|_| error)?;
        file.sync_all().map_err(|_| error)?;
        fs::rename(&temporary, self.path(&key)).map_err(|_| error)?;
        fs::File::open(&self.folder)
            .and_then(|f| f.sync_all())
            .map_err(|_| error)?;
        Ok(())
    }
    pub fn store(&self, ask: &Ask) -> Result<(), &'static str> {
        self.private_folder()?;
        let key =
            RunKey::new(&ask.room, ask.seq).map_err(|_| "the request could not be recorded")?;
        if self.get(&key)?.is_none() {
            let mut asks = self.list(usize::MAX)?;
            asks.sort_by_key(|a| (a.asked_at, a.seq));
            let remove = asks.len().saturating_sub(499);
            for old in asks.into_iter().take(remove) {
                let old_key = RunKey::new(&old.room, old.seq)
                    .map_err(|_| "the request could not be recorded")?;
                fs::remove_file(self.path(&old_key))
                    .map_err(|_| "the request could not be recorded")?;
            }
        }
        self.write(ask)
    }
    pub fn get(&self, key: &RunKey) -> Result<Option<Ask>, &'static str> {
        self.private_folder()?;
        Ok(self.read(key))
    }
    fn read(&self, key: &RunKey) -> Option<Ask> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(key))
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file()
            || meta.uid() != effective_uid()
            || meta.mode() & 0o7777 != 0o600
            || meta.len() > 65536
        {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(65537).read_to_end(&mut bytes).ok()?;
        if bytes.len() > 65536 {
            return None;
        }
        let ask: Ask = serde_json::from_slice(&bytes).ok()?;
        (ask.version == 1 && ask.room == key.room() && ask.seq == key.seq()).then_some(ask)
    }
    pub fn list(&self, limit: usize) -> Result<Vec<Ask>, &'static str> {
        self.private_folder()?;
        let mut asks = Vec::new();
        for entry in fs::read_dir(&self.folder).map_err(|_| "the requests could not be read")? {
            let entry = entry.map_err(|_| "the requests could not be read")?;
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .and_then(RunKey::from_file_stem)
            else {
                continue;
            };
            if let Some(ask) = self.read(&key) {
                asks.push(ask);
            }
        }
        asks.sort_by_key(|a| std::cmp::Reverse((a.asked_at, a.seq)));
        asks.truncate(limit);
        Ok(asks)
    }
    pub fn add_reply(
        &self,
        key: &RunKey,
        author: &Member,
        host: &str,
        seq: u64,
        result: &ResultPost,
        at: u64,
    ) -> Result<bool, &'static str> {
        let Some(mut ask) = self.get(key)? else {
            return Ok(false);
        };
        if author.kind != "flight"
            || author.name != ask.to
            || result.request != key.seq()
            || ask.replies.len() >= 8
            || ask.replies.iter().any(|r| r.seq == seq)
        {
            return Ok(false);
        }
        ask.replies.push(Reply {
            seq,
            host: host.into(),
            status: result.status,
            reason: result.reason,
            summary: result.summary.clone(),
            link: result.link.clone(),
            at,
        });
        self.write(&ask)?;
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
        sync::atomic::{AtomicU64, Ordering},
    };
    static COUNT: AtomicU64 = AtomicU64::new(0);
    struct Folder(PathBuf);
    impl Folder {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "flight-asked-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
            Self(p)
        }
        fn store(&self) -> AskStore {
            AskStore::new(&StateDir::open(&self.0.join("state"), &self.0.join("config")).unwrap())
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn ask(seq: u64, asked_at: u64) -> Ask {
        Ask {
            version: 1,
            room: "desk".into(),
            seq,
            to: "sam".into(),
            action: Action::PrReview,
            repo: "example/widgets".into(),
            pr: 42,
            note: None,
            asked_at,
            replies: vec![],
        }
    }
    fn key(seq: u64) -> RunKey {
        RunKey::new("desk", seq).unwrap()
    }
    fn author(kind: &str, name: &str) -> Member {
        Member {
            kind: kind.into(),
            name: name.into(),
        }
    }
    fn result() -> ResultPost {
        ResultPost {
            request: 1,
            status: Status::Taken,
            reason: None,
            summary: None,
            link: None,
        }
    }
    #[test]
    fn store_get_and_list_order() {
        let f = Folder::new();
        let s = f.store();
        for a in [ask(1, 10), ask(2, 11), ask(3, 11)] {
            s.store(&a).unwrap();
            assert_eq!(s.get(&key(a.seq)).unwrap(), Some(a));
        }
        assert_eq!(s.list(2).unwrap(), vec![ask(3, 11), ask(2, 11)]);
    }
    #[test]
    fn oldest_is_removed_at_500() {
        let f = Folder::new();
        let s = f.store();
        s.private_folder().unwrap();
        for n in 1..=500 {
            let path = s.path(&key(n));
            fs::write(&path, serde_json::to_vec(&ask(n, n / 2)).unwrap()).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        s.store(&ask(501, 250)).unwrap();
        assert_eq!(s.list(999).unwrap().len(), 500);
        assert_eq!(s.get(&key(1)).unwrap(), None);
        assert!(s.get(&key(501)).unwrap().is_some());
    }
    #[test]
    fn eviction_orders_time_then_sequence() {
        let f = Folder::new();
        let s = f.store();
        s.private_folder().unwrap();
        for n in 1..=500 {
            let path = s.path(&key(n));
            fs::write(
                &path,
                serde_json::to_vec(&ask(n, if n == 499 { 500 } else { 1000 - n })).unwrap(),
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        s.store(&ask(501, 1001)).unwrap();
        assert!(s.get(&key(499)).unwrap().is_none());
        assert!(s.get(&key(500)).unwrap().is_some());
        assert!(s.get(&key(1)).unwrap().is_some());
    }
    #[test]
    fn reply_author_duplicates_and_bound() {
        let f = Folder::new();
        let s = f.store();
        s.store(&ask(1, 0)).unwrap();
        for a in [author("flight", "alex"), author("other", "sam")] {
            assert!(!s.add_reply(&key(1), &a, "host", 2, &result(), 1).unwrap());
        }
        for seq in 2..=9 {
            assert!(
                s.add_reply(&key(1), &author("flight", "sam"), "host", seq, &result(), 1)
                    .unwrap()
            );
            assert!(
                !s.add_reply(&key(1), &author("flight", "sam"), "host", seq, &result(), 1)
                    .unwrap()
            );
        }
        assert!(
            !s.add_reply(&key(1), &author("flight", "sam"), "host", 10, &result(), 1)
                .unwrap()
        );
        assert_eq!(s.get(&key(1)).unwrap().unwrap().replies.len(), 8);
    }
    #[test]
    fn damaged_files_are_skipped_and_never_replied_to() {
        for damage in [
            "mode", "symlink", "sequence", "room", "unknown", "size", "version",
        ] {
            let f = Folder::new();
            let s = f.store();
            s.store(&ask(1, 0)).unwrap();
            let path = s.path(&key(1));
            match damage {
                "mode" => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
                "symlink" => {
                    let target = f.0.join("target");
                    fs::rename(&path, &target).unwrap();
                    symlink(target, &path).unwrap();
                }
                "sequence" => fs::write(&path, serde_json::to_vec(&ask(99, 0)).unwrap()).unwrap(),
                "room" => {
                    let mut a = ask(1, 0);
                    a.room = "other".into();
                    fs::write(&path, serde_json::to_vec(&a).unwrap()).unwrap();
                }
                "unknown" => {
                    let mut v = serde_json::to_value(ask(1, 0)).unwrap();
                    v["unknown"] = true.into();
                    fs::write(&path, v.to_string()).unwrap();
                }
                "size" => {
                    let mut a = ask(1, 0);
                    a.note = Some("x".repeat(65536));
                    fs::write(&path, serde_json::to_vec(&a).unwrap()).unwrap();
                }
                "version" => {
                    let mut a = ask(1, 0);
                    a.version = 2;
                    fs::write(&path, serde_json::to_vec(&a).unwrap()).unwrap();
                }
                _ => unreachable!(),
            }
            let before = fs::read(&path).unwrap();
            assert_eq!(s.get(&key(1)).unwrap(), None, "{damage}");
            assert!(s.list(50).unwrap().is_empty(), "{damage}");
            assert!(
                !s.add_reply(&key(1), &author("flight", "sam"), "host", 10, &result(), 1)
                    .unwrap(),
                "{damage}"
            );
            assert_eq!(fs::read(path).unwrap(), before, "{damage}");
        }
    }
    #[test]
    fn private_folder_required_for_every_operation() {
        let f = Folder::new();
        let s = f.store();
        fs::create_dir(&s.folder).unwrap();
        fs::set_permissions(&s.folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(s.store(&ask(1, 0)), Err("the asked folder is not private"));
        assert_eq!(s.get(&key(1)), Err("the asked folder is not private"));
        assert_eq!(s.list(1), Err("the asked folder is not private"));
        assert_eq!(
            s.add_reply(&key(1), &author("flight", "sam"), "host", 2, &result(), 1),
            Err("the asked folder is not private")
        );
        fs::remove_dir(&s.folder).unwrap();
        symlink(&f.0, &s.folder).unwrap();
        assert_eq!(s.list(1), Err("the asked folder is not private"));
    }
}
