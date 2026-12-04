use std::{
    io::{Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    Stopped,
    TimedOut,
    TooMuchOutput,
    OutputLeftOpen,
    ReadFailed,
    WaitFailed,
}
pub(crate) struct Finished {
    pub(crate) output: Vec<u8>,
    pub(crate) status: Option<ExitStatus>,
    pub(crate) stop: Option<Stop>,
}
pub(crate) fn run_bounded(
    mut command: Command,
    input_bytes: Vec<u8>,
    max_output: usize,
    deadline: Duration,
    start: Instant,
    stop: &AtomicBool,
) -> Result<Finished, ()> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let child = match command.spawn() {
        Ok(c) => c,
        Err(_) => {
            return Err(());
        }
    };
    let mut guard = ChildGuard {
        child,
        reaped: false,
    };
    let (Some(mut input), Some(mut output)) = (guard.child.stdin.take(), guard.child.stdout.take())
    else {
        return Err(());
    };
    if !nonblocking(input.as_raw_fd()) || !nonblocking(output.as_raw_fd()) {
        return Err(());
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let cancelled = cancel.clone();
    let writer = thread::Builder::new().spawn(move || {
        let mut bytes = input_bytes.as_slice();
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
        return Err(());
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
        if stop.load(Ordering::Relaxed) {
            break Some(Stop::Stopped);
        }
        if start.elapsed() >= deadline {
            break Some(Stop::TimedOut);
        }
        if !eof {
            let mut buffer = [0; 8192];
            let size = buffer.len().min(max_output + 1 - bytes.len());
            match output.read(&mut buffer[..size]) {
                Ok(0) => eof = true,
                Ok(n) => bytes.extend_from_slice(&buffer[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(_) => break Some(Stop::ReadFailed),
            }
            if bytes.len() > max_output {
                break Some(Stop::TooMuchOutput);
            }
        }
        if status.is_none() {
            match guard.exited() {
                Ok(true) => match guard.reap() {
                    Ok(s) => {
                        status = Some(s);
                        reaped_at = Some(Instant::now());
                    }
                    Err(_) => break Some(Stop::WaitFailed),
                },
                Ok(false) => (),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => (),
                Err(_) => break Some(Stop::WaitFailed),
            }
        }
        if status.is_some() && eof {
            break None;
        }
        if reaped_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(2)) {
            break Some(Stop::OutputLeftOpen);
        }
        thread::sleep(Duration::from_millis(5).min(deadline.saturating_sub(start.elapsed())));
    };
    if status.is_none() {
        status = guard.reap().ok();
    }
    drop(writer);
    Ok(Finished {
        output: bytes,
        status,
        stop: failure,
    })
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
    use std::fs;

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
