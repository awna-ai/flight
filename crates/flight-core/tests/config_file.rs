use flight_core::{
    config::*,
    contract::{Limits, PostMode},
};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};
const VALID: &str = r#"member = "alex"
[[room]]
id = "desk"
[[flight]]
name = "review"
command = ["/bin/echo"]
repos = ["example/widgets"]
match = { action = "pr.review", room = "desk", from = [{host = "laptop", name = "sam"}] }
"#;
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "flight-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        mode(&p, 0o700);
        Self(p)
    }
    fn file(&self, name: &str, bytes: impl AsRef<[u8]>, m: u32) {
        let p = self.0.join(name);
        if p.exists() {
            mode(&p, 0o600);
        }
        fs::write(&p, bytes).unwrap();
        mode(&p, m);
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn mode(p: &std::path::Path, m: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
}
fn bad(text: &[u8], phrase: &str) {
    let e = parse_config(text).unwrap_err();
    assert_eq!(e.phrase(), phrase);
    assert!(!e.to_string().contains("MARKER-7f3a"));
}
#[test]
fn folders() {
    for (platform, xdg, want) in [
        (
            Platform::MacOs,
            Some("relative"),
            "/home/alex/Library/Application Support/flight",
        ),
        (Platform::Linux, Some("/xdg"), "/xdg/flight"),
        (Platform::Linux, None, "/home/alex/.config/flight"),
        (Platform::Linux, Some(""), "/home/alex/.config/flight"),
        (
            Platform::Linux,
            Some("relative"),
            "/home/alex/.config/flight",
        ),
    ] {
        assert_eq!(
            config_dir_for(
                platform,
                Some("/home/alex".as_ref()),
                xdg.map(std::ffi::OsStr::new)
            )
            .unwrap(),
            PathBuf::from(want)
        );
    }
    for home in [None, Some(""), Some("relative")] {
        assert_eq!(
            config_dir_for(Platform::Linux, home.map(std::ffi::OsStr::new), None)
                .unwrap_err()
                .phrase(),
            "no home folder"
        );
    }
}
#[test]
fn defaults_and_private_files() {
    let d = Folder::new("private");
    for m in [0o400, 0o600, 0o644, 0o640, 0o606, 0o4600] {
        d.file(CONFIG_FILE_NAME, VALID, m);
        let actual = fs::metadata(d.0.join(CONFIG_FILE_NAME)).unwrap().mode() & 0o7777;
        if m == 0o4600 && actual == 0o600 {
            eprintln!("setuid fixture unavailable: filesystem cleared the bit");
            continue;
        }
        assert_eq!(actual, m, "mode was not set");
        let result = load_config(&d.0);
        if m == 0o400 || m == 0o600 {
            let c = result.unwrap();
            assert_eq!(c.config.flight[0].post, PostMode::Held);
            assert_eq!(c.config.flight[0].limits, Limits::default());
            assert_eq!(c.allow, vec![None]);
        } else {
            assert_eq!(
                result.unwrap_err().phrase(),
                "the config is not the person's private file"
            );
        }
    }
    d.file(CONFIG_FILE_NAME, VALID, 0o600);
    assert_eq!(
        load_config_owned_by(&d.0, fs::metadata(&d.0).unwrap().uid() + 1)
            .unwrap_err()
            .phrase(),
        "the config folder is not the person's"
    );
    for m in [0o770, 0o702] {
        mode(&d.0, m);
        assert_eq!(
            load_config(&d.0).unwrap_err().phrase(),
            "the config folder is not the person's"
        );
    }
    mode(&d.0, 0o700);
    let link = Folder::new("link");
    symlink(&d.0, link.0.join("dir")).unwrap();
    assert_eq!(
        load_config(&link.0.join("dir")).unwrap().dir,
        fs::canonicalize(&d.0).unwrap()
    );
    fs::remove_file(d.0.join(CONFIG_FILE_NAME)).unwrap();
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the config is missing"
    );
    d.file("target", VALID, 0o600);
    symlink(d.0.join("target"), d.0.join(CONFIG_FILE_NAME)).unwrap();
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the config is not the person's private file"
    );
    fs::remove_file(d.0.join(CONFIG_FILE_NAME)).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(d.0.join(CONFIG_FILE_NAME))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the config is not the person's private file"
    );
}
#[test]
fn allowlists() {
    let d = Folder::new("allow");
    d.file(
        CONFIG_FILE_NAME,
        VALID.replace("repos =", "allow = \"allow\"\nrepos ="),
        0o600,
    );
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the allowlist is missing"
    );
    d.file("allow", "", 0o600);
    assert_eq!(
        load_config(&d.0).unwrap().allow,
        vec![Some(fs::canonicalize(d.0.join("allow")).unwrap())]
    );
    mode(&d.0.join("allow"), 0o644);
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the allowlist is not the person's private file"
    );
    fs::remove_file(d.0.join("allow")).unwrap();
    fs::create_dir(d.0.join("allow")).unwrap();
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the allowlist is not the person's private file"
    );
    fs::remove_dir(d.0.join("allow")).unwrap();
    let outside = Folder::new("outside");
    outside.file("allow", "", 0o600);
    symlink(outside.0.join("allow"), d.0.join("allow")).unwrap();
    assert_eq!(
        load_config(&d.0).unwrap_err().phrase(),
        "the allowlist is outside the config folder"
    );
    bad(
        VALID
            .replace("repos =", "allow = \"sub/../../x\"\nrepos =")
            .as_bytes(),
        "not a relative path",
    );
}
#[test]
fn parse_refusals() {
    for (old, new) in [
        ("member =", "MARKER-7f3a = true\nmember ="),
        ("id = \"desk\"", "id = \"desk\"\nextra = true"),
        ("name = \"review\"", "name = \"review\"\nextra = true"),
        ("action =", "extra = true, action ="),
        ("host =", "extra = true, host ="),
    ] {
        bad(VALID.replace(old, new).as_bytes(), "an unknown field");
    }
    bad(
        format!("{VALID}limits = {{ extra = true }}").as_bytes(),
        "an unknown field",
    );
    for cmd in [
        "[\"flight-claude\"]",
        "[\"./run\"]",
        "[\"bin/run\"]",
        "\"/bin/echo\"",
    ] {
        bad(
            VALID.replace("[\"/bin/echo\"]", cmd).as_bytes(),
            if cmd.starts_with('[') {
                "not a command"
            } else {
                "a malformed field"
            },
        );
    }
    bad(
        VALID
            .replace("room = \"desk\"", "room = \"team-room\"")
            .as_bytes(),
        "an unknown room",
    );
    bad(
        VALID
            .replace(
                "id = \"desk\"",
                &format!("id = \"desk\"\nnetwork = \"{}\"", "a".repeat(64)),
            )
            .as_bytes(),
        "a network room is not taken yet",
    );
    bad(&vec![b'#'; CONFIG_MAX_BYTES + 1], "the config is too large");
    bad(&[255], "not valid TOML");
    bad(b"[MARKER-7f3a", "not valid TOML");
    for suffix in [
        "limits = { per_day = -1 }",
        "limits = { minutes = 1.5 }",
        "limits = { minutes = 2026-12-03 }",
    ] {
        let text = format!("{VALID}{suffix}\n# MARKER-7f3a");
        let e = parse_config(text.as_bytes()).unwrap_err();
        assert!(matches!(
            e.phrase(),
            "a malformed field" | "an unknown field"
        ));
        assert!(!e.to_string().contains("MARKER-7f3a"));
    }
    bad(
        VALID.replace("alex", "MARKER-7f3a\u{0001}").as_bytes(),
        "not valid TOML",
    );
}
