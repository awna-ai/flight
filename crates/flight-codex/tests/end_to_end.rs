mod support;
use flight_core::contract::CommandOutcome;
use std::fs;
use support::*;
const BINARY: &str = env!("CARGO_BIN_EXE_flight-codex");
fn fake(bin: &Folder, recorded: &Folder, tail: &str) {
    bin.file("codex", format!("#!/bin/sh\nprintf '%s\\n' 'planted-agent-stderr' >&2\nprintf '%s\\n' \"$@\" > '{}/argv'\n/bin/cat > '{}/stdin'\nlast=''\nwhile [ \"$#\" -gt 0 ]; do\n  if [ \"$1\" = '-o' ]; then shift; last=$1; fi\n  shift\ndone\nprintf '%s\\n' \"$last\" > '{}/last-path'\n{}\n", recorded.0.display(), recorded.0.display(),recorded.0.display(),tail),0o700);
}
fn assert_cleaned(recorded: &Folder, work: &Folder, bin: &Folder) {
    let last = fs::read_to_string(recorded.0.join("last-path")).unwrap();
    let last = std::path::Path::new(last.trim());
    assert_eq!(last.file_name().unwrap(), "last-message.txt");
    let folder = last.parent().unwrap();
    assert_ne!(folder, work.0);
    assert_eq!(folder.parent().unwrap(), bin.0);
    assert!(
        folder
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("flight-codex-")
    );
    assert!(!folder.exists(), "temporary output folder must be removed");
}
#[test]
fn planted_text_stays_in_fenced_stdin_and_environment_stays_out_of_argv() {
    let bin = Folder::new();
    let recorded = Folder::new();
    let work = Folder::new();
    fake(
        &bin,
        &recorded,
        r#"printf '%s\n' '{"body":"ok","comments":[]}' > "$last"
printf '%s\n' 'ignored stdout'"#,
    );
    let output = execute(
        BINARY,
        &bin,
        &task(&work.0),
        &["--model", "model:1[latest]"],
    );
    let result = assert_result(&output, CommandOutcome::Done, 0);
    assert_eq!(result.review.unwrap().body, "ok");
    assert!(output.stderr.is_empty());
    let argv = fs::read_to_string(recorded.0.join("argv")).unwrap();
    assert!(!argv.contains("tok-planted-environment"));
    assert!(!argv.contains("sk-planted-note"));
    assert!(argv.contains("--sandbox\nread-only\n"));
    assert!(argv.ends_with("-\n"));
    assert_fenced(
        "sk-planted-note",
        &fs::read_to_string(recorded.0.join("stdin")).unwrap(),
    );
    assert_cleaned(&recorded, &work, &bin);
}
#[test]
fn failed_child_yields_fixed_failure_and_cleans_folder() {
    let bin = Folder::new();
    let recorded = Folder::new();
    let work = Folder::new();
    fake(&bin, &recorded, "exit 1");
    let output = execute(BINARY, &bin, &task(&work.0), &[]);
    let result = assert_result(&output, CommandOutcome::Failed, 3);
    assert_eq!(result.summary, "the agent run failed");
    assert_eq!(output.stderr, b"the agent run failed\n");
    assert_cleaned(&recorded, &work, &bin);
}
#[test]
fn allowlist_refused_before_child_starts() {
    let bin = Folder::new();
    let recorded = Folder::new();
    let work = Folder::new();
    fake(&bin, &recorded, "exit 1");
    let mut task = task(&work.0);
    task.allow = Some(work.0.join("allow.json").to_str().unwrap().into());
    let output = execute(BINARY, &bin, &task, &[]);
    let result = assert_result(&output, CommandOutcome::Refused, 2);
    assert_eq!(
        result.summary,
        "this command takes no allowlist: its agent cannot hold a run to a tool list"
    );
    assert!(!recorded.0.join("argv").exists());
    assert!(
        fs::read_dir(&bin.0)
            .unwrap()
            .all(|entry| entry.unwrap().file_name() == "codex")
    );
}
#[test]
fn missing_or_empty_last_message_yields_fixed_failure_and_cleans_folder() {
    for tail in ["exit 0", ": > \"$last\""] {
        let bin = Folder::new();
        let recorded = Folder::new();
        let work = Folder::new();
        fake(&bin, &recorded, tail);
        let output = execute(BINARY, &bin, &task(&work.0), &[]);
        let result = assert_result(&output, CommandOutcome::Failed, 3);
        assert_eq!(result.summary, "the agent run failed");
        assert_eq!(output.stderr, b"the agent run failed\n");
        assert_cleaned(&recorded, &work, &bin);
    }
}
