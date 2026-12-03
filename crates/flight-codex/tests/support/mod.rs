#![allow(dead_code)]
use flight_core::contract::*;
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
pub struct Folder(pub PathBuf);
impl Folder {
    pub fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "flight-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    pub fn file(&self, name: &str, text: impl AsRef<[u8]>, mode: u32) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub fn task(folder: &Path) -> Task {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../../contract/v1/14-review-task.json")).unwrap();
    let mut task: Task = serde_json::from_value(fixture["value"].clone()).unwrap();
    task.workdir = folder.to_str().unwrap().into();
    task.fetched.clear();
    task.note.as_mut().unwrap().text = "sk-planted-note".into();
    task
}
pub fn execute(binary: &str, bin_folder: &Folder, task: &Task, args: &[&str]) -> Output {
    let mut child = Command::new(binary)
        .args(args)
        .env("PATH", &bin_folder.0)
        .env("FLIGHT_TEST_TOKEN", "tok-planted-environment")
        .env("TMPDIR", &bin_folder.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&encode_task(task).unwrap())
        .unwrap();
    child.wait_with_output().unwrap()
}
pub fn assert_result(output: &Output, status: CommandOutcome, code: i32) -> CommandResult {
    assert_eq!(output.status.code(), Some(code));
    let result = decode_result(&output.stdout, Action::PrReview).unwrap();
    assert_eq!(result.status, status);
    assert_eq!(output.stdout.last(), Some(&b'\n'));
    result
}
pub fn assert_fenced(note: &str, prompt: &str) {
    let open = prompt
        .lines()
        .find(|line| line.starts_with("<<<UNTRUSTED ") && line.ends_with("request_note>>>"))
        .unwrap();
    let nonce = open.split_whitespace().nth(1).unwrap();
    let close = format!("<<<END UNTRUSTED {nonce}>>>");
    let start = prompt.find(open).unwrap();
    let end = prompt[start..].find(&close).unwrap() + start;
    let text = prompt.find(note).unwrap();
    assert!(start < text && text < end);
}
