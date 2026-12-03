use flight_codex::codex_args;
use std::path::Path;
#[test]
fn read_only_flags_and_exact_argv() {
    for model in [None, Some("model:1[latest]")] {
        let args: Vec<_> = codex_args(
            Path::new("/work"),
            Path::new("/private/last-message.txt"),
            model,
        )
        .into_iter()
        .map(|s| s.into_string().unwrap())
        .collect();
        let mut expected = vec![
            "exec",
            "--sandbox",
            "read-only",
            "--ignore-user-config",
            "--ignore-rules",
            "--ephemeral",
            "--skip-git-repo-check",
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "project_doc_max_bytes=0",
            "-c",
            "skills.include_instructions=false",
            "-c",
            "skills.bundled.enabled=false",
            "-c",
            "web_search=\"disabled\"",
            "--enable",
            "skip_host_skill_discovery",
            "--disable",
            "hooks",
            "--disable",
            "apps",
            "--disable",
            "plugins",
            "--disable",
            "memories",
            "--disable",
            "shell_snapshot",
            "--disable",
            "skill_mcp_dependency_install",
            "--disable",
            "browser_use",
            "--disable",
            "browser_use_external",
            "--disable",
            "browser_use_full_cdp_access",
            "--disable",
            "computer_use",
            "--disable",
            "in_app_browser",
            "--disable",
            "image_generation",
            "--disable",
            "multi_agent",
            "--disable",
            "remote_plugin",
            "--disable",
            "plugin_sharing",
            "--disable",
            "tool_suggest",
            "--disable",
            "skill_search",
            "--color",
            "never",
            "-C",
            "/work",
            "-o",
            "/private/last-message.txt",
        ];
        if let Some(model) = model {
            expected.extend(["--model", model]);
        }
        expected.push("-");
        assert_eq!(args, expected);
        for forbidden in [
            "--dangerously-bypass-approvals-and-sandbox",
            "--dangerously-bypass-hook-trust",
            "--trust",
            "--approve-for-me",
            "--add-dir",
            "workspace-write",
            "danger-full-access",
            "web_search=\"live\"",
            "web_search=\"cached\"",
            "--enable web_search",
        ] {
            assert!(!args.join(" ").contains(forbidden));
        }
    }
}
