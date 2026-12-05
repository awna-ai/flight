use flight_core::{
    agent::AgentError,
    config::{effective_uid, open_private_file},
    contract::is_plain_text,
};
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path};

pub const ALLOWLIST_MAX_BYTES: usize = 65_536;
#[derive(Debug)]
pub struct CheckedAllowlist {
    pub tools: String,
    pub settings: String,
    permissions: Permissions,
}
impl CheckedAllowlist {
    /// Return allow, deny and ask rules, preserving each list's file order.
    pub fn rules(&self) -> [&[String]; 3] {
        [
            &self.permissions.allow,
            &self.permissions.deny,
            &self.permissions.ask,
        ]
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allowlist {
    #[serde(default, rename = "$schema")]
    _schema: String,
    permissions: Permissions,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
    #[serde(default)]
    ask: Vec<String>,
}
#[derive(Serialize)]
struct Settings<'a> {
    permissions: &'a Permissions,
}
fn tool_name(rule: &str) -> Result<&str, AgentError> {
    let invalid = AgentError::refused("the allowlist holds an invalid rule");
    if !(1..=1024).contains(&rule.len()) || !is_plain_text(rule) || rule.contains(['\n', '\t']) {
        return Err(invalid);
    }
    let name = match rule.split_once('(') {
        Some((name, _)) if rule.ends_with(')') => name,
        Some(_) => return Err(invalid),
        None => rule,
    };
    if name.starts_with("mcp__") {
        return Err(AgentError::refused(
            "the allowlist names an MCP tool; this command runs none",
        ));
    }
    if name.eq_ignore_ascii_case("Skill") {
        return Err(AgentError::refused("the allowlist names the skill tool"));
    }
    if name.eq_ignore_ascii_case("default")
        || !(1..=64).contains(&name.len())
        || !name.as_bytes()[0].is_ascii_alphabetic()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(invalid);
    }
    Ok(name)
}

/// Reopen the private file once, then pass only the checked permission rules.
pub fn read_allowlist(path: &Path) -> Result<CheckedAllowlist, AgentError> {
    let file =
        open_private_file(path, effective_uid()).map_err(|e| AgentError::refused(e.phrase()))?;
    let mut bytes = Vec::new();
    file.take((ALLOWLIST_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| AgentError::refused("the allowlist could not be read"))?;
    if bytes.len() > ALLOWLIST_MAX_BYTES {
        return Err(AgentError::refused("the allowlist is too large"));
    }
    let checked: Allowlist = serde_json::from_slice(&bytes).map_err(|error| {
        AgentError::refused(if error.to_string().starts_with("unknown field") {
            "the allowlist holds more than permission rules"
        } else {
            "the allowlist is not valid JSON"
        })
    })?;
    let permissions = checked.permissions;
    for rules in [&permissions.allow, &permissions.deny, &permissions.ask] {
        if rules.len() > 256 {
            return Err(AgentError::refused("the allowlist holds an invalid rule"));
        }
        for rule in rules {
            tool_name(rule)?;
        }
    }
    let mut names = Vec::new();
    for rule in &permissions.allow {
        let name = tool_name(rule)?;
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let tools = names.join(",");
    let settings = serde_json::to_string(&Settings {
        permissions: &permissions,
    })
    .map_err(|_| AgentError::refused("the allowlist is not valid JSON"))?;
    Ok(CheckedAllowlist {
        tools,
        settings,
        permissions,
    })
}
