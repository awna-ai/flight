use flight_core::{
    actions::pr_review::*,
    contract::*,
    diff::DiffLines,
    gh::Gh,
    held::HeldQueue,
    run::{RunKey, StateDir, Workdir},
};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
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
    task.workdir = work.path().to_str().unwrap().into();
    let mut flight = config.flight[0].clone();
    flight.repos = vec!["example/widgets".into()];
    flight.matches.action = Action::PrReview;
    (flight, task, work, HeldQueue::open(&state).unwrap())
}
#[test]
fn fetch_files_argv_environment_and_apply() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(20));
    let (flight, mut task, work, _) = objects(&f);
    let got = fetch(&gh, &flight, &task.params, &work).unwrap();
    assert_eq!(got.head_commit, HEAD);
    assert_eq!(got.repo, "example/widgets");
    assert_eq!(got.pr, 42);
    got.apply(&mut task);
    encode_task(&task).unwrap();
    assert_eq!(
        fs::read_to_string(f.0.join("calls")).unwrap(),
        "pr\tview\t42\t--repo=example/widgets\t--json\tbaseRefOid,body,headRefOid,state,title\napi\t-H\tAccept: application/vnd.github.diff\trepos/example/widgets/compare/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb...aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\npr\tview\t42\t--repo=example/widgets\t--json\theadRefOid,state\n"
    );
    assert_eq!(
        fs::metadata(work.path().join("pr")).unwrap().mode() & 0o777,
        0o700
    );
    for (i, (path, bytes)) in [
        (TITLE_FILE, b"Title".as_slice()),
        (BODY_FILE, b"Body"),
        (DIFF_FILE, DIFF.as_bytes()),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(fs::read(work.path().join(path)).unwrap(), bytes);
        assert_eq!(
            fs::metadata(work.path().join(path)).unwrap().mode() & 0o777,
            0o600
        );
        assert_eq!(got.items[i].bytes, bytes.len());
        assert_eq!(got.items[i].path, path);
        assert_eq!(
            got.items[i].what,
            [
                FetchedKind::PrTitle,
                FetchedKind::PrBody,
                FetchedKind::PrDiff
            ][i]
        );
        assert_eq!(got.items[i].written_by, "the pull request's author");
        assert!(!got.items[i].truncated);
        assert_eq!(got.items[i].trust, Trust::Untrusted);
    }
    for n in 1..=3 {
        let text = fs::read_to_string(f.0.join(format!("env-{n}"))).unwrap();
        let names: std::collections::HashSet<_> =
            text.lines().map(|l| l.split_once('=').unwrap().0).collect();
        let expected: std::collections::HashSet<_> = [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "GH_CONFIG_DIR",
            "GH_PROMPT_DISABLED",
            "GH_PAGER",
            "NO_COLOR",
            "GH_NO_UPDATE_NOTIFIER",
        ]
        .into_iter()
        .collect();
        let actual: std::collections::HashSet<_> = names
            .iter()
            .copied()
            .filter(|name| !["PWD", "OLDPWD", "SHLVL", "_"].contains(name))
            .collect();
        assert_eq!(actual, expected);
    }
}
#[test]
fn fetch_rejects_before_running_and_pins_head() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(20));
    let (mut flight, task, work, _) = objects(&f);
    flight.repos.clear();
    assert_eq!(
        fetch(&gh, &flight, &task.params, &work)
            .err()
            .unwrap()
            .phrase(),
        "the repository is not in the flight"
    );
    assert!(!f.0.join("calls").exists());
    flight.repos = vec!["EXAMPLE/WIDGETS".into()];
    fs::write(
        f.0.join("head.json"),
        serde_json::json!({"headRefOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","state":"OPEN"})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        fetch(&gh, &flight, &task.params, &work)
            .err()
            .unwrap()
            .phrase(),
        "the head moved during the fetch"
    );
}
#[test]
fn checking_moves_comments_and_cuts_body() {
    let review = Review {
        body: "Body".into(),
        comments: vec![
            LineComment {
                path: "src/lib.rs".into(),
                line: 1,
                side: Side::Right,
                body: "kept".into(),
            },
            LineComment {
                path: "src/lib.rs".into(),
                line: 2,
                side: Side::Left,
                body: "outside".into(),
            },
        ],
    };
    let diff = DiffLines::parse(DIFF.as_bytes());
    let got = check_review(&review, &diff, "summary");
    assert_eq!(got.comments, review.comments[..1]);
    assert_eq!(
        got.body,
        "Body\n\nComments on lines outside the diff:\n\n- src/lib.rs, line 2 (left side): outside"
    );
    assert_eq!(
        check_review(
            &Review {
                body: String::new(),
                comments: vec![]
            },
            &diff,
            "summary"
        )
        .body,
        "summary"
    );
    let got = check_review(
        &Review {
            body: "é".repeat(REVIEW_BODY_MAX_BYTES),
            comments: vec![],
        },
        &diff,
        "summary",
    );
    assert!(got.body.ends_with(REVIEW_CUT_MARK));
    assert!(got.body.len() <= REVIEW_BODY_MAX_BYTES);
}
#[test]
fn post_uses_stdin_comment_and_link() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(20));
    let review = Review {
        body: "body marker".into(),
        comments: vec![LineComment {
            path: "src/lib.rs".into(),
            line: 1,
            side: Side::Right,
            body: "comment marker".into(),
        }],
    };
    assert!(
        post_review(&gh, "example/widgets", 42, HEAD, &review)
            .unwrap()
            .is_some()
    );
    let args = fs::read_to_string(f.0.join("calls")).unwrap();
    assert_eq!(
        args,
        "api\t--method\tPOST\t-H\tAccept: application/vnd.github+json\trepos/example/widgets/pulls/42/reviews\t--input\t-\n"
    );
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(f.0.join("stdin-1")).unwrap()).unwrap();
    assert_eq!(value["event"], "COMMENT");
    assert_eq!(value["commit_id"], HEAD);
    assert_eq!(value["comments"][0]["body"], "comment marker");
    assert!(!args.contains("marker"));
    fs::write(
        f.0.join("api.json"),
        r#"{"html_url":"http://example.test"}"#,
    )
    .unwrap();
    assert_eq!(
        post_review(&gh, "example/widgets", 42, HEAD, &review).unwrap(),
        None
    );
    fs::write(f.0.join("exit-api"), "1").unwrap();
    assert_eq!(
        post_review(&gh, "example/widgets", 42, HEAD, &review)
            .unwrap_err()
            .phrase(),
        "the review was not posted"
    );
}
#[test]
fn post_modes_clean_or_hold_work() {
    for mode in [PostMode::Direct, PostMode::Held, PostMode::Command] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(&source, Duration::from_secs(20));
        let (mut flight, _task, work, held) = objects(&f);
        flight.post = mode;
        let path = work.path().to_owned();
        let fetched = Fetched {
            repo: "example/widgets".into(),
            pr: 42,
            head_commit: HEAD.into(),
            items: vec![],
            diff: DiffLines::parse(DIFF.as_bytes()),
        };
        let result: CommandResult = fixture("16-review-result.json");
        let key = RunKey::new("desk", 7).unwrap();
        let reply = finish(&gh, &flight, &key, &fetched, &result, work, &held, 10).unwrap();
        encode_post(&Post::Result(reply.clone())).unwrap();
        assert_eq!(path.exists(), mode == PostMode::Held);
        assert_eq!(held.get(&key).unwrap().is_some(), mode == PostMode::Held);
        assert_eq!(f.0.join("calls").exists(), mode == PostMode::Direct);
        assert_eq!(
            reply.status,
            if mode == PostMode::Held {
                Status::Held
            } else {
                Status::Done
            }
        );
    }
}
#[test]
fn fetch_failures_and_time_limit() {
    for (file, content, expected) in [
        ("exit-view", "1", "gh could not read the pull request"),
        ("exit-diff", "1", "gh could not read the diff"),
        ("exit-head", "1", "gh could not read the pull request"),
        ("view.json", "not json", "gh printed something unexpected"),
        (
            "view.json",
            r#"{"title":"x","body":"","headRefOid":"a","state":"OPEN"}"#,
            "gh printed something unexpected",
        ),
        (
            "view.json",
            r#"{"baseRefOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","title":"x","body":"","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","state":"CLOSED"}"#,
            "the pull request is not open",
        ),
        (
            "head.json",
            r#"{"headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","state":"MERGED"}"#,
            "the head moved during the fetch",
        ),
        (
            "view.json",
            r#"{"baseRefOid":"short","title":"x","body":"","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","state":"OPEN"}"#,
            "gh printed something unexpected",
        ),
        ("sleep-view", "", "gh could not read the pull request"),
    ] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(
            &source,
            if file.starts_with("sleep-") {
                Duration::from_millis(300)
            } else {
                Duration::from_secs(20)
            },
        );
        let (flight, task, work, _) = objects(&f);
        fs::write(f.0.join(file), content).unwrap();
        assert_eq!(
            fetch(&gh, &flight, &task.params, &work)
                .err()
                .unwrap()
                .phrase(),
            expected
        );
        assert!(!work.path().join("pr").exists());
    }
}
#[test]
fn fetched_bounds_cut_utf8_and_diff_lines() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (flight, task, work, _) = objects(&f);
    let title = format!("{}é", "x".repeat(FETCHED_TITLE_MAX_BYTES - 1));
    let body = format!("{}é", "x".repeat(FETCHED_BODY_MAX_BYTES - 1));
    fs::write(
        f.0.join("view.json"),
        serde_json::json!({"title":title,"body":body,"baseRefOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","headRefOid":HEAD,"state":"OPEN"}).to_string(),
    )
    .unwrap();
    fs::write(
        f.0.join("diff.patch"),
        format!("{}tail", "+x\n".repeat(FETCHED_DIFF_MAX_BYTES / 3 + 1)),
    )
    .unwrap();
    let got = fetch(&gh, &flight, &task.params, &work).unwrap();
    for (item, max) in got.items.iter().zip([
        FETCHED_TITLE_MAX_BYTES,
        FETCHED_BODY_MAX_BYTES,
        FETCHED_DIFF_MAX_BYTES,
    ]) {
        assert!(item.truncated);
        assert!(item.bytes <= max);
    }
    assert_eq!(
        fs::read(work.path().join(TITLE_FILE)).unwrap().len(),
        FETCHED_TITLE_MAX_BYTES - 1
    );
    assert_eq!(
        fs::read(work.path().join(BODY_FILE)).unwrap().len(),
        FETCHED_BODY_MAX_BYTES - 1
    );
    assert!(
        fs::read(work.path().join(DIFF_FILE))
            .unwrap()
            .ends_with(b"\n")
    );
}
#[test]
fn post_response_and_stop_failures() {
    for (file, content, success) in [
        ("api.json", "{}", true),
        ("api.json", "not json", true),
        ("sleep-api", "", false),
    ] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(
            &source,
            if file.starts_with("sleep-") {
                Duration::from_millis(300)
            } else {
                Duration::from_secs(20)
            },
        );
        fs::write(f.0.join(file), content).unwrap();
        let result = post_review(
            &gh,
            "example/widgets",
            42,
            HEAD,
            &Review {
                body: "review".into(),
                comments: vec![],
            },
        );
        if success {
            assert_eq!(result.unwrap(), None);
        } else {
            assert_eq!(result.unwrap_err().phrase(), "the review was not posted");
        }
    }
}
#[test]
fn not_a_review_removes_work_and_default_mode_is_held() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(20));
    let (flight, _task, work, held) = objects(&f);
    let path = work.path().to_owned();
    let fetched = Fetched {
        repo: "example/widgets".into(),
        pr: 42,
        head_commit: HEAD.into(),
        items: vec![],
        diff: DiffLines::parse(b""),
    };
    let result = CommandResult {
        version: 1,
        status: CommandOutcome::Failed,
        summary: String::new(),
        review: None,
    };
    assert_eq!(
        finish(
            &gh,
            &flight,
            &RunKey::new("desk", 7).unwrap(),
            &fetched,
            &result,
            work,
            &held,
            0
        )
        .unwrap_err()
        .phrase(),
        "not a review"
    );
    assert!(!path.exists());
    assert!(!f.0.join("calls").exists());
    let config=flight_core::config::parse_config(b"member = 'alex'\n[[room]]\nid = 'desk'\n[[flight]]\nname = 'review'\ncommand = ['/bin/true']\nrepos = ['example/widgets']\n[flight.match]\naction = 'pr.review'\nroom = 'desk'\nfrom = [{host = 'desk', name = 'sam'}]\n");
    assert_eq!(config.unwrap().flight[0].post, PostMode::Held);
}
#[test]
fn comment_order_and_empty_body_moved_format() {
    let kept = LineComment {
        path: "src/lib.rs".into(),
        line: 1,
        side: Side::Right,
        body: "first".into(),
    };
    let mut second = kept.clone();
    second.body = "second".into();
    second.side = Side::Left;
    let mut outside = kept.clone();
    outside.line = 99;
    outside.body = "outside".into();
    let mut later = outside.clone();
    later.body = "later".into();
    later.side = Side::Left;
    let review = Review {
        body: String::new(),
        comments: vec![kept.clone(), outside, second.clone(), later],
    };
    let checked = check_review(&review, &DiffLines::parse(DIFF.as_bytes()), "summary");
    assert_eq!(checked.comments, vec![kept, second]);
    assert_eq!(
        checked.body,
        "Comments on lines outside the diff:\n\n- src/lib.rs, line 99 (right side): outside\n- src/lib.rs, line 99 (left side): later"
    );
}
#[test]
fn default_decoded_config_holds_and_direct_failure_cleans_work() {
    for direct in [false, true] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(&source, Duration::from_secs(20));
        let (_, _task, work, held) = objects(&f);
        let path = work.path().to_owned();
        let config=flight_core::config::parse_config(b"member = 'alex'\n[[room]]\nid = 'desk'\n[[flight]]\nname = 'review'\ncommand = ['/bin/true']\nrepos = ['example/widgets']\n[flight.match]\naction = 'pr.review'\nroom = 'desk'\nfrom = [{host = 'desk', name = 'sam'}]\n").unwrap();
        let mut flight = config.flight[0].clone();
        if direct {
            flight.post = PostMode::Direct;
            fs::write(f.0.join("exit-api"), "1").unwrap();
        }
        let fetched = Fetched {
            repo: "example/widgets".into(),
            pr: 42,
            head_commit: HEAD.into(),
            items: vec![],
            diff: DiffLines::parse(DIFF.as_bytes()),
        };
        let result: CommandResult = fixture("16-review-result.json");
        let key = RunKey::new("desk", 7).unwrap();
        let reply = finish(&gh, &flight, &key, &fetched, &result, work, &held, 100);
        if direct {
            assert_eq!(reply.unwrap_err().phrase(), "the review was not posted");
            assert!(!path.exists());
            assert!(held.get(&key).unwrap().is_none());
        } else {
            let reply = reply.unwrap();
            assert_eq!(reply.status, Status::Held);
            encode_post(&Post::Result(reply)).unwrap();
            assert!(path.exists());
            assert!(held.get(&key).unwrap().is_some());
            assert!(!f.0.join("calls").exists());
        }
    }
}
#[test]
fn oversized_post_response_is_a_failed_post() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    fs::write(
        f.0.join("api.json"),
        vec![b'x'; flight_core::gh::GH_JSON_MAX_BYTES + 1],
    )
    .unwrap();
    assert_eq!(
        post_review(
            &gh,
            "example/widgets",
            42,
            HEAD,
            &Review {
                body: "review".into(),
                comments: vec![]
            }
        )
        .unwrap_err()
        .phrase(),
        "the review was not posted"
    );
}

#[test]
fn finish_rejects_mismatched_key_repo_and_invalid_result() {
    for case in ["key", "repo", "result"] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(&source, Duration::from_secs(2));
        let (mut flight, _task, work, held) = objects(&f);
        flight.post = PostMode::Direct;
        let path = work.path().to_owned();
        let fetched = Fetched {
            repo: "example/widgets".into(),
            pr: 42,
            head_commit: HEAD.into(),
            items: vec![],
            diff: DiffLines::parse(DIFF.as_bytes()),
        };
        let mut result: CommandResult = fixture("16-review-result.json");
        let key = RunKey::new("desk", if case == "key" { 8 } else { 7 }).unwrap();
        if case == "repo" {
            flight.repos.clear();
        }
        if case == "result" {
            result.summary.clear();
        }
        let reply = finish(&gh, &flight, &key, &fetched, &result, work, &held, 100);
        assert_eq!(reply.unwrap_err().phrase(), "not a review", "{case}");
        assert!(!path.exists());
        assert!(!f.0.join("calls").exists());
    }
}

#[test]
fn successful_direct_post_ignores_missing_work() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(2));
    let (mut flight, _task, work, held) = objects(&f);
    flight.post = PostMode::Direct;
    let script_path = f.0.join("bin/gh");
    let script = fs::read_to_string(&script_path).unwrap().replace(
        "*) file=api; cat",
        &format!("*) rm -rf '{}'; file=api; cat", work.path().display()),
    );
    fs::write(script_path, script).unwrap();
    let fetched = Fetched {
        repo: "example/widgets".into(),
        pr: 42,
        head_commit: HEAD.into(),
        items: vec![],
        diff: DiffLines::parse(DIFF.as_bytes()),
    };
    let result = fixture("16-review-result.json");
    let post = finish(
        &gh,
        &flight,
        &RunKey::new("desk", 7).unwrap(),
        &fetched,
        &result,
        work,
        &held,
        100,
    )
    .unwrap();
    assert_eq!(post.status, Status::Done);
    assert!(post.link.is_some());
}

#[test]
fn failed_hold_removes_work() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, Duration::from_secs(2));
    let (mut flight, _task, work, held) = objects(&f);
    flight.post = PostMode::Held;
    let path = work.path().to_owned();
    let key = RunKey::new("desk", 7).unwrap();
    fs::write(
        f.0.join("state/held")
            .join(format!("{}.json", key.file_stem())),
        b"occupied",
    )
    .unwrap();
    let fetched = Fetched {
        repo: "example/widgets".into(),
        pr: 42,
        head_commit: HEAD.into(),
        items: vec![],
        diff: DiffLines::parse(DIFF.as_bytes()),
    };
    let result = fixture("16-review-result.json");
    assert_eq!(
        finish(&gh, &flight, &key, &fetched, &result, work, &held, 100)
            .unwrap_err()
            .phrase(),
        "the result is already held"
    );
    assert!(!path.exists());
}

#[test]
fn invalid_post_arguments_have_post_error() {
    let gh = Gh::new(&|_| None, Duration::ZERO);
    assert_eq!(
        post_review(
            &gh,
            "bad",
            42,
            HEAD,
            &Review {
                body: "review".into(),
                comments: vec![]
            }
        )
        .unwrap_err()
        .phrase(),
        "the review was not posted"
    );
}
