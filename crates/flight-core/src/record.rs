use crate::config::effective_uid;
use crate::run::{Ran, RunError, RunKey, RunStatus, StateDir};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordStatus {
    Started,
    Done,
    Refused,
    Failed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRecord {
    pub version: u32,
    pub room: String,
    pub seq: u64,
    pub flight: String,
    pub started: u64,
    pub ended: Option<u64>,
    pub status: RecordStatus,
    pub reason: Option<String>,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
}
use crate::contract::is_name;
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
};
pub struct Records {
    state: PathBuf,
}
impl Records {
    pub fn list(&self, limit: usize) -> Result<Vec<RunRecord>, RunError> {
        let mut records = Vec::new();
        let entries = match fs::read_dir(self.state.join("runs")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(records),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(RunKey::from_file_stem)
            else {
                continue;
            };
            if let Ok(Some(record)) = self.get(&key) {
                records.push(record);
            }
        }
        records.sort_by_key(|record| std::cmp::Reverse((record.started, record.seq)));
        records.truncate(limit);
        Ok(records)
    }
    pub fn new(state: &StateDir) -> Self {
        Self {
            state: state.path().to_owned(),
        }
    }
    /// Skips damaged records and leaves them in place: begin still refuses the request,
    /// and started_since still counts it toward the daily limit while the file's
    /// modification time is inside the window.
    pub fn unfinished(&self) -> Result<Vec<(RunKey, RunRecord)>, RunError> {
        self.scan_unfinished().map(|(records, _)| records)
    }
    pub fn damaged_count(&self) -> Result<usize, RunError> {
        self.scan_unfinished().map(|(_, damaged)| damaged)
    }
    fn scan_unfinished(&self) -> Result<(Vec<(RunKey, RunRecord)>, usize), RunError> {
        let mut damaged = 0;
        let mut unfinished = Vec::new();
        for entry in fs::read_dir(self.state.join("runs"))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(RunKey::from_file_stem)
            else {
                continue;
            };
            let Ok(Some(record)) = self.get(&key) else {
                damaged += 1;
                continue;
            };
            if record.ended.is_none() {
                unfinished.push((key, record));
            }
        }
        Ok((unfinished, damaged))
    }
    fn path(&self, key: &RunKey) -> PathBuf {
        self.state
            .join("runs")
            .join(format!("{}.json", key.file_stem()))
    }
    pub fn begin(&self, key: &RunKey, flight: &str, now: u64) -> Result<RunRecord, RunError> {
        if !is_name(flight) {
            return Err(RunError("not a name"));
        }
        let record = RunRecord {
            version: 1,
            room: key.room().into(),
            seq: key.seq(),
            flight: flight.into(),
            started: now,
            ended: None,
            status: RecordStatus::Started,
            reason: None,
            exit_code: None,
            signal: None,
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.path(key))
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    RunError("the request already ran")
                } else {
                    e.into()
                }
            })?;
        let bytes =
            serde_json::to_vec(&record).map_err(|_| RunError("the run could not be stored"))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::File::open(self.state.join("runs"))?.sync_all()?;
        Ok(record)
    }
    pub fn finish(&self, record: &RunRecord, ran: &Ran, now: u64) -> Result<RunRecord, RunError> {
        let mut final_record = record.clone();
        final_record.ended = Some(now);
        final_record.exit_code = ran.exit_code;
        final_record.signal = ran.signal;
        final_record.status = match ran.status {
            RunStatus::Done => RecordStatus::Done,
            RunStatus::Refused => RecordStatus::Refused,
            RunStatus::Failed(reason) => {
                final_record.reason = Some(reason.word().into());
                RecordStatus::Failed
            }
        };
        self.store_finished(record, final_record)
    }
    pub fn interrupt(&self, record: &RunRecord, now: u64) -> Result<RunRecord, RunError> {
        let mut final_record = record.clone();
        final_record.ended = Some(now);
        final_record.status = RecordStatus::Failed;
        final_record.reason = Some("interrupted".into());
        final_record.exit_code = None;
        final_record.signal = None;
        self.store_finished(record, final_record)
    }
    fn store_finished(
        &self,
        record: &RunRecord,
        final_record: RunRecord,
    ) -> Result<RunRecord, RunError> {
        if record.status != RecordStatus::Started {
            return Err(RunError("the run is already finished"));
        }
        let key = RunKey::new(&record.room, record.seq)?;
        let current = self.get(&key)?.ok_or(RunError("a run record is damaged"))?;
        if current.status != RecordStatus::Started {
            return Err(RunError("the run is already finished"));
        }
        if current != *record {
            return Err(RunError("a run record is damaged"));
        }
        let bytes = serde_json::to_vec(&final_record)
            .map_err(|_| RunError("the run could not be stored"))?;
        let mut log = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.state.join("runs.log"))
            .map_err(|_| RunError("the run log is not private"))?;
        let meta = log
            .metadata()
            .map_err(|_| RunError("the run log is not private"))?;
        if !meta.is_file() || meta.uid() != effective_uid() || meta.mode() & 0o077 != 0 {
            return Err(RunError("the run log is not private"));
        }
        let temporary = self
            .state
            .join("runs")
            .join(format!(".{}.tmp", key.file_stem()));
        match fs::remove_file(&temporary) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, self.path(&key))?;
        fs::File::open(self.state.join("runs"))?.sync_all()?;
        let mut line = bytes;
        line.push(b'\n');
        log.write_all(&line)?;
        Ok(final_record)
    }
    pub fn get(&self, key: &RunKey) -> Result<Option<RunRecord>, RunError> {
        let damaged = || RunError("a run record is damaged");
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(key))
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(damaged()),
        };
        let meta = file.metadata().map_err(|_| damaged())?;
        if !meta.is_file() || meta.len() > 4096 {
            return Err(damaged());
        }
        let mut bytes = Vec::new();
        file.take(4097)
            .read_to_end(&mut bytes)
            .map_err(|_| damaged())?;
        if bytes.len() > 4096 {
            return Err(damaged());
        }
        let record: RunRecord = serde_json::from_slice(&bytes).map_err(|_| damaged())?;
        if record.version != 1
            || record.room != key.room()
            || record.seq != key.seq()
            || !is_name(&record.flight)
        {
            return Err(damaged());
        }
        Ok(Some(record))
    }
    /// Counts this flight's records started at or after `since_unix_secs`, seconds since the Unix epoch (the unit of
    /// `RunRecord::started`). A damaged record counts toward every flight while its modification time is in the
    /// window.
    pub fn started_since(&self, flight: &str, since_unix_secs: u64) -> Result<u32, RunError> {
        let mut count = 0u32;
        for entry in fs::read_dir(self.state.join("runs"))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".json")) else {
                continue;
            };
            let Some(key) = RunKey::from_file_stem(stem) else {
                continue;
            };
            let counts = match self.get(&key) {
                Ok(Some(record)) => record.flight == flight && record.started >= since_unix_secs,
                _ => {
                    let metadata = fs::symlink_metadata(entry.path())?;
                    metadata.mtime() >= 0 && metadata.mtime() as u64 >= since_unix_secs
                }
            };
            if counts {
                count = count.saturating_add(1);
            }
        }
        Ok(count)
    }
}
