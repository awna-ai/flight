use crate::config::effective_uid;
use crate::contract::{self, CommandResult, FlightConfig, Task};
use std::{
    ffi::OsString,
    fmt, fs,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::{
            fs::{DirBuilderExt, MetadataExt},
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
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
fn private(path: &Path) -> Result<(), RunError> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || m.uid() != effective_uid() || m.mode() & 0o077 != 0 {
        return Err(RunError("the state folder is not private"));
    }
    Ok(())
}
fn make_private(path: &Path) -> Result<(), RunError> {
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
            flight, task, &workdir, env, time_limit, start, body, &mut ran,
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
) {
    let mut command = Command::new(&flight.command[0]);
    command
        .args(&flight.command[1..])
        .env_clear()
        .current_dir(workdir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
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
    let child = match command.spawn() {
        Ok(c) => c,
        Err(_) => {
            ran.status = RunStatus::Failed(FailReason::Spawn);
            return;
        }
    };
    ran.status = RunStatus::Failed(FailReason::Spawn);
    let mut guard = ChildGuard {
        child,
        reaped: false,
    };
    let (Some(mut input), Some(mut output)) = (guard.child.stdin.take(), guard.child.stdout.take())
    else {
        return;
    };
    if !nonblocking(input.as_raw_fd()) || !nonblocking(output.as_raw_fd()) {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let cancelled = cancel.clone();
    let writer = thread::Builder::new().spawn(move || {
        let mut bytes = body.as_slice();
        while !bytes.is_empty() && !cancelled.load(Ordering::Relaxed) && start.elapsed() < deadline
        {
            match input.write(bytes) {
                Ok(0) => break,
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => (),
                Err(_) => break,
            }
        }
    });
    let Ok(writer) = writer else {
        return;
    };
    let writer = WriterGuard {
        cancel,
        writer: Some(writer),
    };
    let mut bytes = Vec::new();
    let mut eof = false;
    let mut status = None;
    let mut reaped_at = None;
    let failure = loop {
        if start.elapsed() >= deadline {
            break Some(FailReason::TimedOut);
        }
        if !eof {
            let mut buffer = [0; 8192];
            let size = buffer
                .len()
                .min(task.limits.result_max_bytes + 1 - bytes.len());
            match output.read(&mut buffer[..size]) {
                Ok(0) => eof = true,
                Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => break Some(FailReason::BadResult),
            }
            if bytes.len() > task.limits.result_max_bytes {
                break Some(FailReason::TooMuchOutput);
            }
        }
        if status.is_none() {
            match guard.exited() {
                Ok(true) => match guard.reap() {
                    Ok(s) => {
                        status = Some(s);
                        reaped_at = Some(Instant::now());
                    }
                    Err(_) => break Some(FailReason::Spawn),
                },
                Ok(false) => (),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => (),
                Err(_) => break Some(FailReason::Spawn),
            }
        }
        if status.is_some() && eof {
            break None;
        }
        if reaped_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
            break Some(FailReason::OutputLeftOpen);
        }
        thread::sleep(Duration::from_millis(5).min(deadline.saturating_sub(start.elapsed())));
    };
    if status.is_none() {
        status = guard.reap().ok();
    }
    drop(writer);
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
struct WriterGuard {
    cancel: Arc<AtomicBool>,
    writer: Option<thread::JoinHandle<()>>,
}
impl Drop for WriterGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}
struct ChildGuard {
    child: Child,
    reaped: bool,
}
impl ChildGuard {
    fn exited(&mut self) -> std::io::Result<bool> {
        let result = exited(&self.child);
        if result
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == Some(libc::ECHILD))
        {
            self.reaped = true;
        }
        result
    }
    fn reap(&mut self) -> std::io::Result<ExitStatus> {
        self.reap_after(exited(&self.child))
    }
    fn reap_after(&mut self, probe: std::io::Result<bool>) -> std::io::Result<ExitStatus> {
        if self.reaped {
            return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
        }
        if let Err(error) = probe
            && error.raw_os_error() == Some(libc::ECHILD)
        {
            self.reaped = true;
            return Err(error);
        }
        let result = kill_and_reap(&mut self.child);
        if result.is_ok() {
            self.reaped = true;
        }
        result
    }
}
impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.reap();
        }
    }
}
fn nonblocking(fd: RawFd) -> bool {
    // SAFETY: fd refers to a live pipe; both commands take integer arguments.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags != -1 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) != -1
    }
}
fn exited(child: &Child) -> std::io::Result<bool> {
    // SAFETY: info is writable storage. WNOWAIT reserves the leader's pid and group id until reaping.
    unsafe {
        let mut info = std::mem::zeroed::<libc::siginfo_t>();
        if libc::waitid(
            libc::P_PID,
            child.id() as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        ) == -1
        {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(info.si_pid() != 0)
        }
    }
}
fn kill_and_reap(child: &mut Child) -> std::io::Result<ExitStatus> {
    // SAFETY: the unreaped leader reserves its pid and the process group id set before exec.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
        libc::kill(child.id() as libc::pid_t, libc::SIGKILL);
    }
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gone(pid: u32) -> bool {
        // SAFETY: signal zero only probes the supplied process id.
        unsafe {
            libc::kill(pid as libc::pid_t, 0) == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        }
    }

    #[test]
    fn externally_reaped_child_disarms_guard() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .process_group(0)
            .spawn()
            .unwrap();
        child.wait().unwrap();
        assert_eq!(
            exited(&child).unwrap_err().raw_os_error(),
            Some(libc::ECHILD)
        );
        let mut guard = ChildGuard {
            child,
            reaped: false,
        };
        assert_eq!(
            guard.exited().unwrap_err().raw_os_error(),
            Some(libc::ECHILD)
        );
        assert!(guard.reaped, "externally reaped child must disable signals");
        assert_eq!(guard.reap().unwrap_err().raw_os_error(), Some(libc::ECHILD));
    }

    #[test]
    fn reap_probe_disarms_externally_reaped_child() {
        let child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let mut status = 0;
        // SAFETY: pid is this test's child and status is writable storage.
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        let mut guard = ChildGuard {
            child,
            reaped: false,
        };
        assert_eq!(guard.reap().unwrap_err().raw_os_error(), Some(libc::ECHILD));
        assert!(guard.reaped, "reap's own probe must disable signals");
    }

    #[test]
    fn probe_error_still_kills_leader_and_child() {
        let file = std::env::temp_dir().join(format!("flight-probe-{}", std::process::id()));
        let child = Command::new("/bin/sh")
            .args(["-c", "sleep 60 & echo $! > \"$1\"; sleep 60", "sh"])
            .arg(&file)
            .process_group(0)
            .spawn()
            .unwrap();
        let leader = child.id();
        let mut guard = ChildGuard {
            child,
            reaped: false,
        };
        let start = Instant::now();
        let background = loop {
            if let Ok(s) = fs::read_to_string(&file)
                && let Ok(pid) = s.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        };
        let result = guard.reap_after(Err(std::io::Error::from_raw_os_error(libc::EINTR)));
        assert!(
            result.is_ok(),
            "a probe error must still kill and reap the group"
        );
        assert!(guard.reaped);
        let start = Instant::now();
        while !(gone(leader) && gone(background)) && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(5));
        }
        let _ = fs::remove_file(file);
        assert!(gone(leader), "leader survived reap");
        assert!(gone(background), "background child survived reap");
    }

    #[test]
    fn dropping_guard_kills_leader_and_child() {
        let file = std::env::temp_dir().join(format!("flight-guard-{}", std::process::id()));
        let child = Command::new("/bin/sh")
            .args(["-c", "sleep 60 & echo $! > \"$1\"; sleep 60", "sh"])
            .arg(&file)
            .process_group(0)
            .spawn()
            .unwrap();
        let leader = child.id();
        let guard = ChildGuard {
            child,
            reaped: false,
        };
        let start = Instant::now();
        let background = loop {
            if let Ok(s) = fs::read_to_string(&file)
                && let Ok(pid) = s.trim().parse::<u32>()
            {
                break pid;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(5));
        };
        drop(guard);
        let start = Instant::now();
        while !(gone(leader) && gone(background)) && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(5));
        }
        let _ = fs::remove_file(file);
        assert!(gone(leader), "leader survived guard drop");
        assert!(gone(background), "background child survived guard drop");
    }
}
