use crate::contract::{Config, ContractError};
use std::{
    ffi::OsStr,
    fmt,
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
pub const CONFIG_FILE_NAME: &str = "flights.toml";
pub const CONFIG_MAX_BYTES: usize = 1_048_576;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigError(&'static str);
impl ConfigError {
    pub fn phrase(&self) -> &'static str {
        self.0
    }
}
impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ConfigError {}
impl From<ContractError> for ConfigError {
    fn from(e: ContractError) -> Self {
        Self(e.phrase())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Linux,
}
impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }
}
/// Resolve the config folder from supplied values, without reading the environment.
pub fn config_dir_for(
    platform: Platform,
    home: Option<&OsStr>,
    xdg: Option<&OsStr>,
) -> Result<PathBuf, ConfigError> {
    let home = home
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or(ConfigError("no home folder"))?;
    Ok(match platform {
        Platform::MacOs => home.join("Library/Application Support/flight"),
        Platform::Linux => xdg
            .map(Path::new)
            .filter(|p| p.is_absolute())
            .map_or_else(|| home.join(".config/flight"), |p| p.join("flight")),
    })
}
/// Resolve the config folder from this process's environment.
pub fn config_dir() -> Result<PathBuf, ConfigError> {
    config_dir_for(
        Platform::current(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
    )
}
/// Resolve the state folder from supplied values, without reading the environment.
pub fn state_dir_for(
    platform: Platform,
    home: Option<&OsStr>,
    xdg_state: Option<&OsStr>,
) -> Result<PathBuf, ConfigError> {
    let home = home
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or(ConfigError("no home folder"))?;
    Ok(match platform {
        Platform::MacOs => home.join(".local/state/flight"),
        Platform::Linux => xdg_state
            .map(Path::new)
            .filter(|p| p.is_absolute())
            .map_or_else(|| home.join(".local/state/flight"), |p| p.join("flight")),
    })
}
/// Resolve the state folder from this process's environment.
pub fn state_dir() -> Result<PathBuf, ConfigError> {
    state_dir_for(
        Platform::current(),
        std::env::var_os("HOME").as_deref(),
        std::env::var_os("XDG_STATE_HOME").as_deref(),
    )
}
/// Decode bounded TOML through the contract decoder and check runnable flights.
pub fn parse_config(bytes: &[u8]) -> Result<Config, ConfigError> {
    if bytes.len() > CONFIG_MAX_BYTES {
        return Err(ConfigError("the config is too large"));
    }
    let invalid = || ConfigError("not valid TOML");
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let table: toml::Table = toml::from_str(text).map_err(|_| invalid())?;
    if table.values().any(has_unsupported_value) {
        return Err(invalid());
    }
    let value = serde_json::to_value(&table).map_err(|_| invalid())?;
    let json = serde_json::to_vec(&value).map_err(|_| invalid())?;
    let config = crate::contract::decode_config_json(&json)?;
    for flight in &config.flight {
        if !crate::contract::is_absolute_path(&flight.command[0]) {
            return Err(ConfigError("not a command"));
        }
        if !config.room.iter().any(|r| r.id == flight.matches.room) {
            return Err(ConfigError("an unknown room"));
        }
    }
    if config.room.iter().any(|r| r.network.is_some()) {
        return Err(ConfigError("a network room is not taken yet"));
    }
    Ok(config)
}
fn has_unsupported_value(value: &toml::Value) -> bool {
    match value {
        toml::Value::Float(_) | toml::Value::Datetime(_) => true,
        toml::Value::Array(values) => values.iter().any(has_unsupported_value),
        toml::Value::Table(table) => table.values().any(has_unsupported_value),
        _ => false,
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    pub dir: PathBuf,
    pub config: Config,
    /// Paths checked at load. Every later read must reopen with `open_private_file`,
    /// never with a plain open.
    pub allow: Vec<Option<PathBuf>>,
}
/// Read the config and check its files against the given owner.
pub fn load_config_owned_by(dir: &Path, uid: u32) -> Result<LoadedConfig, ConfigError> {
    let dir = fs::canonicalize(dir).map_err(|_| ConfigError("the config folder is missing"))?;
    let invalid = ConfigError("the config folder is not the person's");
    let meta = fs::symlink_metadata(&dir).map_err(|_| invalid)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(invalid);
    }
    let private = "the config is not the person's private file";
    let file = open_private_file(&dir.join(CONFIG_FILE_NAME), uid).map_err(|e| {
        ConfigError(if e.phrase() == "the file is missing" {
            "the config is missing"
        } else {
            private
        })
    })?;
    let mut bytes = Vec::new();
    file.take((CONFIG_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ConfigError(private))?;
    let config = parse_config(&bytes)?;
    let mut allow = Vec::with_capacity(config.flight.len());
    for flight in &config.flight {
        let path = if let Some(path) = &flight.allow {
            let path = fs::canonicalize(dir.join(path))
                .map_err(|_| ConfigError("the allowlist is missing"))?;
            if path == dir || !path.starts_with(&dir) {
                return Err(ConfigError("the allowlist is outside the config folder"));
            }
            let invalid = ConfigError("the allowlist folder is not the person's");
            let parent = path.parent().ok_or(invalid)?;
            let relative = parent.strip_prefix(&dir).map_err(|_| invalid)?;
            let mut folder = dir.clone();
            for component in relative.components() {
                folder.push(component);
                let meta = fs::symlink_metadata(&folder).map_err(|_| invalid)?;
                if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
                    return Err(invalid);
                }
            }
            open_private_file(&path, uid)
                .map_err(|_| ConfigError("the allowlist is not the person's private file"))?;
            Some(path)
        } else {
            None
        };
        allow.push(path);
    }
    Ok(LoadedConfig { dir, config, allow })
}
/// Open a private regular file and check its opened handle.
/// A path checked at load must be reopened with this function for every later read,
/// never with a plain open.
pub fn open_private_file(path: &Path, uid: u32) -> Result<File, ConfigError> {
    let missing = "the file is missing";
    let private = "the file is not the person's private file";
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| {
            ConfigError(if e.kind() == std::io::ErrorKind::NotFound {
                missing
            } else {
                private
            })
        })?;
    let meta = file.metadata().map_err(|_| ConfigError(private))?;
    if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o7077 != 0 {
        return Err(ConfigError(private));
    }
    Ok(file)
}
/// Read the config as the current effective user.
pub fn load_config(dir: &Path) -> Result<LoadedConfig, ConfigError> {
    load_config_owned_by(dir, effective_uid())
}
/// Return the current process effective user id.
pub fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}
