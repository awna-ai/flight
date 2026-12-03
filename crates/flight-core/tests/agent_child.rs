mod agent_support;
use agent_support::*;
use flight_core::agent::{Outcome, child::*};
use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt};
#[test]
fn child_reports_spawn_failures_with_fixed_phrases() {
    let f = Folder::new();
    let e = run_agent(OsStr::new("/nonexistent/flight-agent"), &[], &f.0, b"").unwrap_err();
    assert_eq!(e.outcome, Outcome::Failed);
    assert_eq!(e.phrase, "the agent CLI is not on PATH");
    let p = f.0.join("not-executable");
    fs::write(&p, "x").unwrap();
    assert_eq!(
        run_agent(p.as_os_str(), &[], &f.0, b"").unwrap_err().phrase,
        "the agent CLI could not start"
    );
}
#[test]
fn child_pipes_input_and_output_and_preserves_exit_status() {
    let f = Folder::new();
    let run = run_agent(
        OsStr::new("/bin/sh"),
        &["-c".into(), "/bin/cat; exit 7".into()],
        &f.0,
        b"prompt",
    )
    .unwrap();
    assert_eq!(run.stdout, b"prompt");
    assert_eq!(run.status.code(), Some(7));
}
#[test]
fn child_reads_while_writing_large_stdin_without_pipe_deadlock() {
    let f = Folder::new();
    let data = vec![b'x'; 256 * 1024];
    let run = run_agent(
        OsStr::new("/bin/sh"),
        &[
            "-c".into(),
            "/bin/dd if=/dev/zero bs=1024 count=256 2>/dev/null; /bin/cat".into(),
        ],
        &f.0,
        &data,
    )
    .unwrap();
    assert!(run.status.success());
    assert_eq!(run.stdout.len(), 512 * 1024);
    assert_eq!(&run.stdout[256 * 1024..], data);
}
#[test]
fn child_caps_stdout_and_reaps_on_overflow() {
    let f = Folder::new();
    let run = run_agent(
        OsStr::new("/bin/sh"),
        &[
            "-c".into(),
            format!(
                "/bin/dd if=/dev/zero bs=65536 count={} 2>/dev/null; printf x",
                AGENT_OUTPUT_MAX_BYTES / 65536
            )
            .into(),
        ],
        &f.0,
        b"",
    );
    assert_eq!(run.unwrap_err().phrase, "the agent's output is too large");
}
#[test]
fn child_uses_working_folder() {
    let f = Folder::new();
    let p = f.0.join("agent");
    fs::write(&p, "#!/bin/sh\n/bin/pwd -P\n").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
    let run = run_agent(p.as_os_str(), &[], &f.0, b"").unwrap();
    assert_eq!(
        String::from_utf8(run.stdout).unwrap().trim(),
        fs::canonicalize(&f.0).unwrap().to_str().unwrap()
    );
}

#[test]
fn child_stderr_is_discarded() {
    let f = Folder::new();
    let run = run_agent(
        OsStr::new("/bin/sh"),
        &[
            "-c".into(),
            "printf '%s\n' 'planted-agent-stderr' >&2; [ /dev/null -ef /dev/stderr ]".into(),
        ],
        &f.0,
        b"",
    )
    .unwrap();
    assert!(run.status.success(), "the agent's stderr must be /dev/null");
    assert!(run.stdout.is_empty());
}
