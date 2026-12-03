use flight_core::agent::{AgentError, prompt::fresh_nonce};
use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

pub(crate) struct OutputFolder(PathBuf);
impl OutputFolder {
    pub(crate) fn new() -> Result<Self, AgentError> {
        let path = std::env::temp_dir().join(format!("flight-codex-{}", fresh_nonce()?));
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| AgentError::failed("the agent output folder could not be created"))?;
        Ok(Self(path))
    }
    pub(crate) fn last_message(&self) -> PathBuf {
        self.0.join("last-message.txt")
    }
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for OutputFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.path());
    }
}
