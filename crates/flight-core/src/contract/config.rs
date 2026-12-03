use super::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub member: String,
    pub room: Vec<RoomConfig>,
    pub flight: Vec<FlightConfig>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoomConfig {
    pub id: String,
    #[serde(default)]
    pub network: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlightConfig {
    pub name: String,
    #[serde(rename = "match")]
    pub matches: MatchRule,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub post: PostMode,
    #[serde(default, skip_serializing_if = "is_default")]
    pub limits: Limits,
}
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostMode {
    #[default]
    Held,
    Direct,
    Command,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchRule {
    pub action: Action,
    pub room: String,
    pub from: Vec<FromRule>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FromRule {
    pub host: String,
    pub name: String,
    #[serde(default)]
    pub fingerprint: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default = "default_minutes")]
    pub minutes: u32,
    #[serde(default = "default_wait_minutes")]
    pub wait_minutes: u32,
    #[serde(default = "default_per_day")]
    pub per_day: u32,
    #[serde(default = "default_queue")]
    pub queue: u32,
}
fn default_minutes() -> u32 {
    15
}
fn default_wait_minutes() -> u32 {
    30
}
fn default_per_day() -> u32 {
    10
}
fn default_queue() -> u32 {
    5
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            minutes: 15,
            wait_minutes: 30,
            per_day: 10,
            queue: 5,
        }
    }
}

impl Limits {
    pub fn validate(&self) -> Result<(), ContractError> {
        check(
            (1..=240).contains(&self.minutes)
                && (1..=1440).contains(&self.wait_minutes)
                && (1..=1000).contains(&self.per_day)
                && self.queue <= 100,
            "a limit out of range",
        )
    }
}
impl Config {
    /// Validate only the structure, without filesystem access or room matching.
    pub fn validate(&self) -> Result<(), ContractError> {
        check(is_name(&self.member), "not a name")?;
        check(
            self.room.len() <= ROOMS_MAX && self.flight.len() <= FLIGHTS_MAX,
            "too many items",
        )?;
        let mut rooms = std::collections::HashSet::new();
        for room in &self.room {
            check(is_room_id(&room.id), "not a room id")?;
            check(rooms.insert(&room.id), "a duplicate name")?;
            if let Some(network) = &room.network {
                check(is_network_id(network), "not a network id")?;
            }
        }
        let mut names = std::collections::HashSet::new();
        for flight in &self.flight {
            check(is_name(&flight.name), "not a name")?;
            check(names.insert(&flight.name), "a duplicate name")?;
            check(is_room_id(&flight.matches.room), "not a room id")?;
            check(!flight.matches.from.is_empty(), "not a requester rule")?;
            check(
                flight.matches.from.len() <= FROM_MAX
                    && flight.repos.len() <= REPOS_MAX
                    && flight.env.len() <= ENV_MAX_NAMES,
                "too many items",
            )?;
            for from in &flight.matches.from {
                check(is_name(&from.host) && is_name(&from.name), "not a name")?;
                if let Some(fingerprint) = &from.fingerprint {
                    check(is_fingerprint(fingerprint), "not a fingerprint")?;
                }
            }
            let mut repos = std::collections::HashSet::new();
            for repo in &flight.repos {
                check(is_repository(repo), "not a repository")?;
                check(repos.insert(repo.to_ascii_lowercase()), "a duplicate name")?;
            }
            check(
                (1..=COMMAND_MAX_ARGS).contains(&flight.command.len())
                    && flight.command.iter().all(|arg| {
                        (1..=COMMAND_ARG_MAX_BYTES).contains(&arg.len()) && !arg.contains('\0')
                    }),
                "not a command",
            )?;
            let mut env = std::collections::HashSet::new();
            for name in &flight.env {
                check(is_variable_name(name), "not a variable name")?;
                check(env.insert(name), "a duplicate name")?;
            }
            if let Some(allow) = &flight.allow {
                check(is_relative_path(allow), "not a relative path")?;
            }
            flight.limits.validate()?;
        }
        // The next step checks command[0] is absolute, the config file's mode and owner,
        // allow canonicalized inside the config folder, match.room in the room list,
        // and refusal of network rooms.
        Ok(())
    }
}

/// The only safe way to read a config from JSON: shape walk, strict raw JSON decode,
/// and validation. The TOML reader applies `CONFIG_MAX_BYTES`; this JSON door has no cap of its own.
pub fn decode_config_json(bytes: &[u8]) -> Result<Config, ContractError> {
    let value: serde_json::Value = serde_json::from_slice(bytes)?;
    decode::check_shape(&value)?;
    let config: Config = serde_json::from_slice(bytes)?;
    config.validate()?;
    Ok(config)
}
