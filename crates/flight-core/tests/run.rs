use flight_core::contract::{Action, FlightConfig, Task, encode_task};
use flight_core::run::{FailReason, RunKey, RunStatus, StateDir, Workdir, run_with};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);
struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "flight-run-{}-{}-{stamp}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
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
fn fixture(name: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/v1")
        .join(name);
    serde_json::from_slice::<serde_json::Value>(&fs::read(path).unwrap()).unwrap()["value"].clone()
}
fn setup(folder: &Folder, script: &str, args: &[&str]) -> (FlightConfig, Task, Workdir) {
    let state = StateDir::open(&folder.0.join("state"), &folder.0.join("config")).unwrap();
    let work = Workdir::create(&state, &RunKey::new("desk", 7).unwrap()).unwrap();
    let mut task: Task = serde_json::from_value(fixture("14-review-task.json")).unwrap();
    task.workdir = work.path().to_str().unwrap().to_owned();
    let mut flight: FlightConfig =
        serde_json::from_value(fixture("19-full-config.json")["flight"][0].clone()).unwrap();
    flight.limits.minutes = task.limits.minutes;
    flight.command = ["/bin/sh", "-c", script, "sh"]
        .into_iter()
        .chain(args.iter().copied())
        .map(str::to_owned)
        .collect();
    (flight, task, work)
}
fn result() -> String {
    serde_json::json!({"version": 1, "status": "done", "summary": "Reviewed.", "review": {"body": "Checked.", "comments": []}}).to_string()
}
fn execute(flight: &FlightConfig, task: &Task, work: Workdir) -> flight_core::run::Ran {
    run_with(flight, task, work, &|_| None, Duration::from_secs(2))
}
fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}
#[test]
fn key_stems_are_case_sensitive_canonical_and_round_trip() {
    let upper = RunKey::new("Desk", 7).unwrap();
    let lower = RunKey::new("desk", 7).unwrap();
    assert_ne!(upper.file_stem(), lower.file_stem());
    assert_eq!(lower.file_stem(), "r-6465736b-7");
    assert_eq!(RunKey::from_file_stem(&upper.file_stem()), Some(upper));
    for bad in [
        "6465736b-7",
        "r-6465736-7",
        "r-4465736B-7",
        "r-00-7",
        "r-6465736b-0",
        "r-6465736b-9007199254740992",
        "r-6465736b-+7",
        "r-6465736b-07",
        "r--7",
    ] {
        assert!(RunKey::from_file_stem(bad).is_none(), "accepted {bad}");
    }
    assert!(RunKey::new("desk", 0).is_err());
    assert!(RunKey::new("desk", 9_007_199_254_740_992).is_err());
}
#[test]
fn state_and_work_are_private_and_exclusive() {
    let root = Folder::new();
    let state = StateDir::open(&root.0.join("state"), &root.0.join("config")).unwrap();
    assert_eq!(mode(state.path()), 0o700);
    assert_eq!(mode(&state.path().join("work")), 0o700);
    assert_eq!(mode(&state.path().join("runs")), 0o700);
    let key = RunKey::new("desk", 1).unwrap();
    let work = Workdir::create(&state, &key).unwrap();
    assert_eq!(mode(work.path()), 0o700);
    assert_eq!(
        work.path().parent(),
        Some(state.path().join("work").as_path())
    );
    assert_eq!(work.key(), &key);
    assert_eq!(
        Workdir::create(&state, &key).err().unwrap().phrase(),
        "the run already has a working folder"
    );
    let path = work.path().to_owned();
    work.remove().unwrap();
    assert!(!path.exists());
}
#[test]
fn state_refuses_public_symlink_relative_and_overlapping_folders() {
    let root = Folder::new();
    assert_eq!(
        StateDir::open(Path::new("relative"), &root.0)
            .err()
            .unwrap()
            .phrase(),
        "not an absolute path"
    );
    let public = root.0.join("public");
    fs::create_dir(&public).unwrap();
    fs::set_permissions(&public, fs::Permissions::from_mode(0o750)).unwrap();
    assert_eq!(
        StateDir::open(&public, &root.0.join("missing"))
            .err()
            .unwrap()
            .phrase(),
        "the state folder is not private"
    );
    let link = root.0.join("link");
    symlink(&root.0, &link).unwrap();
    assert!(StateDir::open(&link, &root.0.join("missing")).is_err());
    let config = root.0.join("config");
    fs::DirBuilder::new().mode(0o700).create(&config).unwrap();
    for (state, config) in [
        (config.join("state"), config.clone()),
        (root.0.clone(), config.clone()),
        (config.clone(), config.clone()),
    ] {
        assert_eq!(
            StateDir::open(&state, &config).err().unwrap().phrase(),
            "the state folder overlaps the config folder"
        );
    }
    assert!(!config.join("state").exists());
}
#[test]
fn done_receives_exact_stdin_and_working_directory() {
    let root = Folder::new();
    let line = result();
    let (flight, task, work) = setup(
        &root,
        "cat > input; pwd -P > cwd; printf '%s' \"$1\"",
        &[&line],
    );
    let expected = encode_task(&task).unwrap();
    let ran = execute(&flight, &task, work);
    assert_eq!(ran.status, RunStatus::Done);
    assert_eq!(ran.exit_code, Some(0));
    assert!(ran.result.is_some());
    let work = ran.workdir.unwrap();
    assert_eq!(mode(work.path()), 0o700);
    assert_eq!(fs::read(work.path().join("input")).unwrap(), expected);
    assert_eq!(
        fs::read_to_string(work.path().join("cwd")).unwrap().trim(),
        work.path().canonicalize().unwrap().to_str().unwrap()
    );
}
#[test]
fn sleeping_command_times_out_and_removes_work() {
    let root = Folder::new();
    let (flight, task, work) = setup(&root, "sleep 30", &[]);
    let path = work.path().to_owned();
    let started = Instant::now();
    let ran = run_with(&flight, &task, work, &|_| None, Duration::from_millis(300));
    assert_eq!(ran.status, RunStatus::Failed(FailReason::TimedOut));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!path.exists());
}
#[test]
fn excess_output_fails_before_sleep_ends() {
    let root = Folder::new();
    let (flight, mut task, work) = setup(&root, "printf '123456789'; sleep 30", &[]);
    task.limits.result_max_bytes = 8;
    let path = work.path().to_owned();
    let started = Instant::now();
    let ran = execute(&flight, &task, work);
    assert_eq!(ran.status, RunStatus::Failed(FailReason::TooMuchOutput));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!path.exists());
}
macro_rules! outcome_test {
    ($name:ident, $script:expr, $status:expr, $code:expr, $signal:expr) => {
        #[test]
        fn $name() {
            let root = Folder::new();
            let (flight, task, work) = setup(&root, $script, &[]);
            let path = work.path().to_owned();
            let ran = execute(&flight, &task, work);
            assert_eq!(ran.status, $status);
            assert_eq!(ran.exit_code, $code);
            assert_eq!(ran.signal, $signal);
            assert!(ran.result.is_none());
            assert!(ran.workdir.is_none());
            assert!(!path.exists());
        }
    };
}
outcome_test!(
    bad_json_fails,
    "printf 'bad'",
    RunStatus::Failed(FailReason::BadResult),
    Some(0),
    None
);
outcome_test!(
    wrong_result_status_fails,
    "printf '%s' '{\"version\":1,\"status\":\"refused\",\"summary\":\"\"}'",
    RunStatus::Failed(FailReason::ResultDisagrees),
    Some(0),
    None
);
outcome_test!(
    exit_two_refuses_whatever_output,
    "printf bad; exit 2",
    RunStatus::Refused,
    Some(2),
    None
);
outcome_test!(
    exit_three_fails,
    "exit 3",
    RunStatus::Failed(FailReason::Exit),
    Some(3),
    None
);
outcome_test!(
    exit_seven_fails,
    "exit 7",
    RunStatus::Failed(FailReason::Exit),
    Some(7),
    None
);
outcome_test!(
    signal_is_recorded,
    "kill -9 $$",
    RunStatus::Failed(FailReason::Signal),
    None,
    Some(9)
);
#[test]
fn setup_refusals_spawn_nothing_and_remove_work() {
    for variant in 0..5 {
        let root = Folder::new();
        let marker = root.0.join("marker");
        let (mut flight, mut task, work) =
            setup(&root, "touch \"$1\"", &[marker.to_str().unwrap()]);
        let path = work.path().to_owned();
        match variant {
            0 => task.workdir = root.0.to_str().unwrap().to_owned(),
            1 => flight.matches.action = Action::CiExplain,
            2 => flight.command[0] = "sh".to_owned(),
            3 => flight.limits.minutes += 1,
            _ => task.version = 2,
        }
        let ran = execute(&flight, &task, work);
        assert_eq!(ran.status, RunStatus::Failed(FailReason::Setup));
        assert!(!marker.exists());
        assert!(!path.exists());
    }
}
#[test]
fn spawn_failure_removes_work() {
    let root = Folder::new();
    let (mut flight, task, work) = setup(&root, "exit 0", &[]);
    flight.command[0] = root.0.join("missing").to_str().unwrap().to_owned();
    let path = work.path().to_owned();
    assert_eq!(
        execute(&flight, &task, work).status,
        RunStatus::Failed(FailReason::Spawn)
    );
    assert!(!path.exists());
}
#[test]
fn environment_is_only_present_base_and_listed_names() {
    let root = Folder::new();
    let output = root.0.join("environment");
    let (mut flight, task, work) = setup(
        &root,
        "/usr/bin/env > \"$1\"; exit 2",
        &[output.to_str().unwrap()],
    );
    flight.env = vec!["FLIGHT_TEST_LISTED".into(), "FLIGHT_TEST_UNSET".into()];
    let source: HashMap<&str, OsString> = [
        ("PATH", "/usr/bin:/bin"),
        ("HOME", "/tmp"),
        ("LANG", "C"),
        ("FLIGHT_TEST_LISTED", "present"),
        ("FLIGHT_TEST_UNLISTED", "absent"),
    ]
    .into_iter()
    .map(|(k, v)| (k, v.into()))
    .collect();
    assert_eq!(
        run_with(
            &flight,
            &task,
            work,
            &|name| source.get(name).cloned(),
            Duration::from_secs(2)
        )
        .status,
        RunStatus::Refused
    );
    let names: HashSet<_> = fs::read_to_string(output)
        .unwrap()
        .lines()
        .map(|line| line.split_once('=').unwrap().0.to_owned())
        .filter(|name| !["PWD", "OLDPWD", "SHLVL", "_"].contains(&name.as_str()))
        .collect();
    assert_eq!(
        names,
        ["PATH", "HOME", "LANG", "FLIGHT_TEST_LISTED"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
}
#[test]
fn arguments_are_literal() {
    let root = Folder::new();
    let output = root.0.join("arguments");
    let (flight, task, work) = setup(
        &root,
        "out=$1; shift; printf '%s\\n' \"$@\" > \"$out\"; exit 2",
        &[
            output.to_str().unwrap(),
            "; touch pwned",
            "$(touch pwned)",
            "a b",
        ],
    );
    let path = work.path().to_owned();
    assert_eq!(execute(&flight, &task, work).status, RunStatus::Refused);
    assert_eq!(
        fs::read_to_string(output).unwrap(),
        "; touch pwned\n$(touch pwned)\na b\n"
    );
    assert!(!root.0.join("pwned").exists());
    assert!(!path.join("pwned").exists());
}
fn gone(pid: i32) -> bool {
    // SAFETY: signal zero only probes the process id written by this test's child.
    let result = unsafe { libc::kill(pid, 0) };
    result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}
fn group_child(variant: u8) {
    let root = Folder::new();
    let pid_file = root.0.join("child");
    let line = result();
    let suffix = match variant {
        0 => "printf '%s' \"$2\"",
        1 => "sleep 30",
        _ => "printf '123456789'; sleep 30",
    };
    let script =
        format!("sleep 60 >/dev/null 2>&1 & child=$!; printf '%s' \"$child\" > \"$1\"; {suffix}");
    let (flight, mut task, work) = setup(&root, &script, &[pid_file.to_str().unwrap(), &line]);
    if variant == 2 {
        task.limits.result_max_bytes = 8;
    }
    let deadline = if variant == 0 {
        Duration::from_secs(2)
    } else {
        Duration::from_millis(300)
    };
    let ran = run_with(&flight, &task, work, &|_| None, deadline);
    let expected = match variant {
        0 => RunStatus::Done,
        1 => RunStatus::Failed(FailReason::TimedOut),
        _ => RunStatus::Failed(FailReason::TooMuchOutput),
    };
    assert_eq!(ran.status, expected);
    let pid = fs::read_to_string(pid_file).unwrap().parse().unwrap();
    let start = Instant::now();
    while !gone(pid) && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let child_remains = !gone(pid);
    if child_remains {
        let _ = std::process::Command::new("/bin/kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
    assert!(!child_remains, "child remains alive");
}
#[test]
fn child_is_killed_on_done() {
    group_child(0);
}
#[test]
fn child_is_killed_on_timeout() {
    group_child(1);
}
#[test]
fn child_is_killed_on_excess_output() {
    group_child(2);
}
#[test]
fn exact_output_cap_accepts_and_stderr_is_discarded() {
    let root = Folder::new();
    let line = result();
    let (flight, mut task, work) = setup(
        &root,
        "printf '%s' \"$1\"; printf 'discarded' >&2",
        &[&line],
    );
    task.limits.result_max_bytes = line.len();
    let ran = execute(&flight, &task, work);
    assert_eq!(ran.status, RunStatus::Done);
    assert_eq!(
        serde_json::to_value(ran.result.unwrap()).unwrap(),
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    );
}
#[test]
fn state_refuses_unsafe_subfolders() {
    for link in [false, true] {
        let root = Folder::new();
        let path = root.0.join("state");
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        if link {
            symlink(&root.0, path.join("work")).unwrap();
        } else {
            fs::create_dir(path.join("runs")).unwrap();
            fs::set_permissions(path.join("runs"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            StateDir::open(&path, &root.0.join("missing"))
                .err()
                .unwrap()
                .phrase(),
            "the state folder is not private"
        );
    }
}
#[test]
fn work_is_private_with_permissive_umask() {
    let output = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "umask 000; exec \"$1\" --exact state_and_work_are_private_and_exclusive",
            "sh",
        ])
        .arg(std::env::current_exe().unwrap())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("1 passed")
    );
}
#[test]
fn escaped_output_helper() {
    let Some(path) = std::env::var_os("FLIGHT_TEST_ESCAPED_PID") else {
        return;
    };
    let child = std::process::Command::new("/bin/sleep")
        .arg("5")
        .process_group(0)
        .spawn()
        .unwrap();
    fs::write(path, child.id().to_string()).unwrap();
    drop(child);
    println!("{}", result());
}
struct EscapedCleanup(PathBuf);
impl Drop for EscapedCleanup {
    fn drop(&mut self) {
        if let Ok(pid) = fs::read_to_string(&self.0) {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", pid.trim()])
                .status();
        }
    }
}
#[test]
fn escaped_group_holding_stdout_fails_after_grace() {
    let root = Folder::new();
    let pid_file = root.0.join("escaped-pid");
    let cleanup = EscapedCleanup(pid_file.clone());
    let (mut flight, task, work) = setup(&root, "exit 0", &[]);
    flight.command = vec![
        std::env::current_exe()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned(),
        "--exact".into(),
        "escaped_output_helper".into(),
        "--nocapture".into(),
    ];
    flight.env = vec!["FLIGHT_TEST_ESCAPED_PID".into()];
    let path = work.path().to_owned();
    let started = Instant::now();
    let ran = run_with(
        &flight,
        &task,
        work,
        &|name| (name == "FLIGHT_TEST_ESCAPED_PID").then(|| pid_file.as_os_str().to_owned()),
        Duration::from_secs(4),
    );
    assert_eq!(ran.status, RunStatus::Failed(FailReason::OutputLeftOpen));
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(!path.exists());
    drop(cleanup);
}

#[test]
fn cancelled_run_kills_process_group_and_removes_work() {
    let root = Folder::new();
    let pid_file = root.0.join("child");
    let leader_file = root.0.join("leader");
    let (flight, task, work) = setup(
        &root,
        "echo $$ > \"$2\"; sleep 60 & echo $! > \"$1\"; sleep 60",
        &[pid_file.to_str().unwrap(), leader_file.to_str().unwrap()],
    );
    let path = work.path().to_owned();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let started = Instant::now();
    let ran = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(200));
            cancel.store(true, Ordering::Relaxed);
        });
        flight_core::run::run_with_cancel(
            &flight,
            &task,
            work,
            &|_| None,
            Duration::from_secs(3),
            &cancel,
        )
    });
    assert_eq!(ran.status, RunStatus::Failed(FailReason::Stopped));
    assert_eq!(FailReason::Stopped.word(), "stopped");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!path.exists());
    for file in [pid_file, leader_file] {
        let pid = fs::read_to_string(file).unwrap().trim().parse().unwrap();
        let start = Instant::now();
        while !gone(pid) && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let remains = !gone(pid);
        if remains {
            let _ = std::process::Command::new("/bin/kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        assert!(!remains, "cancelled process survived");
    }
}
