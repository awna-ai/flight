use super::{show::escape_line, write_output};
use flight_core::config::{config_dir, load_config};
use std::{io::Write, path::Path};

pub fn run(stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let loaded = match config_dir().and_then(|dir| load_config(&dir)) {
        Ok(loaded) => loaded,
        Err(error) => {
            write_output(stderr, &format!("flight: {}\n", error.phrase()));
            return 1;
        }
    };
    let mut code = 0;
    for (i, flight) in loaded.config.flight.iter().enumerate() {
        write_output(stdout, &heading(&flight.name, &flight.command[0]));
        if !std::fs::metadata(&flight.command[0]).is_ok_and(|metadata| metadata.is_file()) {
            write_output(stdout, "  warning: the command is not there\n");
        }
        match Path::new(&flight.command[0])
            .file_name()
            .and_then(|name| name.to_str())
        {
            Some("flight-claude") => {
                let Some(path) = &loaded.allow[i] else {
                    write_output(stdout, "  allowlist: none, so no tools\n");
                    continue;
                };
                match flight_claude::read_allowlist(path) {
                    Err(error) => {
                        write_output(stdout, &format!("  refused: {}\n", error.phrase));
                        code = 1;
                    }
                    Ok(checked) => {
                        if let Some(allow) = &flight.allow {
                            write_output(stdout, &rule_line("allowlist:", allow));
                        }
                        let rules = checked.rules();
                        for (label, list) in ["allow", "deny", "ask"].into_iter().zip(rules) {
                            for rule in list {
                                write_output(stdout, &rule_line(label, rule));
                            }
                        }
                        for rule in rules[0] {
                            if let Some(reason) = broad(rule) {
                                write_output(stdout, &warning_line(rule, reason));
                            }
                        }
                    }
                }
            }
            Some("flight-codex") if flight.allow.is_some() => {
                write_output(stdout, "  refused: this command takes no allowlist\n");
                code = 1;
            }
            Some("flight-codex") => {
                write_output(stdout, "  allowlist: none; this command takes none\n")
            }
            _ => write_output(stdout, "  not inspected\n"),
        }
    }
    code
}

fn heading(name: &str, command: &str) -> String {
    format!("{}: {}\n", escape_line(name), escape_line(command))
}
fn rule_line(label: &str, rule: &str) -> String {
    format!("  {} {}\n", escape_line(label), escape_line(rule))
}
fn warning_line(rule: &str, reason: &str) -> String {
    format!(
        "  warning: {}: {}\n",
        escape_line(rule),
        escape_line(reason)
    )
}

fn broad(rule: &str) -> Option<&'static str> {
    let (tool, spec) = match rule.split_once('(') {
        Some((tool, rest)) => (tool, Some(rest.strip_suffix(')')?)),
        None => (rule, None),
    };
    let tool = tool.to_ascii_lowercase();
    let tool = tool.as_str();
    let spec = spec.map(|value| value.trim_matches(|c: char| c.is_ascii_whitespace()));
    if matches!(tool, "bash" | "monitor" | "powershell") {
        return Some(
            if spec.is_none_or(|value| value.chars().all(|c| matches!(c, '*' | ':' | ' '))) {
                "runs any shell command"
            } else {
                "runs shell commands, which can reach past the allowlist"
            },
        );
    }
    if matches!(tool, "webfetch" | "websearch" | "webbrowser") {
        return Some("reaches the network, so content can leave with no hold");
    }
    if !matches!(
        tool,
        "read"
            | "grep"
            | "glob"
            | "ls"
            | "notebookread"
            | "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "todowrite"
    ) {
        return Some("a tool this check does not know, so it is not inspected");
    }
    let spec = spec?;
    let home = spec.starts_with('~');
    let outside = spec.starts_with('/') || spec.split('/').any(|part| part == "..");
    match tool {
        "edit" | "write" | "multiedit" | "notebookedit" if home => {
            Some("writes in the home folder, where a provider's credentials live")
        }
        "edit" | "write" | "multiedit" | "notebookedit" if outside => {
            Some("writes outside the working folder")
        }
        "read" | "grep" | "glob" | "ls" | "notebookread" if home => {
            Some("reads the home folder, where a provider's credentials live")
        }
        "read" | "grep" | "glob" | "ls" | "notebookread" if outside => {
            Some("reads outside the working folder")
        }
        "read" | "grep" | "glob" | "ls" | "notebookread" if credentials(spec) => {
            Some("reads a credentials path")
        }
        "edit" | "write" | "multiedit" | "notebookedit" if credentials(spec) => {
            Some("writes a credentials path")
        }
        _ => None,
    }
}
fn credentials(spec: &str) -> bool {
    let lower = spec.to_ascii_lowercase();
    let parts: Vec<_> = lower.split('/').collect();
    parts.iter().any(|part| {
        matches!(
            *part,
            ".ssh"
                | ".aws"
                | ".gnupg"
                | ".netrc"
                | ".docker"
                | ".kube"
                | ".npmrc"
                | ".pgpass"
                | ".pypirc"
        ) || part.starts_with(".env")
            || part.starts_with("id_")
            || part.ends_with(".pem")
            || part.ends_with(".key")
            || part.contains("credential")
            || part.contains("secret")
    }) || parts.windows(2).any(|pair| pair == [".config", "gh"])
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn printed_lines_escape_every_argument() {
        let input = "\u{1b}\u{202e}\\";
        for line in [
            heading(input, input),
            rule_line(input, input),
            warning_line(input, input),
        ] {
            assert!(!line.contains('\u{1b}'), "raw escape");
            assert!(!line.contains('\u{202e}'), "raw direction control");
            assert_eq!(line.matches("\\\\").count(), 2, "backslashes: {line}");
        }
    }
    #[test]
    fn broad_shell_rules() {
        for rule in [
            "Bash",
            "Bash(*)",
            "Bash(:*)",
            "Bash(*:*)",
            "Bash(**)",
            "Bash(* *)",
            "Monitor",
            "Monitor(*)",
            "PowerShell(*:*)",
            "bash(*)",
        ] {
            assert_eq!(broad(rule), Some("runs any shell command"), "{rule}");
        }
    }
    #[test]
    fn broad_path_rules() {
        for (tools, verb) in [
            (
                &["Edit", "Write", "MultiEdit", "NotebookEdit"][..],
                "writes",
            ),
            (
                &["Read", "Grep", "Glob", "LS", "NotebookRead", "read"][..],
                "reads",
            ),
        ] {
            for tool in tools {
                for (path, reason) in [
                    (
                        "~/file",
                        if verb == "writes" {
                            "writes in the home folder, where a provider's credentials live".into()
                        } else {
                            "reads the home folder, where a provider's credentials live".into()
                        },
                    ),
                    ("/file", format!("{verb} outside the working folder")),
                    ("src/../file", format!("{verb} outside the working folder")),
                    ("..", format!("{verb} outside the working folder")),
                ] {
                    assert_eq!(broad(&format!("{tool}({path})")), Some(reason.as_str()));
                }
            }
        }
    }
    #[test]
    fn shell_and_network_rules() {
        for rule in ["Bash(git diff:*)", "Bash(echo)", "Monitor(tail -f log)"] {
            assert_eq!(
                broad(rule),
                Some("runs shell commands, which can reach past the allowlist"),
                "{rule}"
            );
        }
    }
    #[test]
    fn network_rules() {
        for rule in [
            "WebFetch",
            "WebSearch",
            "WebFetch(example.com)",
            "WebSearch(query)",
            "WebBrowser",
            "WebBrowser(example.com)",
            "WEBSEARCH",
        ] {
            assert_eq!(
                broad(rule),
                Some("reaches the network, so content can leave with no hold"),
                "{rule}"
            );
        }
    }
    #[test]
    fn credentials_and_spaces() {
        for (tools, verb) in [
            (&["Read", "Grep", "Glob", "LS"][..], "reads"),
            (
                &["Edit", "Write", "MultiEdit", "NotebookEdit"][..],
                "writes",
            ),
        ] {
            for tool in tools {
                for path in [
                    ".ssh/key",
                    "src/.AWS/key",
                    ".gnupg",
                    ".netrc",
                    ".docker/config",
                    ".kube/config",
                    ".config/GH/hosts",
                    "src/credentials.json",
                    "src/SECRET.txt",
                ] {
                    assert_eq!(
                        broad(&format!("{tool}( \t{path} )")),
                        Some(format!("{verb} a credentials path").as_str()),
                        "{tool}: {path}"
                    );
                }
            }
        }
        assert_eq!(broad("Read( ~/x)"), broad("Read(~/x)"));
        assert_eq!(broad("Write( /x )"), broad("Write(/x)"));
        assert_eq!(broad("Bash( :* )"), Some("runs any shell command"));
        for path in ["src/.ssh-backup/key", "src/.config/other/gh", "src/file"] {
            assert_eq!(broad(&format!("Read({path})")), None);
        }
    }
    #[test]
    fn narrow_rules() {
        for rule in [
            "Read",
            "Read(src/**)",
            "Edit(src/a.rs)",
            "Read(src/.../file)",
            "TodoWrite",
            "NotebookRead(src/a)",
        ] {
            assert_eq!(broad(rule), None);
        }
    }
    #[test]
    fn more_credentials_names() {
        for path in [
            "src/.NPMRC",
            "src/.PGPASS",
            "src/.PYPIRC",
            "src/.ENV",
            "src/.Env.local",
            "src/ID_rsa",
            "src/client.PEM",
            "src/client.KEY",
        ] {
            for (tool, reason) in [
                ("Read", "reads a credentials path"),
                ("NotebookRead", "reads a credentials path"),
                ("Write", "writes a credentials path"),
            ] {
                assert_eq!(
                    broad(&format!("{tool}({path})")),
                    Some(reason),
                    "{tool}: {path}"
                );
            }
        }
        for path in ["src/keyboard.rs", "src/identity.rs"] {
            assert_eq!(broad(&format!("Read({path})")), None, "{path}");
        }
    }
    #[test]
    fn unknown_tools_warn() {
        for rule in ["REPL", "Task", "Agent(x)", "Other", "Other(x)"] {
            assert_eq!(
                broad(rule),
                Some("a tool this check does not know, so it is not inspected"),
                "{rule}"
            );
        }
    }
}
