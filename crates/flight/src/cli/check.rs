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
        write_output(
            stdout,
            &format!(
                "{}: {}\n",
                escape_line(&flight.name),
                escape_line(&flight.command[0])
            ),
        );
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
                            write_output(stdout, &format!("  allowlist: {}\n", escape_line(allow)));
                        }
                        let rules = checked.rules();
                        for (label, list) in ["allow", "deny", "ask"].into_iter().zip(rules) {
                            for rule in list {
                                write_output(stdout, &format!("  {label} {}\n", escape_line(rule)));
                            }
                        }
                        for rule in rules[0] {
                            if let Some(reason) = broad(rule) {
                                write_output(
                                    stdout,
                                    &format!("  warning: {}: {reason}\n", escape_line(rule)),
                                );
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

fn broad(rule: &str) -> Option<&'static str> {
    let (tool, spec) = match rule.split_once('(') {
        Some((tool, rest)) => (tool, Some(rest.strip_suffix(')')?)),
        None => (rule, None),
    };
    if tool == "Bash" && matches!(spec, None | Some("*" | ":*")) {
        return Some("runs any shell command");
    }
    let spec = spec?;
    let home = spec.starts_with('~');
    let outside = spec.starts_with('/') || spec.split('/').any(|part| part == "..");
    match tool {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" if home => {
            Some("writes in the home folder, where a provider's credentials live")
        }
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" if outside => {
            Some("writes outside the working folder")
        }
        "Read" | "Grep" | "Glob" | "LS" if home => {
            Some("reads the home folder, where a provider's credentials live")
        }
        "Read" | "Grep" | "Glob" | "LS" if outside => Some("reads outside the working folder"),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn broad_shell_rules() {
        for rule in ["Bash", "Bash(*)", "Bash(:*)"] {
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
            (&["Read", "Grep", "Glob", "LS"][..], "reads"),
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
    fn narrow_rules() {
        for rule in [
            "Read",
            "Read(src/**)",
            "Bash(git diff:*)",
            "Edit(src/a.rs)",
            "WebFetch",
            "Read(src/.../file)",
        ] {
            assert_eq!(broad(rule), None);
        }
    }
}
