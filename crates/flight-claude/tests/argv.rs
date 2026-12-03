use flight_claude::claude_args;
use std::ffi::OsString;
fn strings(args: Vec<OsString>) -> Vec<String> {
    args.into_iter().map(|s| s.into_string().unwrap()).collect()
}
#[test]
fn restricted_flags_and_exact_argv_in_every_combination() {
    for settings in [
        None,
        Some(r#"{"permissions":{"allow":["Read"],"deny":[],"ask":[]}}"#),
    ] {
        for model in [None, Some("model:1[latest]")] {
            let tools = if settings.is_some() { "Read" } else { "" };
            let args = strings(claude_args(tools, settings, model));
            let mut expected = vec![
                "-p",
                "--output-format",
                "json",
                "--restricted",
                "--tools",
                tools,
            ];
            if let Some(settings) = settings {
                expected.extend(["--settings", settings]);
            }
            expected.extend([
                "--permission-mode",
                "dontAsk",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--no-session-persistence",
            ]);
            if let Some(model) = model {
                expected.extend(["--model", model]);
            }
            assert_eq!(args, expected);
            let tools = args.iter().position(|s| s == "--tools").unwrap();
            assert!(
                !args[tools + 1]
                    .split(',')
                    .any(|s| s.eq_ignore_ascii_case("Skill"))
            );
            if let Some(position) = args.iter().position(|s| s == "--settings") {
                assert!(args[position + 1].starts_with('{'));
            }
        }
    }
}

#[test]
fn forbidden_permission_flags_never_reach_argv() {
    for settings in [
        None,
        Some(r#"{"permissions":{"allow":["Read"],"deny":[],"ask":[]}}"#),
    ] {
        for model in [None, Some("model:1[latest]")] {
            let args = strings(claude_args(
                if settings.is_some() { "Read" } else { "" },
                settings,
                model,
            ));
            assert!(args.iter().any(|arg| arg == "--restricted"));
            for arg in &args {
                for forbidden in [
                    "bypassPermissions",
                    "acceptEdits",
                    "--dangerously-skip-permissions",
                    "--allow-dangerously-skip-permissions",
                    "--add-dir",
                    "--mcp-config",
                ] {
                    assert!(!arg.contains(forbidden), "forbidden argument: {forbidden}");
                }
                assert_ne!(arg, "auto");
            }
        }
    }
}
