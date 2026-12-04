use crate::config::effective_uid;
use crate::contract::{self, CommandResult, FlightConfig, Task};
use std::{
    ffi::OsString,
    fmt, fs,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        process::ExitStatusExt,
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunError(pub(crate) &'static str);
impl RunError {
    pub fn phrase(&self) -> &'static str {
        self.0
    }
}
impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for RunError {}
impl From<std::io::Error> for RunError {
    fn from(_: std::io::Error) -> Self {
        Self("the run could not be stored")
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunKey {
    room: String,
    seq: u64,
}
impl RunKey {
    pub fn new(room: &str, seq: u64) -> Result<Self, RunError> {
        if !contract::is_room_id(room) || !contract::is_json_integer(seq) {
            return Err(RunError("not a run key"));
        }
        Ok(Self {
            room: room.into(),
            seq,
        })
    }
    pub fn room(&self) -> &str {
        &self.room
    }
    pub fn seq(&self) -> u64 {
        self.seq
    }
    pub fn file_stem(&self) -> String {
        let hex: String = self.room.bytes().map(|b| format!("{b:02x}")).collect();
        format!("r-{hex}-{}", self.seq)
    }
    pub fn from_file_stem(s: &str) -> Option<Self> {
        let (hex, seq) = s.strip_prefix("r-")?.split_once('-')?;
        if hex.len() % 2 != 0
            || !hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let bytes: Option<Vec<u8>> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
            .collect();
        let room = String::from_utf8(bytes?).ok()?;
        let key = Self::new(&room, seq.parse().ok()?).ok()?;
        (key.file_stem() == s).then_some(key)
    }
}
#[derive(Debug)]
pub struct StateDir {
    path: PathBuf,
}
pub(crate) fn private(path: &Path) -> Result<(), RunError> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != effective_uid() || m.mode() & 0o077 != 0 {
        return Err(RunError("the state folder is not private"));
    }
    Ok(())
}
pub(crate) fn make_private(path: &Path) -> Result<(), RunError> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    };
    private(path)
}
impl StateDir {
    pub fn open(path: &Path, config_dir: &Path) -> Result<Self, RunError> {
        if !path.is_absolute() {
            return Err(RunError("not an absolute path"));
        }
        let canonical = match path.canonicalize() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => path
                .parent()
                .ok_or(RunError("not an absolute path"))?
                .canonicalize()?
                .join(path.file_name().ok_or(RunError("not an absolute path"))?),
            Err(e) => return Err(e.into()),
        };
        match config_dir.canonicalize() {
            Ok(c) if canonical.starts_with(&c) || c.starts_with(&canonical) => {
                return Err(RunError("the state folder overlaps the config folder"));
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        };
        make_private(path)?;
        for sub in ["work", "runs"] {
            make_private(&path.join(sub))?;
        }
        Ok(Self { path: path.into() })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
}
#[derive(Debug)]
pub struct Workdir {
    path: PathBuf,
    key: RunKey,
}
impl Workdir {
    pub fn create(state: &StateDir, key: &RunKey) -> Result<Self, RunError> {
        let path = state.path.join("work").join(key.file_stem());
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    RunError("the run already has a working folder")
                } else {
                    e.into()
                }
            })?;
        private(&path)?;
        Ok(Self {
            path,
            key: key.clone(),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn key(&self) -> &RunKey {
        &self.key
    }
    pub fn remove(self) -> Result<(), RunError> {
        fs::remove_dir_all(self.path).map_err(Into::into)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    Setup,
    Stopped,
    Spawn,
    Exit,
    Signal,
    TimedOut,
    TooMuchOutput,
    OutputLeftOpen,
    BadResult,
    ResultDisagrees,
}
impl FailReason {
    pub fn word(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Stopped => "stopped",
            Self::Spawn => "spawn",
            Self::Exit => "exit",
            Self::Signal => "signal",
            Self::TimedOut => "timed_out",
            Self::TooMuchOutput => "too_much_output",
            Self::OutputLeftOpen => "output_left_open",
            Self::BadResult => "bad_result",
            Self::ResultDisagrees => "result_disagrees",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Done,
    Refused,
    Failed(FailReason),
}
pub struct Ran {
    pub status: RunStatus,
    pub result: Option<CommandResult>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub elapsed: Duration,
    pub workdir: Option<Workdir>,
}
/// The caller must not reap this run's children: do not ignore SIGCHLD or install
/// a handler that calls waitpid(-1).
pub fn run(flight: &FlightConfig, task: &Task, workdir: Workdir) -> Ran {
    run_with(
        flight,
        task,
        workdir,
        &|n| std::env::var_os(n),
        Duration::from_secs(u64::from(task.limits.minutes) * 60),
    )
}
/// The caller must not reap this run's children: do not ignore SIGCHLD or install
/// a handler that calls waitpid(-1).
pub fn run_with(
    flight: &FlightConfig,
    task: &Task,
    workdir: Workdir,
    env: &dyn Fn(&str) -> Option<OsString>,
    time_limit: Duration,
) -> Ran {
    run_with_cancel(
        flight,
        task,
        workdir,
        env,
        time_limit,
        &std::sync::atomic::AtomicBool::new(false),
    )
}
/// The caller must not reap this run's children: do not ignore SIGCHLD or install
/// a handler that calls waitpid(-1).
pub fn run_with_cancel(
    flight: &FlightConfig,
    task: &Task,
    workdir: Workdir,
    env: &dyn Fn(&str) -> Option<OsString>,
    time_limit: Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Ran {
    let start = Instant::now();
    let mut ran = Ran {
        status: RunStatus::Failed(FailReason::Setup),
        result: None,
        exit_code: None,
        signal: None,
        elapsed: Duration::ZERO,
        workdir: None,
    };
    let setup = || {
        task.validate().ok()?;
        if workdir.path().to_str() != Some(task.workdir.as_str())
            || task.action != flight.matches.action
            || task.limits.minutes != flight.limits.minutes
            || !Path::new(flight.command.first()?).is_absolute()
        {
            return None;
        }
        contract::encode_task(task).ok()
    };
    if let Some(body) = setup() {
        execute(
            flight, task, &workdir, env, time_limit, start, body, &mut ran, cancel,
        );
    }
    if ran.status == RunStatus::Done {
        ran.workdir = Some(workdir);
    } else {
        let _ = workdir.remove();
    }
    ran.elapsed = start.elapsed();
    ran
}
#[allow(clippy::too_many_arguments)]
fn execute(
    flight: &FlightConfig,
    task: &Task,
    workdir: &Workdir,
    env: &dyn Fn(&str) -> Option<OsString>,
    deadline: Duration,
    start: Instant,
    body: Vec<u8>,
    ran: &mut Ran,
    cancel: &std::sync::atomic::AtomicBool,
) {
    let mut command = Command::new(&flight.command[0]);
    command
        .args(&flight.command[1..])
        .env_clear()
        .current_dir(workdir.path());
    for name in ["PATH", "HOME", "USER", "LOGNAME", "LANG", "TMPDIR"]
        .into_iter()
        .chain(
            ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
                .into_iter()
                .filter(|_| cfg!(target_os = "linux")),
        )
        .chain(flight.env.iter().map(String::as_str))
    {
        if let Some(value) = env(name) {
            command.env(name, value);
        }
    }
    let finished = match crate::process::run_bounded(
        command,
        body,
        task.limits.result_max_bytes,
        deadline,
        start,
        cancel,
    ) {
        Ok(finished) => finished,
        Err(()) => {
            ran.status = RunStatus::Failed(FailReason::Spawn);
            return;
        }
    };
    let status = finished.status;
    let bytes = finished.output;
    let failure = finished.stop.map(|stop| match stop {
        crate::process::Stop::Stopped => FailReason::Stopped,
        crate::process::Stop::TimedOut => FailReason::TimedOut,
        crate::process::Stop::TooMuchOutput => FailReason::TooMuchOutput,
        crate::process::Stop::OutputLeftOpen => FailReason::OutputLeftOpen,
        crate::process::Stop::ReadFailed => FailReason::BadResult,
        crate::process::Stop::WaitFailed => FailReason::Spawn,
    });
    if let Some(s) = status {
        ran.exit_code = s.code();
        ran.signal = s.signal();
    }
    ran.status = if let Some(f) = failure {
        RunStatus::Failed(f)
    } else {
        match ran.exit_code {
            Some(0) => match contract::decode_result(&bytes, task.action) {
                Ok(result) if result.status == contract::CommandOutcome::Done => {
                    ran.result = Some(result);
                    RunStatus::Done
                }
                Ok(_) => RunStatus::Failed(FailReason::ResultDisagrees),
                Err(_) => RunStatus::Failed(FailReason::BadResult),
            },
            Some(2) => RunStatus::Refused,
            Some(_) => RunStatus::Failed(FailReason::Exit),
            None => RunStatus::Failed(FailReason::Signal),
        }
    };
}
