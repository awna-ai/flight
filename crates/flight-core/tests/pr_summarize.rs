use flight_core::{
    actions::pr_summarize::*,
    contract::*,
    gh::Gh,
    held::HeldQueue,
    run::{RunKey, StateDir, Workdir},
};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "flight-review-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIFF: &str = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n";
fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let v: serde_json::Value =
        serde_json::from_slice(&fs::read(format!("../../contract/v1/{name}")).unwrap()).unwrap();
    serde_json::from_value(v["value"].clone()).unwrap()
}
fn setup(f: &Folder) -> HashMap<String, OsString> {
    fs::create_dir(f.0.join("bin")).unwrap();
    let script = format!(
        r#"#!/bin/sh
base='{}'
n=0
[ ! -f "$base/calls" ] || n=$(wc -l < "$base/calls")
n=$((n+1))
printf '%s' "$1" >> "$base/calls"
shift
for arg do printf '\t%s' "$arg" >> "$base/calls"; done
printf '\n' >> "$base/calls"
/usr/bin/env > "$base/env-$n"
case "$1" in
view) case "$*" in *body,headRefOid,state,title*) file=view;; *) file=head;; esac;;
-H) file=diff;;
*) file=api; cat > "$base/stdin-$n";;
esac
[ ! -f "$base/sleep-$file" ] || sleep 2
[ ! -f "$base/exit-$file" ] || exit $(cat "$base/exit-$file")
case "$file" in diff) cat "$base/diff.patch";; *) cat "$base/$file.json";; esac
"#,
        f.0.display()
    );
    fs::write(f.0.join("bin/gh"), script).unwrap();
    fs::set_permissions(f.0.join("bin/gh"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        f.0.join("view.json"),
        serde_json::json!({"baseRefOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","headRefOid":HEAD,"state":"OPEN","title":"Title","body":"Body"})
            .to_string(),
    )
    .unwrap();
    fs::write(
        f.0.join("head.json"),
        serde_json::json!({"baseRefOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","headRefOid":HEAD,"state":"OPEN"}).to_string(),
    )
    .unwrap();
    fs::write(
        f.0.join("api.json"),
        r#"{"html_url":"https://github.com/example/widgets/pull/42#review"}"#,
    )
    .unwrap();
    fs::write(f.0.join("diff.patch"), DIFF).unwrap();
    let mut env = HashMap::from([(
        "PATH".into(),
        OsString::from(format!("{}:/usr/bin:/bin", f.0.join("bin").display())),
    )]);
    for key in [
        "HOME",
        "USER",
        "LOGNAME",
        "LANG",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "GH_CONFIG_DIR",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "GH_HOST",
        "GH_REPO",
        "PAGER",
        "FLIGHT_TEST_UNLISTED",
    ] {
        env.insert(key.into(), OsString::from("marker"));
    }
    env
}
fn objects(f: &Folder) -> (FlightConfig, Task, Workdir, HeldQueue) {
    let config: Config = fixture("19-full-config.json");
    let mut task: Task = fixture("14-review-task.json");
    let state = StateDir::open(&f.0.join("state"), &f.0.join("config")).unwrap();
    let key = RunKey::new("desk", 7).unwrap();
    let work = Workdir::create(&state, &key).unwrap();
    task.action = Action::PrSummarize;
    task.workdir = work.path().to_str().unwrap().into();
    let mut flight = config.flight[0].clone();
    flight.repos = vec!["example/widgets".into()];
    flight.matches.action = Action::PrSummarize;
    (flight, task, work, HeldQueue::open(&state).unwrap())
}

#[test]
fn summary_fetch() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(20));
    let (flight, mut task, work, _) = objects(&f);
    let got = fetch(&gh, &flight, &task.params, &work).unwrap();
    got.apply(&mut task);
    encode_task(&task).unwrap();
    assert_eq!(got.head_commit, HEAD);
    assert_eq!(
        fs::read_to_string(f.0.join("calls")).unwrap(),
        "pr\tview\t42\t--repo=example/widgets\t--json\tbaseRefOid,body,headRefOid,state,title\napi\t-H\tAccept: application/vnd.github.diff\trepos/example/widgets/compare/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb...aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\npr\tview\t42\t--repo=example/widgets\t--json\theadRefOid,state\n"
    );
    for n in 1..=3 {
        let text = fs::read_to_string(f.0.join(format!("env-{n}"))).unwrap();
        for name in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_HOST",
            "GH_REPO",
            "PAGER",
            "FLIGHT_TEST_UNLISTED",
        ] {
            assert!(
                !text
                    .lines()
                    .any(|line| line.split_once('=').unwrap().0 == name)
            );
        }
    }

    for (path, text) in [
        ("pr/title.txt", "Title"),
        ("pr/body.md", "Body"),
        ("pr/diff.patch", DIFF),
    ] {
        assert_eq!(fs::read_to_string(work.path().join(path)).unwrap(), text);
    }
}
#[test]
fn reply_modes_and_refusals() {
    for mode in [PostMode::Held, PostMode::Direct, PostMode::Command] {
        for bad in 0..7 {
            let f = Folder::new();
            let env = setup(&f);
            let source = |n: &str| env.get(n).cloned();
            let gh = Gh::new(&source, Duration::from_secs(20));
            let (mut flight, task, work, held) = objects(&f);
            flight.post = mode;
            let mut got = fetch(&gh, &flight, &task.params, &work).unwrap();
            let calls = fs::read(f.0.join("calls")).unwrap();
            let path = work.path().to_owned();
            let mut result: CommandResult = fixture("16-review-result.json");
            result.review = None;
            let mut key = RunKey::new("desk", 7).unwrap();
            match bad {
                1 => {
                    result.review = Some(Review {
                        body: "Review".into(),
                        comments: vec![],
                    })
                }
                2 => result.status = CommandOutcome::Refused,
                3 => result.status = CommandOutcome::Failed,
                4 => flight.matches.action = Action::PrReview,
                5 => key = RunKey::new("desk", 8).unwrap(),
                6 => got.repo = "other/widgets".into(),
                _ => {}
            }
            let reply = finish(&flight, &key, &got, &result, work, &held, 10);
            assert_eq!(fs::read(f.0.join("calls")).unwrap(), calls);
            if bad > 0 {
                assert_eq!(reply.unwrap_err().phrase(), "not a summary");
                assert!(!path.exists());
                continue;
            }
            let reply = reply.unwrap();
            assert_eq!(reply.link, None);
            assert_eq!(path.exists(), mode == PostMode::Held);
            if mode == PostMode::Held {
                assert_eq!(reply.status, Status::Held);
                assert_eq!(reply.summary, None);
                let item = held.get(&key).unwrap().unwrap();
                assert_eq!(item.action, Action::PrSummarize);
                assert_eq!(item.head_commit.as_deref(), Some(HEAD));
                assert_eq!(item.review, None);
                assert_eq!(item.summary, result.summary);
            } else {
                assert_eq!(reply.status, Status::Done);
                assert_eq!(reply.summary.as_deref(), Some(result.summary.as_str()));
            }
        }
    }
}
#[test]
fn held_reply_approval() {
    for (head, state, expected) in [
        (HEAD, "OPEN", 0),
        ("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "OPEN", 1),
        (HEAD, "CLOSED", 2),
    ] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(&source, Duration::from_secs(20));
        let (mut flight, task, work, held) = objects(&f);
        flight.post = PostMode::Held;
        let got = fetch(&gh, &flight, &task.params, &work).unwrap();
        let path = work.path().to_owned();
        let key = RunKey::new("desk", 7).unwrap();
        let mut result: CommandResult = fixture("16-review-result.json");
        result.review = None;
        finish(&flight, &key, &got, &result, work, &held, 10).unwrap();
        fs::write(f.0.join("calls"), "").unwrap();
        fs::write(
            f.0.join("head.json"),
            serde_json::json!({"headRefOid":head,"state":state}).to_string(),
        )
        .unwrap();
        match flight_core::held::approve(&gh, &held, &key, 11).unwrap() {
            flight_core::held::Approval::Posted(post) => {
                assert_eq!(expected, 0);
                assert_eq!(post.summary, Some(result.summary));
                assert_eq!(post.link, None);
                assert!(!path.exists());
                assert!(held.get(&key).unwrap().is_none());
            }
            flight_core::held::Approval::HeadMoved => assert_eq!(expected, 1),
            flight_core::held::Approval::Closed => assert_eq!(expected, 2),
            _ => panic!("unexpected approval"),
        }
        assert_eq!(
            fs::read_to_string(f.0.join("calls")).unwrap(),
            "pr\tview\t42\t--repo=example/widgets\t--json\theadRefOid,state\n"
        );
    }
}
