mod support;
use flight_core::contract::CommandOutcome;
use std::fs;
use support::*;
const BINARY: &str = env!("CARGO_BIN_EXE_flight-claude");
const SUCCESS: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"{\"body\":\"ok\",\"comments\":[]}"}"#;
fn fake(bin: &Folder, recorded: &Folder, reply: &str, exit: i32) {
    bin.file("claude", format!("#!/bin/sh\nprintf '%s\\n' 'planted-agent-stderr' >&2\nprintf '%s\\n' \"$@\" > '{}/argv'\n/bin/cat > '{}/stdin'\nprintf '%s\\n' '{}'\nexit {}\n", recorded.0.display(), recorded.0.display(), reply, exit),0o700);
}
#[test]
fn planted_text_stays_in_fenced_stdin_and_environment_stays_out_of_argv() {
    for allow in [false, true] {
        let bin = Folder::new();
        let recorded = Folder::new();
        let work = Folder::new();
        fake(&bin, &recorded, SUCCESS, 0);
        let mut task = task(&work.0);
        if allow {
            task.allow = Some(
                work.file("allow.json", r#"{"permissions":{"allow":["Read"]}}"#, 0o600)
                    .to_str()
                    .unwrap()
                    .into(),
            );
        }
        let output = execute(BINARY, &bin, &task, &["--model", "model:1[latest]"]);
        let result = assert_result(&output, CommandOutcome::Done, 0);
        assert_eq!(result.review.unwrap().body, "ok");
        assert!(output.stderr.is_empty());
        let argv = fs::read_to_string(recorded.0.join("argv")).unwrap();
        assert!(!argv.contains("tok-planted-environment"));
        assert!(!argv.contains("sk-planted-note"));
        assert!(!argv.contains(&task.workdir));
        assert!(argv.contains("--restricted\n"));
        if let Some(path) = task.allow {
            assert!(!argv.contains(&path));
            assert!(argv.contains("--tools\nRead\n"));
            assert!(argv.contains(
                "--settings\n{\"permissions\":{\"allow\":[\"Read\"],\"deny\":[],\"ask\":[]}}\n"
            ));
        } else {
            assert!(!argv.contains("--settings"));
            assert!(argv.contains("--tools\n\n"));
        }
        assert_fenced(
            "sk-planted-note",
            &fs::read_to_string(recorded.0.join("stdin")).unwrap(),
        );
    }
}
#[test]
fn failed_child_yields_fixed_failure() {
    let bin = Folder::new();
    let recorded = Folder::new();
    let work = Folder::new();
    fake(&bin, &recorded, SUCCESS, 1);
    let output = execute(BINARY, &bin, &task(&work.0), &[]);
    let result = assert_result(&output, CommandOutcome::Failed, 3);
    assert_eq!(result.summary, "the agent run failed");
    assert_eq!(output.stderr, b"the agent run failed\n");
}
#[test]
fn error_envelope_yields_fixed_failure() {
    let bin = Folder::new();
    let recorded = Folder::new();
    let work = Folder::new();
    fake(
        &bin,
        &recorded,
        r#"{"subtype":"success","is_error":true,"result":"private model text"}"#,
        0,
    );
    let output = execute(BINARY, &bin, &task(&work.0), &[]);
    let result = assert_result(&output, CommandOutcome::Failed, 3);
    assert_eq!(result.summary, "the agent run failed");
    assert_eq!(output.stderr, b"the agent run failed\n");
}
#[test]
fn malformed_or_missing_envelope_fields_yield_fixed_failure() {
    for reply in [
        "private model text",
        r#"{"subtype":"failed","is_error":false,"result":"private model text"}"#,
        r#"{"subtype":"success","is_error":false}"#,
    ] {
        let bin = Folder::new();
        let recorded = Folder::new();
        let work = Folder::new();
        fake(&bin, &recorded, reply, 0);
        let output = execute(BINARY, &bin, &task(&work.0), &[]);
        let result = assert_result(&output, CommandOutcome::Failed, 3);
        assert_eq!(result.summary, "the agent run failed");
        assert_eq!(output.stderr, b"the agent run failed\n");
    }
}
