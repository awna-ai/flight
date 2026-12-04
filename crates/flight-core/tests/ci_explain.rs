use flight_core::{
    actions::ci_explain::*,
    contract::*,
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
    time::{SystemTime, UNIX_EPOCH},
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
first=$1
shift
for arg do printf '\t%s' "$arg" >> "$base/calls"; done
printf '\n' >> "$base/calls"
/usr/bin/env > "$base/env-$n"
case "$first/$1" in
pr/view) file=head; [ "$n" != 1 ] || file=view;;
pr/checks) file=checks;;
run/view) case "$*" in
*--json*) file=run-$2
[ -f "$base/$file.json" ] || printf '%s' '{{"headSha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}}' > "$base/$file.json";;
*) file=log-$2
if [ -n "$XDG_CACHE_HOME" ]; then
    mkdir -p "$XDG_CACHE_HOME/gh"
    printf 'download' > "$XDG_CACHE_HOME/gh/run-log-$2-1.zip"
    [ ! -f "$base/keep-cache" ] || chmod 500 "$XDG_CACHE_HOME/gh"
    (stat -c '%a' "$XDG_CACHE_HOME" 2>/dev/null || stat -f '%Lp' "$XDG_CACHE_HOME") > "$base/cache-mode"
fi;;
esac;;
esac
case "$file" in log-*) cat "$base/$file";; *) cat "$base/$file.json";; esac
[ ! -f "$base/exit-$file" ] || exit $(cat "$base/exit-$file")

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
    fs::write(f.0.join("checks.json"), "[]").unwrap();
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
    task.action = Action::CiExplain;
    task.workdir = work.path().to_str().unwrap().into();
    let mut flight = config.flight[0].clone();
    flight.repos = vec!["example/widgets".into()];
    flight.matches.action = Action::CiExplain;
    (flight, task, work, HeldQueue::open(&state).unwrap())
}

#[test]
fn run_links() {
    for (link, expected) in [
        (
            "https://github.com/example/widgets/actions/runs/123/job/4",
            Some(123),
        ),
        (
            "https://github.com/EXAMPLE/WIDGETS/actions/runs/123?x",
            Some(123),
        ),
        (
            "https://github.com/example/widgets/actions/runs/123#x",
            Some(123),
        ),
        (
            "https://github.com/example/widgets/actions/runs/123",
            Some(123),
        ),
        ("https://github.com/other/widgets/actions/runs/123", None),
        (
            "https://github.com.example/example/widgets/actions/runs/123",
            None,
        ),
        ("http://github.com/example/widgets/actions/runs/123", None),
        ("https://github.com/example/widgets/actions/runs/", None),
        ("https://github.com/example/widgets/actions/runs/+1", None),
        ("https://github.com/example/widgets/actions/runs/0", None),
        (
            "https://github.com/example/widgets/actions/runs/123abc",
            None,
        ),
        (
            "https://github.com/example/widgets/actions/runs/12345678901234567",
            None,
        ),
        (
            "https://github.com/example/widgets/actions/runs/9999999999999999",
            None,
        ),
    ] {
        assert_eq!(actions_run_id("example/widgets", link), expected, "{link}");
    }
}
fn check(bucket: &str, repo: &str, id: u64) -> serde_json::Value {
    serde_json::json!({"name":"check", "workflow":"build", "state":"COMPLETED", "bucket":bucket,
 "link":format!("https://github.com/{repo}/actions/runs/{id}/job/4")})
}
#[test]
fn fetch_checks_logs_argv_environment_apply() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (flight, mut task, work, _) = objects(&f);
    let checks = vec![
        check("pass", "example/widgets", 2),
        check("fail", "example/widgets", 1),
        check("fail", "example/widgets", 1),
        check("fail", "other/widgets", 3),
        serde_json::json!({"bucket":"fail","link":"https://example.test/status"}),
    ];
    fs::write(
        f.0.join("checks.json"),
        serde_json::to_vec(&checks).unwrap(),
    )
    .unwrap();
    fs::write(f.0.join("log-1"), "failed step\n").unwrap();
    let got = fetch(&gh, &flight, &task.params, &work).unwrap();
    assert_eq!(
        fs::read(work.path().join("ci/run-1.log")).unwrap(),
        b"failed step\n"
    );
    assert_eq!(got.head_commit, HEAD);
    got.apply(&mut task);
    encode_task(&task).unwrap();
    let calls = fs::read_to_string(f.0.join("calls")).unwrap();
    assert_eq!(
        calls,
        "pr\tview\t42\t--repo=example/widgets\t--json\theadRefOid,state\npr\tchecks\t42\t--repo=example/widgets\t--json\tbucket,link,name,state,workflow\nrun\tview\t1\t--repo=example/widgets\t--json\theadSha\nrun\tview\t1\t--repo=example/widgets\t--log-failed\npr\tview\t42\t--repo=example/widgets\t--json\theadRefOid,state\n"
    );
    let entries: serde_json::Value =
        serde_json::from_slice(&fs::read(work.path().join(CHECKS_FILE)).unwrap()).unwrap();
    for i in 0..4 {
        assert_eq!(entries[i]["bucket"], "fail");
    }
    assert_eq!(entries[0]["log"], "ci/run-1.log");
    assert_eq!(entries[1]["log"], "ci/run-1.log");
    for i in 2..5 {
        assert!(entries[i]["actions_run"].is_null());
        assert!(entries[i]["log"].is_null());
    }
    assert_eq!(
        fs::metadata(work.path().join("ci")).unwrap().mode() & 0o777,
        0o700
    );
    for item in &got.items {
        assert_eq!(item.trust, Trust::Untrusted);
        assert_eq!(
            fs::metadata(work.path().join(&item.path)).unwrap().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(got.items[0].written_by, "the pull request's checks");
    assert_eq!(got.items[1].written_by, "the pull request's CI run");
    assert!(!work.path().join(".cache").exists());
    assert_eq!(
        fs::read_to_string(f.0.join("cache-mode")).unwrap().trim(),
        "700"
    );
    let log_env = fs::read_to_string(f.0.join("env-4")).unwrap();
    assert!(
        log_env
            .lines()
            .any(|line| line == format!("XDG_CACHE_HOME={}", work.path().join(".cache").display()))
    );
    for n in 1..=5 {
        let text = fs::read_to_string(f.0.join(format!("env-{n}"))).unwrap();
        for name in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_HOST",
            "GH_REPO",
            "PAGER",
            "FLIGHT_TEST_UNLISTED",
        ] {
            assert!(!text.lines().any(|l| l.split_once('=').unwrap().0 == name));
        }
    }
}
#[test]
fn fetch_bounds_failures_and_head() {
    for case in 0..10 {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
        let (mut flight, task, work, _) = objects(&f);
        let mut checks = (1..=7)
            .map(|id| check("fail", "example/widgets", id))
            .collect::<Vec<_>>();
        for id in 1..=7 {
            fs::write(f.0.join(format!("log-{id}")), "failed\n").unwrap();
        }
        let expected = match case {
            1 => {
                fs::write(
                    f.0.join("log-1"),
                    format!("{}tail", "line\n".repeat(FETCHED_LOG_MAX_BYTES / 5 + 1)),
                )
                .unwrap();
                None
            }
            2 => {
                fs::write(f.0.join("exit-log-1"), "1").unwrap();
                None
            }
            3 => {
                fs::write(f.0.join("exit-checks"), "8").unwrap();
                None
            }
            4 => {
                fs::write(f.0.join("exit-checks"), "1").unwrap();
                Some("gh could not read the checks")
            }
            5 => Some("gh printed something unexpected"),
            6 => {
                fs::write(
                    f.0.join("view.json"),
                    serde_json::json!({"headRefOid":HEAD,"state":"CLOSED"}).to_string(),
                )
                .unwrap();
                Some("the pull request is not open")
            }
            7 => {
                fs::write(
                    f.0.join("head.json"),
                    serde_json::json!({"headRefOid":"b".repeat(40),"state":"OPEN"}).to_string(),
                )
                .unwrap();
                Some("the head moved during the fetch")
            }
            8 => {
                flight.repos.clear();
                Some("the repository is not in the flight")
            }
            9 => {
                for _ in 0..700 {
                    let mut c = check("pass", "example/widgets", 9);
                    c["name"] = "é".repeat(300).into();
                    c["workflow"] = "w".repeat(256).into();
                    checks.push(c);
                }
                None
            }
            _ => None,
        };
        fs::write(
            f.0.join("checks.json"),
            if case == 5 {
                b"{}".to_vec()
            } else {
                serde_json::to_vec(&checks).unwrap()
            },
        )
        .unwrap();
        let got = fetch(&gh, &flight, &task.params, &work);
        if let Some(expected) = expected {
            assert_eq!(got.err().unwrap().phrase(), expected);
            if case == 7 {
                assert!(!work.path().join(".cache").exists());
                assert!(
                    fs::read_to_string(f.0.join("env-4"))
                        .unwrap()
                        .contains("XDG_CACHE_HOME=")
                );
            }
            if case == 8 {
                assert!(!f.0.join("calls").exists());
            }
            if case == 6 {
                assert!(
                    !fs::read_to_string(f.0.join("calls"))
                        .unwrap()
                        .contains("checks")
                );
            }
            continue;
        }
        let got = got.unwrap();
        let calls = fs::read_to_string(f.0.join("calls")).unwrap();
        assert_eq!(
            calls
                .lines()
                .filter(|l| l.ends_with("--log-failed"))
                .count(),
            CI_LOGS_MAX
        );
        let bytes = fs::read(work.path().join(CHECKS_FILE)).unwrap();
        assert!(bytes.len() <= FETCHED_CHECKS_MAX_BYTES);
        let entries: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(entries[5]["actions_run"], 6);
        assert!(entries[5]["log"].is_null());
        if case == 1 {
            let item = &got.items[1];
            assert!(item.truncated, "path={} bytes={}", item.path, item.bytes);
            assert!(item.bytes <= FETCHED_LOG_MAX_BYTES);
            assert!(
                fs::read(work.path().join(&item.path))
                    .unwrap()
                    .ends_with(b"\n")
            );
        }
        if case == 2 {
            assert!(entries[0]["log"].is_null());
            assert!(!work.path().join("ci/run-1.log").exists());
        }
        if case == 9 {
            assert!(got.items[0].truncated);
            for i in 0..5 {
                assert!(!entries[i]["log"].is_null());
            }
            let name = entries[7]["name"].as_str().unwrap();
            assert_eq!(name.len(), 256);
            assert_eq!(name, "é".repeat(128));
        }
    }
}
#[test]
fn reply_modes_and_refusals() {
    for mode in [PostMode::Held, PostMode::Direct, PostMode::Command] {
        for bad in 0..7 {
            let f = Folder::new();
            let env = setup(&f);
            let source = |n: &str| env.get(n).cloned();
            let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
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
                assert_eq!(reply.unwrap_err().phrase(), "not an explanation");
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
                assert_eq!(item.action, Action::CiExplain);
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
fn run_head_must_match() {
    for (json, exit) in [
        (serde_json::json!({"headSha":"b".repeat(40)}), "0"),
        (serde_json::json!({"headSha":HEAD}), "1"),
        (serde_json::json!({"headSha":17}), "0"),
        (serde_json::json!([HEAD]), "0"),
        (serde_json::json!({}), "0"),
    ] {
        let f = Folder::new();
        let env = setup(&f);
        let source = |n: &str| env.get(n).cloned();
        let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
        let (flight, task, work, _) = objects(&f);
        fs::write(
            f.0.join("checks.json"),
            serde_json::to_vec(&vec![check("fail", "example/widgets", 1)]).unwrap(),
        )
        .unwrap();
        fs::write(f.0.join("run-1.json"), json.to_string()).unwrap();
        fs::write(f.0.join("exit-run-1"), exit).unwrap();
        fs::write(f.0.join("log-1"), "failed\n").unwrap();
        let got = fetch(&gh, &flight, &task.params, &work).unwrap();
        let calls = fs::read_to_string(f.0.join("calls")).unwrap();
        assert!(
            !calls.contains("--log-failed"),
            "a different or unreadable run head must skip its log"
        );
        let entries: serde_json::Value =
            serde_json::from_slice(&fs::read(work.path().join(CHECKS_FILE)).unwrap()).unwrap();
        assert_eq!(entries[0]["actions_run"], 1);
        assert!(entries[0]["log"].is_null());
        assert_eq!(got.items.len(), 1);
        assert!(!work.path().join(".cache").exists());
    }
}
#[test]
fn unusable_link_has_no_run() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (flight, task, work, _) = objects(&f);
    let mut c = check("fail", "example/widgets", 1);
    c["link"] = format!(
        "https://github.com/example/widgets/actions/runs/1/{}",
        "x".repeat(512)
    )
    .into();
    fs::write(
        f.0.join("checks.json"),
        serde_json::to_vec(&vec![c]).unwrap(),
    )
    .unwrap();
    fetch(&gh, &flight, &task.params, &work).unwrap();
    let entries: serde_json::Value =
        serde_json::from_slice(&fs::read(work.path().join(CHECKS_FILE)).unwrap()).unwrap();
    assert!(
        entries[0]["actions_run"].is_null(),
        "an unusable link must have no run"
    );
    assert!(entries[0]["log"].is_null());
    assert!(
        !fs::read_to_string(f.0.join("calls"))
            .unwrap()
            .contains("run\tview")
    );
    assert!(!work.path().join(".cache").exists());
}
#[test]
fn logged_entries_over_cap_keep_all_log_items() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (flight, task, work, _) = objects(&f);
    let mut checks = Vec::new();
    for id in 1..=5 {
        fs::write(f.0.join(format!("log-{id}")), "failed\n").unwrap();
        for _ in 0..100 {
            let mut c = check("fail", "example/widgets", id);
            c["name"] = "n".repeat(256).into();
            c["workflow"] = "w".repeat(256).into();
            checks.push(c);
        }
    }
    fs::write(
        f.0.join("checks.json"),
        serde_json::to_vec(&checks).unwrap(),
    )
    .unwrap();
    let got = fetch(&gh, &flight, &task.params, &work).expect("logged entries must be trimmed too");
    let bytes = fs::read(work.path().join(CHECKS_FILE)).unwrap();
    assert!(bytes.len() <= FETCHED_CHECKS_MAX_BYTES);
    assert!(got.items[0].truncated);
    assert_eq!(got.items.len(), CI_LOGS_MAX + 1);
    for id in 1..=5 {
        assert!(
            got.items
                .iter()
                .any(|item| item.path == format!("ci/run-{id}.log"))
        );
    }
}
#[test]
fn unlogged_entries_are_trimmed_before_logged_entries() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (flight, task, work, _) = objects(&f);
    let mut checks = vec![serde_json::json!({
        "name": "unlogged", "bucket": "fail", "link": "https://example.test/status"
    })];
    for id in 1..=5 {
        fs::write(f.0.join(format!("log-{id}")), "failed\n").unwrap();
        for index in 0..100 {
            let mut c = check("fail", "example/widgets", id);
            c["name"] = format!("{id}-{index:02}{}", "n".repeat(252)).into();
            c["workflow"] = "w".repeat(256).into();
            checks.push(c);
        }
    }
    fs::write(
        f.0.join("checks.json"),
        serde_json::to_vec(&checks).unwrap(),
    )
    .unwrap();
    let got = fetch(&gh, &flight, &task.params, &work).unwrap();
    let bytes = fs::read(work.path().join(CHECKS_FILE)).unwrap();
    let entries: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(got.items[0].truncated);
    assert!(bytes.len() <= FETCHED_CHECKS_MAX_BYTES);
    assert!(
        entries.iter().all(|entry| entry["name"] != "unlogged"),
        "the unlogged entry must be dropped before any logged entry"
    );
    for (entry, original) in entries.iter().zip(&checks[1..]) {
        assert_eq!(entry["name"], original["name"]);
        assert!(!entry["log"].is_null());
    }
    // Every logged entry that fits must survive, in its original order.
    assert!(entries.len() < checks.len() - 1);
    let mut next = entries.last().unwrap().clone();
    next["name"] = checks[entries.len() + 1]["name"].clone();
    assert!(bytes.len() + 1 + serde_json::to_vec(&next).unwrap().len() > FETCHED_CHECKS_MAX_BYTES);
}
#[test]
fn cache_removal_failure_refuses_fetch() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (flight, task, work, _) = objects(&f);
    fs::write(
        f.0.join("checks.json"),
        serde_json::to_vec(&vec![check("fail", "example/widgets", 1)]).unwrap(),
    )
    .unwrap();
    fs::write(f.0.join("log-1"), "failed\n").unwrap();
    fs::write(f.0.join("keep-cache"), "").unwrap();
    let got = fetch(&gh, &flight, &task.params, &work);
    let cache = work.path().join(".cache/gh");
    let survived = cache.join("run-log-1-1.zip").is_file();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(survived, "the cache must resist removal");
    assert_eq!(
        got.err().map(|error| error.phrase()),
        Some("the fetch could not be stored")
    );
    assert!(
        !fs::read_to_string(f.0.join("calls"))
            .unwrap()
            .lines()
            .last()
            .unwrap()
            .starts_with("pr\tview")
    );
    assert!(!work.path().join("ci").exists());
}
#[test]
fn held_explanation_approval_reads_only_head() {
    let f = Folder::new();
    let env = setup(&f);
    let source = |n: &str| env.get(n).cloned();
    let gh = Gh::new(&source, flight_core::gh::GH_TIME_LIMIT);
    let (mut flight, task, work, held) = objects(&f);
    flight.post = PostMode::Held;
    let got = fetch(&gh, &flight, &task.params, &work).unwrap();
    let key = RunKey::new("desk", 7).unwrap();
    let path = work.path().to_owned();
    let mut result: CommandResult = fixture("16-review-result.json");
    result.review = None;
    finish(&flight, &key, &got, &result, work, &held, 10).unwrap();
    fs::write(f.0.join("calls"), "").unwrap();
    let flight_core::held::Approval::Posted(post) =
        flight_core::held::approve(&gh, &held, &key, 11).unwrap()
    else {
        panic!("expected posted reply")
    };
    assert_eq!(post.summary, Some(result.summary));
    assert_eq!(post.link, None);
    assert!(!path.exists());
    assert!(held.get(&key).unwrap().is_none());
    assert_eq!(
        fs::read_to_string(f.0.join("calls")).unwrap(),
        "pr\tview\t42\t--repo=example/widgets\t--json\theadRefOid,state\n"
    );
}
