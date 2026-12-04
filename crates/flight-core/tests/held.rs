use flight_core::{
    contract::{self, Action, Post, Reason, Review, Status},
    gh::Gh,
    held::*,
    run::{RunKey, StateDir, Workdir},
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
static COUNT: AtomicU64 = AtomicU64::new(0);
struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "flight-held-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn setup() -> (Folder, StateDir, HeldQueue, RunKey, HeldItem) {
    let folder = Folder::new();
    let state = StateDir::open(&folder.0.join("state"), &folder.0.join("config")).unwrap();
    let queue = HeldQueue::open(&state).unwrap();
    let key = RunKey::new("desk", 7).unwrap();
    let item = HeldItem {
        version: 1,
        room: "desk".into(),
        seq: 7,
        flight: "review".into(),
        action: Action::PrReview,
        repo: "example/widgets".into(),
        pr: 1,
        head_commit: Some("a".repeat(40)),
        held_at: 100,
        summary: "Reviewed.".into(),
        review: Some(Review {
            body: "Checked.".into(),
            comments: vec![],
        }),
        head_moved: false,
    };
    (folder, state, queue, key, item)
}
fn reply(post: contract::ResultPost) {
    contract::encode_post(&Post::Result(post)).unwrap();
}
#[test]
fn hold_is_private_exclusive_and_round_trips() {
    let (_folder, state, queue, key, item) = setup();
    queue.hold(&item).unwrap();
    assert_eq!(queue.get(&key).unwrap(), Some(item.clone()));
    assert_eq!(queue.list().unwrap(), vec![item.clone()]);
    assert_eq!(
        fs::metadata(
            state
                .path()
                .join("held")
                .join(format!("{}.json", key.file_stem()))
        )
        .unwrap()
        .permissions()
        .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        queue.hold(&item).unwrap_err().phrase(),
        "the result is already held"
    );
}
#[test]
fn decline_removes_work_and_preserves_head_moved_reason() {
    for moved in [false, true] {
        let (_folder, state, queue, key, mut item) = setup();
        item.head_moved = moved;
        let work = Workdir::create(&state, &key).unwrap();
        let path = work.path().to_owned();
        queue.hold(&item).unwrap();
        let post = decline(&queue, &key).unwrap();
        assert_eq!(post.status, Status::Declined);
        assert_eq!(post.reason, moved.then_some(Reason::HeadMoved));
        reply(post);
        assert!(!path.exists());
        assert!(queue.get(&key).unwrap().is_none());
    }
}
#[test]
fn expiry_boundary_removes_without_gh() {
    let (_folder, state, queue, key, item) = setup();
    let work = Workdir::create(&state, &key).unwrap();
    let path = work.path().to_owned();
    queue.hold(&item).unwrap();
    assert!(
        expire(&queue, item.held_at + HELD_MAX_SECS - 1)
            .unwrap()
            .is_empty()
    );
    let gh = Gh::new(&|_| None, Duration::ZERO);
    match approve(&gh, &queue, &key, item.held_at + HELD_MAX_SECS).unwrap() {
        Approval::Expired(post) => {
            assert_eq!(post.reason, Some(Reason::Expired));
            reply(post);
        }
        _ => panic!("not expired"),
    }
    assert!(!path.exists());
}
#[test]
fn damaged_files_are_refused_and_strays_skipped() {
    let (folder, state, queue, key, item) = setup();
    let path = state
        .path()
        .join("held")
        .join(format!("{}.json", key.file_stem()));
    fs::write(state.path().join("held/stray.json"), b"bad").unwrap();
    assert!(queue.list().unwrap().is_empty());
    for bytes in [
        serde_json::to_vec(&item).unwrap(),
        vec![b'x'; HELD_MAX_BYTES + 1],
        {
            let mut value = serde_json::to_value(&item).unwrap();
            value["unknown"] = true.into();
            serde_json::to_vec(&value).unwrap()
        },
    ] {
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(
            queue.get(&key).unwrap_err().phrase(),
            "a held result is damaged"
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        if bytes.len() != serde_json::to_vec(&item).unwrap().len() {
            assert_eq!(
                queue.get(&key).unwrap_err().phrase(),
                "a held result is damaged"
            );
        }
        fs::remove_file(&path).unwrap();
    }
    fs::write(folder.0.join("target"), serde_json::to_vec(&item).unwrap()).unwrap();
    fs::set_permissions(folder.0.join("target"), fs::Permissions::from_mode(0o600)).unwrap();
    symlink(folder.0.join("target"), &path).unwrap();
    assert_eq!(
        queue.get(&key).unwrap_err().phrase(),
        "a held result is damaged"
    );
}
fn fake(
    folder: &Folder,
    head: &str,
    state: &str,
    api_exit: u32,
) -> std::collections::HashMap<String, std::ffi::OsString> {
    fs::create_dir(folder.0.join("bin")).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{0}/calls'\nif [ \"$1\" = api ]; then cat > '{0}/input'; printf '{{\"html_url\":\"https://github.com/example/widgets/pull/1#review\"}}'; exit {3}; fi\nprintf '%s' '{{\"headRefOid\":\"{1}\",\"state\":\"{2}\"}}'\n",
        folder.0.display(),
        head,
        state,
        api_exit
    );
    fs::write(folder.0.join("bin/gh"), script).unwrap();
    fs::set_permissions(folder.0.join("bin/gh"), fs::Permissions::from_mode(0o700)).unwrap();
    [(
        "PATH".into(),
        format!("{}:/usr/bin:/bin", folder.0.join("bin").display()).into(),
    )]
    .into()
}
#[test]
fn approve_posts_once_and_removes_at_last_live_second() {
    let (folder, state, queue, key, item) = setup();
    let work = Workdir::create(&state, &key).unwrap();
    let path = work.path().to_owned();
    queue.hold(&item).unwrap();
    let env = fake(&folder, &"a".repeat(40), "OPEN", 0);
    let source = |name: &str| env.get(name).cloned();
    let gh = Gh::new(&source, Duration::from_secs(2));
    match approve(&gh, &queue, &key, item.held_at + HELD_MAX_SECS - 1).unwrap() {
        Approval::Posted(post) => {
            assert_eq!(post.status, Status::Done);
            reply(post)
        }
        _ => panic!("not posted"),
    }
    assert_eq!(
        fs::read_to_string(folder.0.join("calls")).unwrap(),
        "pr\napi\n"
    );
    assert!(queue.get(&key).unwrap().is_none());
    assert!(!path.exists());
}
#[test]
fn closed_and_moved_heads_are_kept() {
    for (state, head, moved) in [
        ("CLOSED", "a".repeat(40), false),
        ("OPEN", "b".repeat(40), true),
    ] {
        let (folder, _state, queue, key, item) = setup();
        queue.hold(&item).unwrap();
        let env = fake(&folder, &head, state, 0);
        let source = |name: &str| env.get(name).cloned();
        let gh = Gh::new(&source, Duration::from_secs(2));
        match approve(&gh, &queue, &key, 101).unwrap() {
            Approval::Closed => assert!(!moved),
            Approval::HeadMoved => assert!(moved),
            _ => panic!("unexpected approval"),
        }
        let mut expected = item;
        expected.head_moved = moved;
        assert_eq!(queue.get(&key).unwrap(), Some(expected));
        assert_eq!(fs::read_to_string(folder.0.join("calls")).unwrap(), "pr\n");
        let post = decline(&queue, &key).unwrap();
        assert_eq!(post.reason, moved.then_some(Reason::HeadMoved));
        reply(post);
    }
}
#[test]
fn failed_post_keeps_item() {
    let (folder, _state, queue, key, item) = setup();
    queue.hold(&item).unwrap();
    let env = fake(&folder, &"a".repeat(40), "OPEN", 1);
    let source = |name: &str| env.get(name).cloned();
    let gh = Gh::new(&source, Duration::from_secs(2));
    assert_eq!(
        approve(&gh, &queue, &key, 101).err().unwrap().phrase(),
        "the review was not posted"
    );
    assert_eq!(queue.get(&key).unwrap(), Some(item));
}
#[test]
fn expire_is_sorted_and_preserves_fresh_items() {
    let (_folder, state, queue, _key, item) = setup();
    for (room, seq, time) in [("team-room", 3, 100), ("desk", 9, 100), ("desk", 2, 101)] {
        let mut next = item.clone();
        next.room = room.into();
        next.seq = seq;
        next.held_at = time;
        queue.hold(&next).unwrap();
        Workdir::create(&state, &RunKey::new(room, seq).unwrap()).unwrap();
    }
    let replies = expire(&queue, 100 + HELD_MAX_SECS).unwrap();
    assert_eq!(
        replies.iter().map(|(_, p)| p.request).collect::<Vec<_>>(),
        [9, 3]
    );
    for (key, post) in replies {
        assert!(!state.path().join("work").join(key.file_stem()).exists());
        assert_eq!(post.reason, Some(Reason::Expired));
        reply(post)
    }
    assert_eq!(queue.list().unwrap()[0].seq, 2);
    assert!(
        state
            .path()
            .join("work")
            .join(RunKey::new("desk", 2).unwrap().file_stem())
            .exists()
    );
}
#[test]
fn held_folder_symlink_and_item_name_mismatch_are_refused() {
    let (folder, state, queue, key, item) = setup();
    fs::remove_dir(state.path().join("held")).unwrap();
    fs::create_dir(folder.0.join("other")).unwrap();
    symlink(folder.0.join("other"), state.path().join("held")).unwrap();
    assert!(HeldQueue::open(&state).is_err());
    fs::remove_file(state.path().join("held")).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(state.path().join("held"))
        .unwrap();
    queue.hold(&item).unwrap();
    fs::rename(
        state
            .path()
            .join("held")
            .join(format!("{}.json", key.file_stem())),
        state.path().join("held").join(format!(
            "{}.json",
            RunKey::new("desk", 8).unwrap().file_stem()
        )),
    )
    .unwrap();
    assert_eq!(
        queue
            .get(&RunKey::new("desk", 8).unwrap())
            .unwrap_err()
            .phrase(),
        "a held result is damaged"
    );
}
#[test]
fn decline_unlinks_work_symlink_without_touching_target() {
    let (folder, state, queue, key, item) = setup();
    fs::create_dir(folder.0.join("target")).unwrap();
    fs::write(folder.0.join("target/keep"), b"keep").unwrap();
    symlink(
        folder.0.join("target"),
        state.path().join("work").join(key.file_stem()),
    )
    .unwrap();
    queue.hold(&item).unwrap();
    reply(decline(&queue, &key).unwrap());
    assert_eq!(fs::read(folder.0.join("target/keep")).unwrap(), b"keep");
    assert!(fs::symlink_metadata(state.path().join("work").join(key.file_stem())).is_err());
}
#[test]
fn invalid_items_cannot_be_held_or_read() {
    let (_folder, state, queue, key, item) = setup();
    let base = serde_json::to_value(&item).unwrap();
    for (field, replacement) in [
        ("version", 2.into()),
        ("room", "".into()),
        ("seq", 0.into()),
        ("flight", "".into()),
        ("repo", "invalid".into()),
        ("pr", 0.into()),
        ("head_commit", "short".into()),
        ("head_commit", serde_json::Value::Null),
        ("summary", "".into()),
        ("summary", "\u{0000}".into()),
        (
            "summary",
            "x".repeat(contract::SUMMARY_MAX_BYTES + 1).into(),
        ),
        ("review", serde_json::Value::Null),
        (
            "review",
            serde_json::json!({"body":"valid","comments":[{"path":"../x","line":1,"side":"RIGHT","body":"valid"}]}),
        ),
    ] {
        let mut value = base.clone();
        value[field] = replacement;
        let invalid: HeldItem = serde_json::from_value(value.clone()).unwrap();
        assert!(queue.hold(&invalid).is_err(), "accepted invalid {field}");
        let path = state
            .path()
            .join("held")
            .join(format!("{}.json", key.file_stem()));
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            queue.get(&key).unwrap_err().phrase(),
            "a held result is damaged"
        );
        fs::remove_file(path).unwrap();
    }
}
#[test]
fn maximum_held_at_is_refused_by_hold_and_get() {
    let (_folder, state, queue, key, mut item) = setup();
    item.held_at = u64::MAX;
    assert!(queue.hold(&item).is_err(), "accepted maximum held_at");
    let path = state
        .path()
        .join("held")
        .join(format!("{}.json", key.file_stem()));
    fs::write(&path, serde_json::to_vec(&item).unwrap()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(queue.get(&key).is_err());
}

#[test]
fn list_skips_damaged_items() {
    let (_folder, state, queue, key, item) = setup();
    queue.hold(&item).unwrap();
    let damaged = RunKey::new("desk", 8).unwrap();
    fs::write(
        state
            .path()
            .join("held")
            .join(format!("{}.json", damaged.file_stem())),
        b"bad",
    )
    .unwrap();
    assert_eq!(queue.list().unwrap(), vec![item]);
    assert!(queue.get(&key).unwrap().is_some());
}

#[test]
fn hold_removes_stale_temporary_file_and_cleans_failed_rename() {
    let (_folder, state, queue, key, item) = setup();
    let temporary = state
        .path()
        .join("held")
        .join(format!(".{}.tmp", key.file_stem()));
    fs::write(&temporary, b"stale").unwrap();
    queue.hold(&item).unwrap();
    assert!(!temporary.exists(), "stale temporary survived hold");
    fs::write(&temporary, b"stale").unwrap();
    assert_eq!(
        queue.hold(&item).unwrap_err().phrase(),
        "the result is already held"
    );
    assert!(!temporary.exists(), "failed hold left temporary");
    assert_eq!(queue.get(&key).unwrap(), Some(item));
}

#[test]
fn every_call_checks_replaced_held_folder() {
    let (folder, state, queue, key, item) = setup();
    queue.hold(&item).unwrap();
    fs::rename(state.path().join("held"), folder.0.join("other")).unwrap();
    symlink(folder.0.join("other"), state.path().join("held")).unwrap();
    let mut next = item.clone();
    next.seq = 8;
    assert!(queue.hold(&next).is_err());
    assert!(queue.get(&key).is_err());
    assert!(queue.list().is_err());
    assert!(decline(&queue, &key).is_err());
}
#[test]
fn successful_approve_ignores_work_removal_failure() {
    let (folder, state, queue, key, item) = setup();
    let work = Workdir::create(&state, &key).unwrap();
    let locked = work.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("keep"), b"keep").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    queue.hold(&item).unwrap();
    let env = fake(&folder, &"a".repeat(40), "OPEN", 0);
    let source = |name: &str| env.get(name).cloned();
    let outcome = approve(&Gh::new(&source, Duration::from_secs(2)), &queue, &key, 101);
    if locked.exists() {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert!(
        matches!(outcome, Ok(Approval::Posted(_))),
        "successful post failed cleanup"
    );
    assert!(queue.get(&key).unwrap().is_none());
}

#[test]
fn expire_continues_after_removal_failure() {
    let (_folder, state, queue, key, item) = setup();
    queue.hold(&item).unwrap();
    let work = Workdir::create(&state, &key).unwrap();
    let locked = work.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("keep"), b"keep").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    let mut next = item.clone();
    next.seq = 8;
    queue.hold(&next).unwrap();
    let outcome = expire(&queue, item.held_at + HELD_MAX_SECS);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(outcome.is_ok(), "one failed removal stopped expiry");
    let posts = outcome.unwrap();
    assert_eq!(posts.len(), 1);
    assert!(posts.iter().all(|(removed, _)| removed != &key));
    assert_eq!(queue.get(&key).unwrap(), Some(item.clone()));
    assert!(
        queue
            .get(&RunKey::new("desk", 8).unwrap())
            .unwrap()
            .is_none()
    );
    let posts = expire(&queue, item.held_at + HELD_MAX_SECS).unwrap();
    assert_eq!(posts.len(), 1);
    let (removed, post) = posts.into_iter().next().unwrap();
    assert_eq!(removed, key);
    assert_eq!(post.request, 7);
    assert_eq!(post.status, Status::Declined);
    assert_eq!(post.reason, Some(Reason::Expired));
    reply(post);
    assert!(queue.get(&key).unwrap().is_none());
    assert!(!work.path().exists());
}

#[test]
fn reply_items_require_head_and_no_review() {
    for action in [Action::PrSummarize, Action::CiExplain] {
        let (_folder, _state, queue, _key, mut item) = setup();
        item.action = action;
        assert_eq!(
            queue.hold(&item).unwrap_err().phrase(),
            "a held result is damaged"
        );
        item.review = None;
        item.head_commit = None;
        assert_eq!(
            queue.hold(&item).unwrap_err().phrase(),
            "a held result is damaged"
        );
    }
}
