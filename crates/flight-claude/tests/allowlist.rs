mod support;
use flight_claude::{ALLOWLIST_MAX_BYTES, read_allowlist};
use flight_core::agent::Outcome;
use std::os::unix::fs::symlink;
use support::Folder;
fn refusal(text: impl AsRef<[u8]>, phrase: &str) {
    let folder = Folder::new();
    let path = folder.file("allow.json", text, 0o600);
    let error = read_allowlist(&path).unwrap_err();
    assert_eq!(error.outcome, Outcome::Refused);
    assert_eq!(error.phrase, phrase);
}
macro_rules! refused {
    ($name:ident, $text:expr, $phrase:literal) => {
        #[test]
        fn $name() {
            refusal($text, $phrase);
        }
    };
}
refused!(
    hook_key,
    r#"{"permissions":{},"hooks":{}}"#,
    "the allowlist holds more than permission rules"
);
refused!(
    default_mode,
    r#"{"permissions":{"defaultMode":"default"}}"#,
    "the allowlist holds more than permission rules"
);
refused!(
    additional_directories,
    r#"{"permissions":{},"additionalDirectories":[]}"#,
    "the allowlist holds more than permission rules"
);
refused!(
    unknown_nested_key,
    r#"{"permissions":{"env":{}}}"#,
    "the allowlist holds more than permission rules"
);
refused!(malformed_json, "{", "the allowlist is not valid JSON");
refused!(
    wrong_type,
    r#"{"permissions":{"allow":1}}"#,
    "the allowlist is not valid JSON"
);
refused!(missing_permissions, "{}", "the allowlist is not valid JSON");
refused!(
    skill,
    r#"{"permissions":{"allow":["Skill"]}}"#,
    "the allowlist names the skill tool"
);
refused!(
    lowercase_skill,
    r#"{"permissions":{"deny":["skill"]}}"#,
    "the allowlist names the skill tool"
);
refused!(
    mcp_tool,
    r#"{"permissions":{"ask":["mcp__x__y"]}}"#,
    "the allowlist names an MCP tool; this command runs none"
);
refused!(
    unclosed_rule,
    r#"{"permissions":{"allow":["Read(./**"]}}"#,
    "the allowlist holds an invalid rule"
);
refused!(
    newline_rule,
    r#"{"permissions":{"allow":["Read\n"]}}"#,
    "the allowlist holds an invalid rule"
);
refused!(
    tab_rule,
    r#"{"permissions":{"allow":["Read\t"]}}"#,
    "the allowlist holds an invalid rule"
);
refused!(
    empty_rule,
    r#"{"permissions":{"allow":[""]}}"#,
    "the allowlist holds an invalid rule"
);
refused!(
    invalid_tool_name,
    r#"{"permissions":{"allow":["9Read"]}}"#,
    "the allowlist holds an invalid rule"
);
refused!(
    too_many_rules,
    serde_json::to_vec(&serde_json::json!({"permissions":{"allow":vec!["Read";257]}})).unwrap(),
    "the allowlist holds an invalid rule"
);
refused!(
    too_long_rule,
    serde_json::to_vec(&serde_json::json!({"permissions":{"allow":["R".repeat(1025)]}})).unwrap(),
    "the allowlist holds an invalid rule"
);
refused!(
    too_large,
    vec![b' '; ALLOWLIST_MAX_BYTES + 1],
    "the allowlist is too large"
);
#[test]
fn group_readable_file() {
    let folder = Folder::new();
    let path = folder.file("allow.json", r#"{"permissions":{}}"#, 0o640);
    let error = read_allowlist(&path).unwrap_err();
    assert_eq!(error.outcome, Outcome::Refused);
    assert_eq!(error.phrase, "the file is not the person's private file");
}
#[test]
fn symlink_file() {
    let folder = Folder::new();
    let path = folder.file("target.json", r#"{"permissions":{}}"#, 0o600);
    let link = folder.0.join("allow.json");
    symlink(path, &link).unwrap();
    let error = read_allowlist(&link).unwrap_err();
    assert_eq!(error.outcome, Outcome::Refused);
    assert_eq!(error.phrase, "the file is not the person's private file");
}
#[test]
fn checked_rules_are_the_exact_settings_and_distinct_tools() {
    let folder = Folder::new();
    let path = folder.file("allow.json", r#"{"$schema":"ignored","permissions":{"allow":["Read","Grep(./**)","Read(./docs/**)"],"deny":["Read(./secrets/**)"],"ask":[]}}"#, 0o600);
    let checked = read_allowlist(&path).unwrap();
    assert_eq!(checked.tools, "Read,Grep");
    assert_eq!(
        checked.settings,
        r#"{"permissions":{"allow":["Read","Grep(./**)","Read(./docs/**)"],"deny":["Read(./secrets/**)"],"ask":[]}}"#
    );
}
#[test]
fn omitted_lists_default_empty() {
    let folder = Folder::new();
    let path = folder.file("allow.json", r#"{"permissions":{}}"#, 0o600);
    let checked = read_allowlist(&path).unwrap();
    assert_eq!(checked.tools, "");
    assert_eq!(
        checked.settings,
        r#"{"permissions":{"allow":[],"deny":[],"ask":[]}}"#
    );
}

#[test]
fn schema_must_be_a_string_when_present() {
    refusal(
        r#"{"$schema":null,"permissions":{}}"#,
        "the allowlist is not valid JSON",
    );
}

#[test]
fn default_tool_is_refused_in_every_list() {
    for list in ["allow", "deny", "ask"] {
        for name in ["default", "Default", "default(./**)", "Default(./**)"] {
            refusal(
                serde_json::to_vec(&serde_json::json!({"permissions":{list:[name]}})).unwrap(),
                "the allowlist holds an invalid rule",
            );
        }
    }
}
refused!(
    api_key_helper,
    r#"{"permissions":{},"apiKeyHelper":"helper"}"#,
    "the allowlist holds more than permission rules"
);
refused!(
    environment_key,
    r#"{"permissions":{},"env":{}}"#,
    "the allowlist holds more than permission rules"
);
refused!(
    mcp_servers,
    r#"{"permissions":{},"mcpServers":{}}"#,
    "the allowlist holds more than permission rules"
);
refused!(
    permission_additional_directories,
    r#"{"permissions":{"additionalDirectories":[]}}"#,
    "the allowlist holds more than permission rules"
);
