#![allow(dead_code)]
use flight_core::contract::*;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
pub struct Folder(pub PathBuf);
impl Folder {
    pub fn new() -> Self {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/wr24-evidence");
        fs::create_dir_all(&base).unwrap();
        let path = base.join(format!(
            "core-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
pub fn task() -> Task {
    let value: serde_json::Value =
        serde_json::from_str(include_str!("../../../..//contract/v1/14-review-task.json")).unwrap();
    serde_json::from_value(value["value"].clone()).unwrap()
}
