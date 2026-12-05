use flight::serve::{self, Options};
use flight_core::{
    config::{self, Platform},
    contract::{self, Action, ClaimPost, Params, Post, RequestPost, Status},
    record::Records,
    run::{RunKey, StateDir, Workdir},
};
use radio_client::{Member, Message, Request, Response};
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
const POLL: Duration = Duration::from_millis(40);
const WAIT: Duration = Duration::from_secs(10);

fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}
fn wait_until(mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    loop {
        if predicate() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}
fn me() -> Member {
    Member {
        kind: "flight".into(),
        name: "alex".into(),
    }
}
fn requester() -> Member {
    Member {
        kind: "helper".into(),
        name: "sam".into(),
    }
}
fn request(to: &str, repo: &str) -> Post {
    Post::Request(RequestPost {
        to: to.into(),
        action: Action::PrReview,
        params: Params {
            repo: repo.into(),
            pr: 42,
        },
        note: Some("Please review.".into()),
    })
}

struct Process(Child);
impl Process {
    fn output(mut self) -> std::process::Output {
        assert!(
            wait_until(|| self.0.try_wait().unwrap().is_some()),
            "child did not exit"
        );
        self.collect()
    }
    fn stop(&mut self) -> std::process::Output {
        // SAFETY: this child id belongs to the unreaped child held here.
        unsafe {
            libc::kill(self.0.id() as i32, libc::SIGTERM);
        }
        assert!(
            wait_until(|| self.0.try_wait().unwrap().is_some()),
            "child did not stop"
        );
        self.collect()
    }
    fn collect(&mut self) -> std::process::Output {
        let stdout = self.0.stdout.take();
        let stderr = self.0.stderr.take();
        let mut out = Vec::new();
        let mut err = Vec::new();
        use std::io::Read;
        if let Some(mut pipe) = stdout {
            pipe.read_to_end(&mut out).unwrap();
        }
        if let Some(mut pipe) = stderr {
            pipe.read_to_end(&mut err).unwrap();
        }
        std::process::Output {
            status: self.0.wait().unwrap(),
            stdout: out,
            stderr: err,
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            // SAFETY: the child remains unreaped and owned by this handle.
            unsafe {
                libc::kill(self.0.id() as i32, libc::SIGTERM);
            }
            let deadline = Instant::now() + WAIT;
            while self.0.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(20));
            }
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
            }
        }
        let _ = self.0.wait();
    }
}

struct Home {
    path: PathBuf,
    radio: Option<Process>,
}
impl Home {
    fn new(start_radio: bool) -> Self {
        let path = PathBuf::from(format!(
            "/tmp/fl-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        mode(&path, 0o700);
        let mut home = Self { path, radio: None };
        fs::create_dir_all(home.path.join(".local/state")).unwrap();
        if start_radio {
            let binary = std::env::var_os("FLIGHT_TEST_RADIO")
                .expect("set FLIGHT_TEST_RADIO to a radio binary (scripts/ci-local.sh builds one)");
            home.radio = Some(Process(
                Command::new(binary)
                    .args(["serve", "--name", "desk"])
                    .env("HOME", &home.path)
                    .env_remove("XDG_STATE_HOME")
                    .env_remove("XDG_CONFIG_HOME")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            ));
            assert!(
                wait_until(|| radio_client::request(&home.socket(), &Request::Hello {})
                    .is_ok_and(|r| r.ok)),
                "Radio did not start"
            );
            home.register(vec![requester()]);
        }
        home
    }
    fn socket(&self) -> PathBuf {
        radio_client::socket_path(&self.path)
    }
    fn call(&self, req: Request) -> Response {
        let response = radio_client::request(&self.socket(), &req).expect("Radio did not answer");
        assert!(response.ok, "Radio refused a test request");
        response
    }
    fn register(&self, members: Vec<Member>) {
        self.call(Request::Register {
            app: "tester".into(),
            app_version: "1".into(),
            members,
        });
    }
    fn post(&self, author: Member, post: Post) -> u64 {
        let body = contract::encode_post(&post).unwrap();
        self.call(Request::Post {
            room: "desk".into(),
            author,
            body,
        })
        .seq
        .unwrap()
    }
    fn messages(&self) -> Vec<Message> {
        self.call(Request::Read {
            room: "desk".into(),
            since: Some(0),
            limit: Some(500),
        })
        .messages
        .unwrap()
    }
    fn posts(&self, seq: u64) -> Vec<Post> {
        self.messages()
            .into_iter()
            .filter(|m| m.author == me())
            .filter_map(|m| contract::decode_post(&m.body).ok().flatten())
            .filter(|post| match post {
                Post::Claim(p) => p.request == seq,
                Post::Result(p) => p.request == seq,
                _ => false,
            })
            .collect()
    }
    fn has_status(&self, seq: u64, status: Status) -> bool {
        self.posts(seq)
            .iter()
            .any(|p| matches!(p, Post::Result(p) if p.status == status))
    }
    fn setup(&self, index: usize, binary: bool, per_day: u32) -> Options {
        self.setup_action(index, binary, per_day, "pr.review")
    }
    fn setup_action(&self, index: usize, binary: bool, per_day: u32, action: &str) -> Options {
        let (config_dir, state_dir) = if binary {
            (
                config::config_dir_for(Platform::current(), Some(self.path.as_os_str()), None)
                    .unwrap(),
                self.path.join(".local/state/flight"),
            )
        } else {
            (
                self.path.join(format!("c{index}")),
                self.path.join(format!("s{index}")),
            )
        };
        fs::create_dir_all(&config_dir).unwrap();
        mode(&config_dir, 0o700);
        fs::create_dir_all(&state_dir).unwrap();
        mode(&state_dir, 0o700);
        let bin = self.path.join("bin");
        fs::create_dir_all(&bin).unwrap();
        mode(&bin, 0o700);
        let count = self.path.join("count");
        let runner = self.path.join(format!("run{index}"));
        let capture = self.path.join(format!("cursor-at-run{index}"));
        let result = if action == "pr.review" {
            r#"{"version":1,"status":"done","summary":"Reviewed.","review":{"body":"Looks good.","comments":[]}}"#
        } else {
            r#"{"version":1,"status":"done","summary":"Completed."}"#
        };
        fs::write(
            &runner,
            format!(
                r#"#!/bin/sh
/bin/cp '{}' '{}'
printf 'run\n' >> '{}'
printf '%s\n' '{result}' > result.json
/bin/cat result.json
"#,
                state_dir.join("cursors.json").display(),
                capture.display(),
                count.display()
            ),
        )
        .unwrap();
        mode(&runner, 0o700);
        let gh = bin.join("gh");
        fs::write(&gh, r#"#!/bin/sh
case "$1" in
pr) if [ "$2" = checks ]; then printf '[]\n'; exit 0; fi; printf '%s\n' '{"baseRefOid":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","headRefOid":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","state":"OPEN","title":"Title","body":"Body"}';;
api) case "$2" in
-H) printf '%s\n' 'diff --git a/src/lib.rs b/src/lib.rs' '--- a/src/lib.rs' '+++ b/src/lib.rs' '@@ -1 +1 @@' '-old' '+new';;
*) /bin/cat > /dev/null; printf '%s\n' '{"html_url":"https://github.com/example/widgets/pull/42#review"}';;
esac;;
*) exit 1;;
esac
"#).unwrap();
        mode(&gh, 0o700);
        let text = format!(
            r#"member = "alex"
[[room]]
id = "desk"
[[flight]]
name = "review"
command = ["{}"]
repos = ["example/widgets"]
match = {{ action = "{action}", room = "desk", from = [{{host = "desk", name = "sam"}}] }}
limits = {{ per_day = {per_day} }}
"#,
            runner.display()
        );
        let file = config_dir.join("flights.toml");
        fs::write(&file, text).unwrap();
        mode(&file, 0o600);
        let path = OsString::from(format!("{}:/usr/bin:/bin", bin.display()));
        let home = self.path.clone();
        Options {
            config_dir,
            state_dir,
            radio_socket: self.socket(),
            poll: POLL,
            env: Arc::new(move |name| match name {
                "PATH" => Some(path.clone()),
                "HOME" => Some(home.as_os_str().to_owned()),
                _ => None,
            }),
        }
    }
    fn binary(&self) -> Process {
        let path = format!("{}:/usr/bin:/bin", self.path.join("bin").display());
        Process(
            Command::new(env!("CARGO_BIN_EXE_flight"))
                .arg("serve")
                .env_clear()
                .env("HOME", &self.path)
                .env("PATH", path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    fn count(&self) -> usize {
        fs::read_to_string(self.path.join("count"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        self.radio.take();
        let _ = fs::remove_dir_all(&self.path);
    }
}
struct Companion {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<(), &'static str>>>,
}
impl Companion {
    fn start(options: Options) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let signal = stop.clone();
        let worker = thread::spawn(move || serve::serve(&options, &signal).map_err(|e| e.phrase()));
        Self {
            stop,
            worker: Some(worker),
        }
    }
    fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        assert_eq!(self.worker.take().unwrap().join().unwrap(), Ok(()));
    }
}
impl Drop for Companion {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
fn ready(path: &Path) {
    assert!(
        wait_until(|| path.join("cursors.json").is_file()),
        "serve did not save its initial cursor"
    );
}
fn cursor(path: &Path) -> u64 {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    value["rooms"]["desk"].as_u64().unwrap()
}

#[test]
fn usage() {
    for args in [
        vec![],
        vec!["serve", "extra"],
        vec!["other"],
        vec!["runs", "--limit", "0"],
        vec!["approve", "desk", "0"],
        vec!["held", "desk"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_flight"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(out.stderr, format!("{}\n", flight::cli::USAGE).as_bytes());
        assert!(out.stdout.is_empty());
    }
}
#[test]
fn radio_not_running() {
    let home = Home::new(false);
    let options = home.setup(0, true, 10);
    assert_eq!(
        serve::serve(&options, &AtomicBool::new(false))
            .unwrap_err()
            .phrase(),
        "Radio is not running"
    );
    let output = home.binary().output();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stderr, b"flight: Radio is not running\n");
}
#[test]
fn two_companions_answer_once() {
    let home = Home::new(true);
    let a = home.setup(0, false, 10);
    let b = home.setup(1, false, 10);
    let a_state = a.state_dir.clone();
    let b_state = b.state_dir.clone();
    let one = Companion::start(a);
    let two = Companion::start(b);
    ready(&a_state);
    ready(&b_state);
    let seq = home.post(requester(), request("alex", "example/widgets"));
    assert!(
        wait_until(|| home.has_status(seq, Status::Held)),
        "request did not finish held"
    );
    assert!(
        wait_until(|| home
            .posts(seq)
            .iter()
            .filter(|p| matches!(p, Post::Claim(_)))
            .count()
            == 2),
        "both companions did not claim"
    );
    one.stop();
    two.stop();
    let posts = home.posts(seq);
    assert_eq!(
        posts.iter().filter(|p| matches!(p, Post::Claim(_))).count(),
        2
    );
    assert_eq!(
        posts
            .iter()
            .filter(|p| matches!(p, Post::Result(p) if p.status == Status::Taken))
            .count(),
        1
    );
    assert_eq!(
        posts
            .iter()
            .filter(|p| matches!(p, Post::Result(p) if p.status != Status::Taken))
            .count(),
        1
    );
    assert_eq!(home.count(), 1);
}
#[test]
fn lowest_claim_wins() {
    let home = Home::new(true);
    home.register(vec![requester(), me()]);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let seq = home.post(requester(), request("alex", "example/widgets"));
    home.post(me(), Post::Claim(ClaimPost { request: seq }));
    fs::write(
        state.join("cursors.json"),
        br#"{"version":1,"rooms":{"desk":0}}"#,
    )
    .unwrap();
    mode(&state.join("cursors.json"), 0o600);
    let companion = Companion::start(options);
    ready(&state);
    assert!(
        wait_until(|| home
            .posts(seq)
            .iter()
            .filter(|p| matches!(p, Post::Claim(_)))
            .count()
            == 2),
        "companion did not make its later claim"
    );
    thread::sleep(POLL * 3);
    companion.stop();
    assert_eq!(home.count(), 0);
    assert!(home.posts(seq).iter().all(|p| matches!(p, Post::Claim(_))));
}
#[test]
fn second_serve_on_one_home_is_refused() {
    let home = Home::new(true);
    let options = home.setup(0, true, 10);
    let mut one = home.binary();
    ready(&options.state_dir);
    let out = home.binary().output();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stderr, b"flight: another serve is running\n");
    assert!(one.stop().status.success());
}
#[test]
fn restart_does_not_repeat_request() {
    let home = Home::new(true);
    let options = home.setup(0, true, 10);
    let mut one = home.binary();
    ready(&options.state_dir);
    let seq = home.post(requester(), request("alex", "example/widgets"));
    assert!(
        wait_until(|| home.has_status(seq, Status::Held)),
        "request did not finish held"
    );
    assert!(one.stop().status.success());
    let before = home.messages();
    let mut two = home.binary();
    thread::sleep(Duration::from_millis(6_300));
    assert!(two.stop().status.success());
    assert_eq!(home.count(), 1);
    assert_eq!(home.messages(), before);
}
#[test]
fn record_prevents_replay_even_with_older_cursor() {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&state);
    let seq = home.post(requester(), request("alex", "example/widgets"));
    assert!(
        wait_until(|| home.has_status(seq, Status::Held)),
        "request did not finish held"
    );
    companion.stop();
    let before = home.messages();
    fs::write(
        state.join("cursors.json"),
        br#"{"version":1,"rooms":{"desk":0}}"#,
    )
    .unwrap();
    mode(&state.join("cursors.json"), 0o600);
    let options = home.setup(0, false, 10);
    let companion = Companion::start(options);
    assert!(
        wait_until(|| cursor(&state.join("cursors.json")) >= before.last().unwrap().seq),
        "restart did not finish reading old cursor"
    );
    companion.stop();
    assert_eq!(home.count(), 1);
    assert_eq!(home.messages(), before);
}
#[test]
fn first_start_replays_nothing() {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let seq = home.post(requester(), request("alex", "example/widgets"));
    let before = home.messages();
    let companion = Companion::start(options);
    ready(&state);
    thread::sleep(POLL * 3);
    companion.stop();
    assert_eq!(home.messages(), before);
    assert_eq!(home.count(), 0);
    assert!(cursor(&state.join("cursors.json")) >= seq);
}
#[test]
fn silent_for_others_own_posts_ignored_and_not_taken_limited() {
    let home = Home::new(true);
    home.register(vec![requester(), me()]);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&state);
    let other = home.post(requester(), request("sam", "example/widgets"));
    let own = home.post(me(), request("alex", "example/widgets"));
    let missed = home.post(requester(), request("alex", "example/other"));
    assert!(
        wait_until(|| home.has_status(missed, Status::NotTaken)),
        "unmatched request did not get not taken"
    );
    let limited = home.post(requester(), request("alex", "example/other"));
    assert!(
        wait_until(|| cursor(&state.join("cursors.json")) >= limited),
        "serve did not read limited request"
    );
    companion.stop();
    assert!(home.posts(other).is_empty());
    assert!(home.posts(own).is_empty());
    assert!(home.posts(limited).is_empty());
    assert_eq!(home.posts(missed).len(), 1);
    assert_eq!(home.count(), 0);
}
#[test]
fn busy_after_daily_limit() {
    let home = Home::new(true);
    let options = home.setup(0, false, 1);
    let state_path = options.state_dir.clone();
    let state = StateDir::open(&state_path, &options.config_dir).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    Records::new(&state)
        .begin(&RunKey::new("desk", 1_000_000).unwrap(), "review", now)
        .unwrap();
    let companion = Companion::start(options);
    ready(&state_path);
    let seq = home.post(requester(), request("alex", "example/widgets"));
    assert!(
        wait_until(|| home.has_status(seq, Status::Busy)),
        "daily limit did not answer busy"
    );
    companion.stop();
    assert_eq!(home.count(), 0);
    assert!(!home.has_status(seq, Status::Taken));
}

#[test]
fn cursor_save_failure_prevents_starting_command() {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&state);
    fs::create_dir(state.join("cursors.json.tmp")).unwrap();
    home.post(requester(), request("alex", "example/widgets"));
    assert!(
        wait_until(|| companion.worker.as_ref().unwrap().is_finished()),
        "serve did not refuse an unwritable cursor"
    );
    assert!(companion.worker.as_ref().unwrap().is_finished());
    drop(companion);
    assert_eq!(home.count(), 0, "command started without saving its cursor");
}

#[test]
fn lower_claim_by_another_author_does_not_win() {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let seq = home.post(requester(), request("alex", "example/widgets"));
    home.post(requester(), Post::Claim(ClaimPost { request: seq }));
    fs::write(
        state.join("cursors.json"),
        br#"{"version":1,"rooms":{"desk":0}}"#,
    )
    .unwrap();
    mode(&state.join("cursors.json"), 0o600);
    let companion = Companion::start(options);
    assert!(
        wait_until(|| home.has_status(seq, Status::Held)),
        "another author's lower claim prevented the run"
    );
    companion.stop();
    assert_eq!(home.count(), 1);
}

#[test]
fn two_requests_in_one_pass_respect_daily_limit() {
    let home = Home::new(true);
    let options = home.setup(0, false, 1);
    let state = options.state_dir.clone();
    let first = home.post(requester(), request("alex", "example/widgets"));
    let second = home.post(requester(), request("alex", "example/widgets"));
    fs::write(
        state.join("cursors.json"),
        br#"{"version":1,"rooms":{"desk":0}}"#,
    )
    .unwrap();
    mode(&state.join("cursors.json"), 0o600);
    let companion = Companion::start(options);
    assert!(
        wait_until(|| home.has_status(first, Status::Held) && home.has_status(second, Status::Busy)),
        "requests in one pass exceeded the daily limit"
    );
    companion.stop();
    assert_eq!(home.count(), 1);
    assert!(!home.has_status(second, Status::Taken));
}

#[test]
fn startup_closes_unfinished_run_and_answers_once() {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let state_path = options.state_dir.clone();
    let state = StateDir::open(&state_path, &options.config_dir).unwrap();
    let seq = home.post(requester(), request("alex", "example/widgets"));
    let key = RunKey::new("desk", seq).unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let records = Records::new(&state);
    records.begin(&key, "review", stamp).unwrap();
    let work = Workdir::create(&state, &key).unwrap();
    let work_path = work.path().to_owned();
    fs::write(work_path.join("unfinished"), b"pending").unwrap();
    let companion = Companion::start(options);
    assert!(
        wait_until(|| home.has_status(seq, Status::Failed)),
        "unfinished run did not receive a failed reply"
    );
    companion.stop();
    let record = records.get(&key).unwrap().unwrap();
    assert!(record.ended.is_some());
    assert_eq!(record.status, flight_core::record::RecordStatus::Failed);
    assert_eq!(record.reason.as_deref(), Some("interrupted"));
    assert!(!work_path.exists());
    assert_eq!(home.count(), 0);
    let companion = Companion::start(home.setup(0, false, 10));
    thread::sleep(POLL * 3);
    companion.stop();
    assert_eq!(
        home.posts(seq)
            .iter()
            .filter(|p| matches!(p, Post::Result(p) if p.status == Status::Failed))
            .count(),
        1
    );
    assert_eq!(home.count(), 0);
}

fn action_answered_once(action: Action, word: &str) {
    let home = Home::new(true);
    let options = home.setup_action(0, false, 10, word);
    let state = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&state);
    let mut post = request("alex", "example/widgets");
    if let Post::Request(request) = &mut post {
        request.action = action;
    }
    let seq = home.post(requester(), post);
    assert!(wait_until(|| home.has_status(seq, Status::Held)));
    thread::sleep(POLL * 3);
    companion.stop();
    assert_eq!(home.count(), 1);
    assert_eq!(
        home.posts(seq)
            .iter()
            .filter(|p| matches!(p, Post::Result(r) if r.status == Status::Held))
            .count(),
        1
    );
}
#[test]
fn summarize_request_is_answered_once() {
    action_answered_once(Action::PrSummarize, "pr.summarize");
}
#[test]
fn explain_request_is_answered_once() {
    action_answered_once(Action::CiExplain, "ci.explain");
}
#[test]
fn damaged_record_does_not_stop_serve() {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let config = options.config_dir.join("flights.toml");
    let text = fs::read_to_string(&config)
        .unwrap()
        .replace("name = \"review\"", "name = \"review\"\npost = \"direct\"");
    fs::write(config, text).unwrap();
    let state = StateDir::open(&options.state_dir, &options.config_dir).unwrap();
    let old_seq = home.post(requester(), request("alex", "example/widgets"));
    let key = RunKey::new("desk", old_seq).unwrap();
    let damaged = state
        .path()
        .join("runs")
        .join(format!("{}.json", key.file_stem()));
    fs::write(&damaged, b"{\"version\":1,").unwrap();
    let path = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&path);
    let seq = home.post(requester(), request("alex", "example/widgets"));
    assert!(wait_until(|| home.has_status(seq, Status::Done)));
    companion.stop();
    assert_eq!(home.count(), 1);
    assert_eq!(
        home.posts(seq)
            .iter()
            .filter(|p| matches!(p, Post::Result(r) if r.status == Status::Done))
            .count(),
        1
    );
}

#[test]
fn companion_socket_lifecycle_replaces_stale_socket() {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let home = Home::new(true);
    let options = home.setup(0, true, 10);
    let path = flight::socket::socket_path(&options.state_dir);
    drop(UnixListener::bind(&path).unwrap());
    let mut companion = home.binary();
    ready(&options.state_dir);
    assert!(
        wait_until(|| {
            fs::metadata(&path).is_ok_and(|m| m.permissions().mode() & 0o777 == 0o600)
        }),
        "companion socket was not private"
    );
    let output = companion.stop();
    assert_eq!(output.status.code(), Some(0));
    assert!(!path.exists(), "companion socket remained after stop");
}

fn companion_request(path: &Path, request: serde_json::Value) -> serde_json::Value {
    flight::socket::call(path, &request).expect("companion socket did not answer")
}

#[test]
fn approve_through_socket_posts_room_reply() {
    socket_decision_posts_room_reply("approve", Status::Done);
}

#[test]
fn decline_through_socket_posts_room_reply() {
    socket_decision_posts_room_reply("decline", Status::Declined);
}

fn socket_decision_posts_room_reply(op: &str, expected: Status) {
    let home = Home::new(true);
    let options = home.setup(0, false, 10);
    let state = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&state);
    let seq = home.post(requester(), request("alex", "example/widgets"));
    assert!(wait_until(|| home.has_status(seq, Status::Held)));
    let socket = flight::socket::socket_path(&state);
    let list = companion_request(&socket, serde_json::json!({"v":1,"op":"held"}));
    assert_eq!(list["held"].as_array().unwrap().len(), 1);
    let response = companion_request(
        &socket,
        serde_json::json!({"v":1,"op":op,"room":"desk","seq":seq}),
    );
    assert_eq!(response["ok"], true);
    assert_eq!(
        response["outcome"],
        if op == "approve" {
            "posted"
        } else {
            "declined"
        }
    );
    assert!(wait_until(|| home.has_status(seq, expected)));
    let results: Vec<_> = home
        .posts(seq)
        .into_iter()
        .filter_map(|p| match p {
            Post::Result(p) if p.status == expected => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].reason, None);
    if op == "approve" {
        assert_eq!(
            results[0].link.as_deref(),
            Some("https://github.com/example/widgets/pull/42#review")
        );
    }
    let status = companion_request(&socket, serde_json::json!({"v":1,"op":"status"}));
    assert_eq!(status["ok"], true);
    assert!(status.as_object().unwrap().contains_key("running"));
    assert_eq!(status["running"], serde_json::Value::Null);
    companion.stop();
}

fn cli(home: &Home, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_flight"))
        .args(args)
        .env("HOME", &home.path)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .output()
        .unwrap()
}
#[test]
fn cli_without_companion() {
    let home = Home::new(false);
    let out = cli(&home, &["runs"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stderr, b"flight: the companion is not running\n");
}
#[test]
fn cli_socket_commands() {
    for op in ["approve", "decline"] {
        let home = Home::new(true);
        let options = home.setup(0, true, 10);
        let state = options.state_dir.clone();
        let companion = Companion::start(options);
        ready(&state);
        let seq = home.post(requester(), request("alex", "example/widgets"));
        assert!(wait_until(|| home.has_status(seq, Status::Held)));
        let n = seq.to_string();
        let out = cli(&home, &["held"]);
        assert!(out.status.success());
        assert!(String::from_utf8(out.stdout).unwrap().contains("Reviewed."));
        let out = cli(&home, &["held", "desk", &n]);
        assert!(out.status.success());
        assert!(
            String::from_utf8(out.stdout)
                .unwrap()
                .contains("Looks good.")
        );
        let out = cli(&home, &["runs"]);
        assert!(out.status.success());
        assert!(
            String::from_utf8(out.stdout)
                .unwrap()
                .contains(&format!("desk {seq}"))
        );
        let out = cli(&home, &["runs", "--json"]);
        assert!(out.status.success());
        let a: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(a["runs"].as_array().unwrap().len(), 1);
        let out = cli(&home, &[op, "desk", &n]);
        assert!(out.status.success());
        assert_eq!(
            out.stdout,
            if op == "approve" {
                b"posted: https://github.com/example/widgets/pull/42#review\n".as_slice()
            } else {
                b"declined\n".as_slice()
            }
        );
        let expected = if op == "approve" {
            Status::Done
        } else {
            Status::Declined
        };
        assert!(wait_until(|| home.has_status(seq, expected)));
        assert_eq!(
            home.posts(seq)
                .iter()
                .filter(|p| matches!(p,Post::Result(r) if r.status==expected))
                .count(),
            1
        );
        let out = cli(&home, &[op, "desk", &n]);
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(out.stderr, b"flight: no such held result\n");
        companion.stop();
    }
}

#[test]
fn cli_closed_stdout() {
    let home = Home::new(true);
    let options = home.setup(0, true, 10);
    let state = options.state_dir.clone();
    let companion = Companion::start(options);
    ready(&state);
    let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
    drop(reader);
    let fd: std::os::fd::OwnedFd = writer.into();
    let out = Command::new(env!("CARGO_BIN_EXE_flight"))
        .arg("held")
        .env("HOME", &home.path)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .stdout(std::process::Stdio::from(fd))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    companion.stop();
}

fn asking_options(home: &Home) -> Options {
    let options = home.setup(20, true, 10);
    let file = options.config_dir.join("flights.toml");
    let text =
        fs::read_to_string(&file)
            .unwrap()
            .replacen("member = \"alex\"", "member = \"sam\"", 1);
    fs::write(file, text).unwrap();
    options
}
fn answering_options(home: &Home) -> Options {
    let options = home.setup(21, false, 10);
    let file = options.config_dir.join("flights.toml");
    let text = fs::read_to_string(&file)
        .unwrap()
        .replace("name = \"sam\"", "name = \"robin\"");
    fs::write(file, text).unwrap();
    options
}
fn request_args() -> Vec<&'static str> {
    vec![
        "request",
        "pr.review",
        "--to",
        "alex",
        "--room",
        "desk",
        "--repo",
        "example/widgets",
        "--pr",
        "42",
    ]
}
#[test]
fn cli_request_without_companion() {
    let home = Home::new(false);
    let out = cli(&home, &request_args());
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stderr, b"flight: the companion is not running\n");
}
#[test]
fn cli_request_wait_and_asked() {
    let home = Home::new(true);
    let a = asking_options(&home);
    let b = answering_options(&home);
    let a_state = a.state_dir.clone();
    let b_state = b.state_dir.clone();
    let one = Companion::start(a);
    let two = Companion::start(b);
    ready(&a_state);
    assert!(wait_until(|| flight::socket::socket_path(&a_state).exists()));
    ready(&b_state);
    let mut args = request_args();
    args.extend(["--wait", "--timeout", "1"]);
    let out = cli(&home, &args);
    assert_eq!(out.status.code(), Some(4));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .ends_with("not taken\n")
    );
    let out = cli(&home, &["runs", "--asked"]);
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout).unwrap().contains("not taken"));
    let requests: Vec<_> = home
        .messages()
        .into_iter()
        .filter(|m| {
            m.author
                == Member {
                    kind: "flight".into(),
                    name: "sam".into(),
                }
        })
        .filter(|m| matches!(contract::decode_post(&m.body), Ok(Some(Post::Request(_)))))
        .collect();
    assert_eq!(requests.len(), 1);
    one.stop();
    two.stop();
}
#[test]
fn cli_request_ignores_other_reply() {
    let home = Home::new(true);
    let a = asking_options(&home);
    let a_state = a.state_dir.clone();
    let one = Companion::start(a);
    ready(&a_state);
    assert!(wait_until(|| flight::socket::socket_path(&a_state).exists()));
    let out = cli(&home, &request_args());
    assert_eq!(out.status.code(), Some(0));
    let seq = home
        .messages()
        .into_iter()
        .find(|m| matches!(contract::decode_post(&m.body), Ok(Some(Post::Request(_)))))
        .unwrap()
        .seq;
    let robin = Member {
        kind: "flight".into(),
        name: "robin".into(),
    };
    home.register(vec![robin.clone()]);
    home.post(
        robin,
        Post::Result(contract::ResultPost {
            request: seq,
            status: Status::Done,
            reason: None,
            summary: Some("Completed.".into()),
            link: None,
        }),
    );
    assert!(wait_until(|| cursor(&a_state.join("cursors.json")) > seq));
    let b = answering_options(&home);
    fs::write(
        b.state_dir.join("cursors.json"),
        br#"{"version":1,"rooms":{"desk":0}}"#,
    )
    .unwrap();
    mode(&b.state_dir.join("cursors.json"), 0o600);
    let two = Companion::start(b);
    assert!(wait_until(|| {
        let out = cli(&home, &["runs", "--asked", "--json"]);
        let a: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        a["asked"][0]["replies"]
            .as_array()
            .is_some_and(|r| r.len() == 1 && r[0]["status"] == "not_taken")
    }));
    one.stop();
    two.stop();
}
#[test]
fn cli_request_note_bound_posts_nothing() {
    let home = Home::new(true);
    let options = asking_options(&home);
    let state = options.state_dir.clone();
    let one = Companion::start(options);
    ready(&state);
    assert!(wait_until(|| flight::socket::socket_path(&state).exists()));
    let before = home.messages();
    let mut post = request("alex", "example/widgets");
    let Post::Request(ref mut p) = post else {
        unreachable!()
    };
    p.note = Some(String::new());
    let base = contract::encode_post(&post).unwrap().len();
    let spare = 4096 - base;
    let note = format!(
        "{}{}x",
        "\"".repeat(spare / 2),
        if spare % 2 == 1 { "x" } else { "" }
    );
    let mut args = request_args();
    args.extend(["--note", &note]);
    let out = cli(&home, &args);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stderr, b"flight: the post is larger than 4 KiB\n");
    assert_eq!(home.messages(), before);
    one.stop();
}
