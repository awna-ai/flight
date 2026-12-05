use flight_core::config::{Platform, config_dir_for, effective_uid};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "flight-config-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        mode(&path, 0o700);
        Self(path)
    }
    fn dir(&self) -> PathBuf {
        config_dir_for(Platform::current(), Some(self.0.as_os_str()), None).unwrap()
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_flight"))
            .args(args)
            .env("HOME", &self.0)
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap()
    }
    fn init(&self) -> Output {
        self.run(&[
            "init",
            "--member",
            "worker",
            "--room",
            "desk",
            "--from-host",
            "host",
            "--from-name",
            "sender",
            "--repo",
            "owner/project",
        ])
    }
    fn ready(&self) {
        let out = self.init();
        assert_eq!(out.status.code(), Some(0), "{:?}", out);
    }
    fn allow(&self, value: serde_json::Value) {
        fs::write(
            self.dir().join("allow/pr-review.json"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
    }
    fn command(&self, name: &str) {
        let path = self.dir().join("flights.toml");
        let text = fs::read_to_string(&path).unwrap();
        let text = text
            .lines()
            .map(|line| {
                if line.starts_with("command =") {
                    format!("command = [\"{name}\"]")
                } else {
                    line.into()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(path, text).unwrap();
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn mode(path: &Path, bits: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
}
fn refused(out: Output, phrase: &str) {
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8(out.stderr).unwrap().contains(phrase));
    assert!(out.stdout.is_empty());
}
#[test]
fn init_private_and_check() {
    let home = Home::new();
    let out = home.init();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let dir = home.dir();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "wrote {}\nwrote {}\nflight check shows what the flight allows.\n",
            flight::cli::show::escape_line(&dir.join("flights.toml").to_string_lossy()),
            flight::cli::show::escape_line(&dir.join("allow/pr-review.json").to_string_lossy())
        )
    );
    let config =
        flight_core::config::parse_config(&fs::read(dir.join("flights.toml")).unwrap()).unwrap();
    assert_eq!(config.member, "worker");
    assert_eq!(config.flight[0].repos, ["owner/project"]);
    let mut exe = fs::canonicalize(env!("CARGO_BIN_EXE_flight")).unwrap();
    exe.set_file_name("flight-claude");
    assert_eq!(config.flight[0].command, [exe.to_str().unwrap()]);
    assert!(!home.0.join(".local/state/flight").exists());
    for (path, bits) in [
        (dir.clone(), 0o700),
        (dir.join("allow"), 0o700),
        (dir.join("flights.toml"), 0o600),
        (dir.join("allow/pr-review.json"), 0o600),
    ] {
        let meta = fs::metadata(path).unwrap();
        assert_eq!(meta.mode() & 0o777, bits);
        assert_eq!(meta.uid(), effective_uid());
    }
    assert_eq!(
        fs::read(dir.join("allow/pr-review.json")).unwrap(),
        b"{\"permissions\":{\"allow\":[\"Read\",\"Grep\",\"Glob\"]}}\n"
    );
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("  allow Read\n"));
    assert!(
        text.lines()
            .filter(|line| line.starts_with("  warning:"))
            .all(|line| line == "  warning: the command is not there")
    );
}
#[test]
fn init_never_overwrites() {
    let home = Home::new();
    home.ready();
    let paths = [
        home.dir().join("flights.toml"),
        home.dir().join("allow/pr-review.json"),
    ];
    let before = paths.each_ref().map(|p| fs::read(p).unwrap());
    refused(
        home.init(),
        "a config file already exists; nothing was written",
    );
    assert_eq!(before, paths.each_ref().map(|p| fs::read(p).unwrap()));
}
#[test]
fn existing_allowlist_refuses() {
    let home = Home::new();
    fs::create_dir_all(home.dir().join("allow")).unwrap();
    mode(&home.dir(), 0o700);
    mode(&home.dir().join("allow"), 0o700);
    fs::write(home.dir().join("allow/pr-review.json"), b"keep").unwrap();
    let listing = || {
        let mut names = fs::read_dir(home.dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    let before = listing();
    refused(
        home.init(),
        "a config file already exists; nothing was written",
    );
    assert_eq!(listing(), before);
    assert!(!home.dir().join("flights.toml").exists());
}
#[test]
fn public_folder_refuses() {
    let home = Home::new();
    fs::create_dir_all(home.dir()).unwrap();
    mode(&home.dir(), 0o755);
    refused(home.init(), "the config folder is not the person's");
}
#[test]
fn broad_rules_warn_without_refusing() {
    let home = Home::new();
    home.ready();
    let mut rules = [
        "Bash",
        "Bash(*)",
        "Bash(:*)",
        "Bash(*:*)",
        "Bash(**)",
        "Bash(* *)",
        "Bash(git diff:*)",
        "WebFetch",
        "WebSearch",
        "WebFetch(example.com)",
        "WebSearch(query)",
        "Monitor",
        "PowerShell",
        "WebBrowser",
        "REPL",
    ]
    .map(str::to_string)
    .to_vec();
    for tool in [
        "Edit",
        "Write",
        "MultiEdit",
        "NotebookEdit",
        "Read",
        "Grep",
        "Glob",
        "LS",
    ] {
        for spec in [
            "~/file",
            "/file",
            "src/../file",
            " ~/file",
            ".ssh/key",
            "src/secret.txt",
        ] {
            rules.push(format!("{tool}({spec})"));
        }
    }
    home.allow(serde_json::json!({"permissions":{"allow":rules}}));
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    for rule in rules {
        assert!(
            text.contains(&format!("  warning: {rule}: ")),
            "{rule}: {text}"
        );
    }
}
#[test]
fn extra_permission_key_refuses() {
    let home = Home::new();
    home.ready();
    home.allow(serde_json::json!({"permissions":{"allow":[],"defaultMode":"bypassPermissions"}}));
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  refused: the allowlist holds more than permission rules")
    );
}
#[test]
fn other_command_is_not_inspected() {
    let home = Home::new();
    home.ready();
    home.command("/bin/echo");
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  not inspected\n")
    );
}
#[test]
fn command_taking_no_allowlist_refuses() {
    let home = Home::new();
    home.ready();
    home.command("/bin/flight-codex");
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  refused: this command takes no allowlist\n")
    );
}
#[test]
fn escape_rule_never_reaches_terminal() {
    let home = Home::new();
    home.ready();
    home.allow(serde_json::json!({"permissions":{"allow":["Read(\u{1b}[31m)"]}}));
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(!out.stdout.contains(&0x1b));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  refused:")
    );
}
#[test]
fn missing_config() {
    let home = Home::new();
    refused(home.run(&["check"]), "flight: the config folder is missing");
    fs::create_dir_all(home.dir()).unwrap();
    mode(&home.dir(), 0o700);
    refused(home.run(&["check"]), "flight: the config is missing");
}
#[test]
fn no_allowlist_and_rule_order() {
    let home = Home::new();
    home.ready();
    home.allow(serde_json::json!({"permissions":{"allow":["Read(src/**)","Grep"],"deny":["Bash"],"ask":["Write"]}}));
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("  allowlist: allow/pr-review.json\n  allow Read(src/**)\n  allow Grep\n  deny Bash\n  ask Write\n"));
    assert!(
        text.lines()
            .filter(|line| line.starts_with("  warning:"))
            .all(|line| line == "  warning: the command is not there")
    );
    let path = home.dir().join("flights.toml");
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("allow = \"allow/pr-review.json\"\n", "");
    fs::write(path, text).unwrap();
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  allowlist: none, so no tools\n")
    );
    home.command("/bin/flight-codex");
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  allowlist: none; this command takes none\n")
    );
}
#[test]
fn dangling_file_symlinks_count_as_existing() {
    for target in ["flights.toml", "allow/pr-review.json"] {
        let home = Home::new();
        fs::create_dir_all(home.dir().join("allow")).unwrap();
        mode(&home.dir(), 0o700);
        mode(&home.dir().join("allow"), 0o700);
        std::os::unix::fs::symlink("missing", home.dir().join(target)).unwrap();
        refused(
            home.init(),
            "a config file already exists; nothing was written",
        );
        assert!(
            fs::symlink_metadata(home.dir().join(target))
                .unwrap()
                .is_symlink()
        );
    }
}
#[test]
fn public_allow_folder_refuses() {
    let home = Home::new();
    fs::create_dir_all(home.dir().join("allow")).unwrap();
    mode(&home.dir(), 0o700);
    mode(&home.dir().join("allow"), 0o755);
    refused(home.init(), "the config folder is not the person's");
    assert!(!home.dir().join("flights.toml").exists());
}
#[test]
fn invalid_init_writes_nothing() {
    let home = Home::new();
    let out = home.run(&["init", "--member", "worker"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stderr, format!("{}\n", flight::cli::USAGE).as_bytes());
    assert!(!home.dir().exists());
}

#[test]
fn missing_command_warns() {
    let home = Home::new();
    home.ready();
    for command in ["/missing/flight-claude", "/missing/other", "/bin/echo"] {
        home.command(command);
        let out = home.run(&["check"]);
        assert_eq!(out.status.code(), Some(0));
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(
            text.contains("  warning: the command is not there\n"),
            command != "/bin/echo",
            "{text}"
        );
    }
}
#[test]
fn dangling_command_symlink_warns() {
    let home = Home::new();
    home.ready();
    let command = home.0.join("flight-claude");
    std::os::unix::fs::symlink(home.0.join("missing"), &command).unwrap();
    home.command(command.to_str().unwrap());
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  warning: the command is not there\n")
    );
}
#[test]
fn command_folder_warns() {
    let home = Home::new();
    home.ready();
    home.command("/tmp");
    let out = home.run(&["check"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("  warning: the command is not there\n")
    );
}
#[test]
fn refused_init_creates_no_folders() {
    let home = Home::new();
    fs::create_dir_all(home.dir()).unwrap();
    mode(&home.dir(), 0o700);
    std::os::unix::fs::symlink("missing", home.dir().join("flights.toml")).unwrap();
    refused(
        home.init(),
        "a config file already exists; nothing was written",
    );
    assert!(!home.dir().join("allow").exists());
}
