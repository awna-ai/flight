use flight_core::{
    record::{RecordStatus, Records},
    run::{FailReason, Ran, RunKey, RunStatus, StateDir},
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
static COUNTER: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "flight-record-{}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
        Self(p)
    }
    fn state(&self) -> StateDir {
        StateDir::open(&self.0.join("state"), &self.0.join("config")).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn ran(status: RunStatus) -> Ran {
    Ran {
        status,
        result: None,
        exit_code: Some(2),
        signal: None,
        elapsed: Duration::ZERO,
        workdir: None,
    }
}
#[test]
fn begin_is_exclusive_and_get_round_trips() {
    let t = Temp::new();
    let s = t.state();
    let r = Records::new(&s);
    let k = RunKey::new("desk", 1).unwrap();
    assert_eq!(r.get(&k).unwrap(), None);
    let started = r.begin(&k, "alex", 100).unwrap();
    assert_eq!(started.status, RecordStatus::Started);
    assert_eq!(r.get(&k).unwrap(), Some(started));
    assert_eq!(
        r.begin(&k, "alex", 101).unwrap_err().phrase(),
        "the request already ran"
    );
    assert!(r.begin(&RunKey::new("desk", 2).unwrap(), "", 100).is_err());
}
#[test]
fn finish_records_status_and_private_log() {
    let t = Temp::new();
    let s = t.state();
    let r = Records::new(&s);
    for (seq, status, expected, reason) in [
        (1, RunStatus::Refused, RecordStatus::Refused, None),
        (
            2,
            RunStatus::Failed(FailReason::TimedOut),
            RecordStatus::Failed,
            Some("timed_out"),
        ),
        (3, RunStatus::Done, RecordStatus::Done, None),
    ] {
        let k = RunKey::new("desk", seq).unwrap();
        let started = r.begin(&k, "alex", 100).unwrap();
        let mut altered = started.clone();
        altered.started += 1;
        assert_eq!(
            r.finish(&altered, &ran(status), 101).unwrap_err().phrase(),
            "a run record is damaged"
        );
        let done = r.finish(&started, &ran(status), 101).unwrap();
        assert_eq!(
            r.finish(&started, &ran(status), 102).unwrap_err().phrase(),
            "the run is already finished"
        );
        assert_eq!(
            fs::read_to_string(s.path().join("runs.log"))
                .unwrap()
                .lines()
                .count(),
            seq as usize
        );
        assert_eq!(done.status, expected);
        assert_eq!(done.reason.as_deref(), reason);
        assert_eq!(done.ended, Some(101));
        assert_eq!(r.get(&k).unwrap(), Some(done.clone()));
        assert_eq!(
            r.finish(&done, &ran(status), 102).unwrap_err().phrase(),
            "the run is already finished"
        );
        assert_eq!(
            fs::metadata(
                s.path()
                    .join("runs")
                    .join(format!("{}.json", k.file_stem()))
            )
            .unwrap()
            .permissions()
            .mode()
                & 0o777,
            0o600
        );
    }
    let log = s.path().join("runs.log");
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 3);
}
#[test]
fn damaged_records_and_symlinks_are_refused() {
    let t = Temp::new();
    let s = t.state();
    let r = Records::new(&s);
    let k = RunKey::new("desk", 1).unwrap();
    let p = s
        .path()
        .join("runs")
        .join(format!("{}.json", k.file_stem()));
    let valid = r.begin(&k, "alex", 1).unwrap();
    fs::rename(&p, t.0.join("target")).unwrap();
    assert_eq!(
        fs::read(t.0.join("target")).unwrap(),
        serde_json::to_vec(&valid).unwrap()
    );
    fs::set_permissions(t.0.join("target"), fs::Permissions::from_mode(0o600)).unwrap();
    symlink(t.0.join("target"), &p).unwrap();
    assert_eq!(r.get(&k).unwrap_err().phrase(), "a run record is damaged");
    assert!(r.begin(&k, "alex", 1).is_err());
    fs::remove_file(&p).unwrap();
    let rec = r.begin(&k, "alex", 1).unwrap();
    symlink(t.0.join("target"), s.path().join("runs.log")).unwrap();
    let before = fs::read(t.0.join("target")).unwrap();
    assert_eq!(
        r.finish(&rec, &ran(RunStatus::Refused), 2)
            .unwrap_err()
            .phrase(),
        "the run log is not private"
    );
    assert_eq!(fs::read(t.0.join("target")).unwrap(), before);
    fs::remove_file(&p).unwrap();
    for bad in ["{}".to_string(), "x".repeat(4097)] {
        fs::write(&p, bad).unwrap();
        assert_eq!(r.get(&k).unwrap_err().phrase(), "a run record is damaged");
    }
}
#[test]
fn rolling_count_filters_flight_window_and_damaged_records() {
    let t = Temp::new();
    let s = t.state();
    let r = Records::new(&s);
    for (seq, name, time) in [
        (1, "alex", 99),
        (2, "alex", 100),
        (3, "sam", 101),
        (4, "alex", 102),
    ] {
        r.begin(&RunKey::new("desk", seq).unwrap(), name, time)
            .unwrap();
    }
    fs::write(s.path().join("runs/r-6465736b-5.json"), "bad").unwrap();
    fs::write(s.path().join("runs/unrelated.json"), "bad").unwrap();
    assert_eq!(r.started_since("alex", 100).unwrap(), 3);
    assert_eq!(r.started_since("sam", 100).unwrap(), 2);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for flight in ["alex", "sam"] {
        assert_eq!(r.started_since(flight, now - 60).unwrap(), 1);
        assert_eq!(r.started_since(flight, now + 60).unwrap(), 0);
    }
    let old = s.path().join("runs/r-6465736b-6.json");
    fs::write(&old, "bad").unwrap();
    fs::File::options()
        .write(true)
        .open(old)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(99)))
        .unwrap();
    assert_eq!(r.started_since("alex", 100).unwrap(), 3);
    assert_eq!(r.started_since("sam", 100).unwrap(), 2);
}
#[test]
fn environment_value_never_reaches_records() {
    let t = Temp::new();
    let s = t.state();
    let records = Records::new(&s);
    let key = RunKey::new("desk", 1).unwrap();
    let work = flight_core::run::Workdir::create(&s, &key).unwrap();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../contract/v1/14-review-task.json")).unwrap();
    let mut task: flight_core::contract::Task =
        serde_json::from_value(fixture["value"].clone()).unwrap();
    task.workdir = work.path().to_str().unwrap().into();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../contract/v1/19-full-config.json")).unwrap();
    let mut config: flight_core::contract::Config =
        serde_json::from_value(fixture["value"].clone()).unwrap();
    let flight = &mut config.flight[0];
    flight.command = vec![
        "/bin/sh".into(),
        "-c".into(),
        "test -n \"$FLIGHT_TEST_LISTED\"; exit 2".into(),
    ];
    flight.env = vec!["FLIGHT_TEST_LISTED".into()];
    flight.matches.action = task.action;
    flight.limits.minutes = task.limits.minutes;
    let map = std::collections::HashMap::from([(
        "FLIGHT_TEST_LISTED",
        std::ffi::OsString::from("invented-marker-value"),
    )]);
    let record = records.begin(&key, &flight.name, 100).unwrap();
    let result = flight_core::run::run_with(
        flight,
        &task,
        work,
        &|name| map.get(name).cloned(),
        Duration::from_secs(1),
    );
    assert_eq!(result.status, RunStatus::Refused);
    records.finish(&record, &result, 101).unwrap();
    for path in [
        s.path()
            .join("runs")
            .join(format!("{}.json", key.file_stem())),
        s.path().join("runs.log"),
    ] {
        assert!(
            !fs::read_to_string(path)
                .unwrap()
                .contains("invented-marker-value")
        );
    }
}

#[test]
fn refused_log_preserves_started_record() {
    let t = Temp::new();
    let s = t.state();
    let r = Records::new(&s);
    let k = RunKey::new("desk", 1).unwrap();
    let started = r.begin(&k, "alex", 100).unwrap();
    let log = s.path().join("runs.log");
    fs::write(&log, "").unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        r.finish(&started, &ran(RunStatus::Refused), 101)
            .unwrap_err()
            .phrase(),
        "the run log is not private"
    );
    assert_eq!(r.get(&k).unwrap(), Some(started.clone()));
    fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    r.finish(&started, &ran(RunStatus::Refused), 102).unwrap();
}

#[test]
fn unfinished_only_lists_records_without_an_end() {
    let t = Temp::new();
    let s = t.state();
    let records = Records::new(&s);
    let first = RunKey::new("desk", 1).unwrap();
    let second = RunKey::new("desk", 2).unwrap();
    let ended = records.begin(&first, "alex", 100).unwrap();
    records.finish(&ended, &ran(RunStatus::Done), 101).unwrap();
    let begun = records.begin(&second, "sam", 100).unwrap();
    fs::write(s.path().join("runs/unrelated.json"), "bad").unwrap();
    assert_eq!(records.unfinished().unwrap(), vec![(second, begun)]);
    assert_eq!(records.damaged_count().unwrap(), 0);
}

#[test]
fn interrupted_record_is_failed_and_cannot_be_finished_twice() {
    let t = Temp::new();
    let state = t.state();
    let records = Records::new(&state);
    let key = RunKey::new("desk", 1).unwrap();
    let begun = records.begin(&key, "review", 100).unwrap();
    let ended = records.interrupt(&begun, 200).unwrap();
    assert_eq!(ended.status, RecordStatus::Failed);
    assert_eq!(ended.reason.as_deref(), Some("interrupted"));
    assert_eq!(ended.ended, Some(200));
    assert_eq!(ended.version, 1);
    assert_eq!(ended.exit_code, None);
    assert_eq!(ended.signal, None);
    assert!(records.unfinished().unwrap().is_empty());
    assert!(records.interrupt(&begun, 201).is_err());
}

#[test]
fn unfinished_skips_damaged_records() {
    let t = Temp::new();
    let state = t.state();
    let records = Records::new(&state);
    let key = RunKey::new("desk", 1).unwrap();
    let ended = records.begin(&key, "review", 100).unwrap();
    records.finish(&ended, &ran(RunStatus::Done), 101).unwrap();
    let key = RunKey::new("desk", 2).unwrap();
    records.begin(&key, "review", 100).unwrap();
    fs::write(
        state.path().join("runs/r-6465736b-3.json"),
        b"{\"version\":1,",
    )
    .unwrap();
    let entries = records.unfinished().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, key);
    assert_eq!(records.damaged_count().unwrap(), 1);
}
#[test]
fn unfinished_skips_only_damaged_record() {
    let t = Temp::new();
    let state = t.state();
    let records = Records::new(&state);
    fs::write(
        state.path().join("runs/r-6465736b-3.json"),
        b"{\"version\":1,",
    )
    .unwrap();
    assert!(records.unfinished().unwrap().is_empty());
    assert_eq!(records.damaged_count().unwrap(), 1);
}

#[test]
fn list_orders_newest_then_sequence_and_limits() {
    let t = Temp::new();
    let state = t.state();
    let records = Records::new(&state);
    for (seq, started) in [(1, 200), (2, 100), (3, 200)] {
        let key = RunKey::new("desk", seq).unwrap();
        let record = records.begin(&key, "review", started).unwrap();
        records.finish(&record, &ran(RunStatus::Done), 300).unwrap();
    }
    assert_eq!(
        records
            .list(50)
            .unwrap()
            .iter()
            .map(|r| r.seq)
            .collect::<Vec<_>>(),
        vec![3, 1, 2]
    );
    assert_eq!(records.list(1).unwrap()[0].seq, 3);
    assert!(records.list(0).unwrap().is_empty());
}

#[test]
fn list_skips_damaged_and_unrelated_files() {
    let t = Temp::new();
    let state = t.state();
    let records = Records::new(&state);
    let key = RunKey::new("desk", 1).unwrap();
    let record = records.begin(&key, "review", 100).unwrap();
    fs::write(state.path().join("runs/r-6465736b-2.json"), "bad").unwrap();
    fs::write(state.path().join("runs/unrelated.json"), "bad").unwrap();
    assert_eq!(records.list(50).unwrap(), vec![record]);
    assert_eq!(
        fs::read(state.path().join("runs/r-6465736b-2.json")).unwrap(),
        b"bad"
    );
}

#[test]
fn list_missing_runs_is_empty() {
    let t = Temp::new();
    let state = t.state();
    let records = Records::new(&state);
    fs::remove_dir(state.path().join("runs")).unwrap();
    assert!(records.list(50).unwrap().is_empty());
}
