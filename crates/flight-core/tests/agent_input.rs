mod agent_support;
use agent_support::*;
use flight_core::{
    agent::{Outcome, child::AGENT_OUTPUT_MAX_BYTES, input::*},
    contract::*,
};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::symlink,
};
fn fetched_task(folder: &Folder) -> Task {
    let mut t = task();
    t.workdir = folder.0.to_str().unwrap().into();
    t.fetched = vec![FetchedItem {
        what: FetchedKind::PrTitle,
        path: "title.txt".into(),
        bytes: 1,
        truncated: true,
        trust: Trust::Untrusted,
        written_by: "sam".into(),
    }];
    t
}
#[test]
fn task_decodes_and_stops_at_cap_before_json() {
    let t = task();
    assert_eq!(read_task(&encode_task(&t).unwrap()[..]).unwrap(), t);
    assert_eq!(
        read_task(&vec![b'x'; TASK_MAX_BYTES + 1][..])
            .unwrap_err()
            .phrase,
        "the task is too large"
    );
}
#[test]
fn malformed_task_and_io_failures_have_fixed_errors() {
    assert_eq!(
        read_task(&b"private input"[..]).unwrap_err().phrase,
        "a malformed field"
    );
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("private input"))
        }
    }
    let e = read_task(Broken).unwrap_err();
    assert_eq!(e.outcome, Outcome::Failed);
    assert!(!e.phrase.contains("private input"));
}
#[test]
fn fetched_symlink_and_directory_are_rejected() {
    let f = Folder::new();
    let t = fetched_task(&f);
    fs::write(f.0.join("real.txt"), "ok").unwrap();
    symlink(f.0.join("real.txt"), f.0.join("title.txt")).unwrap();
    assert_eq!(
        read_untrusted(&t).unwrap_err().phrase,
        "a fetched file is missing or not a regular file"
    );
    fs::remove_file(f.0.join("title.txt")).unwrap();
    fs::create_dir(f.0.join("title.txt")).unwrap();
    assert_eq!(
        read_untrusted(&t).unwrap_err().phrase,
        "a fetched file is missing or not a regular file"
    );
}
#[test]
fn fetched_one_byte_over_cap_is_rejected() {
    let f = Folder::new();
    let t = fetched_task(&f);
    fs::write(
        f.0.join("title.txt"),
        vec![b'x'; FETCHED_TITLE_MAX_BYTES + 1],
    )
    .unwrap();
    assert_eq!(
        read_untrusted(&t).unwrap_err().phrase,
        "a fetched file is over its cap"
    );
}
#[test]
fn fetched_lossy_utf8_and_all_attributions_are_cleaned_in_order() {
    let f = Folder::new();
    let mut t = fetched_task(&f);
    t.note = Some(UntrustedNote {
        trust: Trust::Untrusted,
        written_by: "sam\r\u{202e}".into(),
        text: "note\r\u{202e}\u{1b}[31m".into(),
    });
    t.fetched[0].written_by = "alex\r\u{202e}".into();
    fs::write(f.0.join("title.txt"), b"diff\xff\r\x1b[31m").unwrap();
    let items = read_untrusted(&t).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].label, Label::RequestNote);
    assert_eq!(items[0].text, "note[31m");
    assert_eq!(items[0].written_by, "sam");
    assert!(!items[0].truncated);
    assert_eq!(items[1].label, Label::Fetched(FetchedKind::PrTitle));
    assert_eq!(items[1].text, "diff\u{fffd}[31m");
    assert_eq!(items[1].written_by, "alex");
    assert!(items[1].truncated);
}
#[test]
fn output_file_is_regular_nonempty_bounded_and_not_symlinked() {
    let f = Folder::new();
    let p = f.0.join("last.txt");
    assert_eq!(read_output(&p).unwrap_err().phrase, "the agent run failed");
    fs::write(&p, "").unwrap();
    assert_eq!(read_output(&p).unwrap_err().phrase, "the agent run failed");
    fs::write(&p, "ok").unwrap();
    assert_eq!(read_output(&p).unwrap(), b"ok");
    fs::write(&p, vec![b'x'; AGENT_OUTPUT_MAX_BYTES + 1]).unwrap();
    assert_eq!(
        read_output(&p).unwrap_err().phrase,
        "the agent's output is too large"
    );
    fs::remove_file(&p).unwrap();
    symlink("elsewhere", &p).unwrap();
    assert_eq!(read_output(&p).unwrap_err().phrase, "the agent run failed");
}

#[test]
fn fetched_instruction_names_are_rejected_before_opening() {
    let f = Folder::new();
    let mut t = fetched_task(&f);
    for name in [
        "CLAUDE.md",
        "CLAUDE.local.md",
        "AGENTS.md",
        "AGENTS.override.md",
    ] {
        for name in [
            name.to_owned(),
            name.to_ascii_lowercase(),
            name.to_ascii_uppercase(),
        ] {
            for path in [name.clone(), format!("nested/{name}")] {
                t.fetched[0].path = path;
                let error = read_untrusted(&t).unwrap_err();
                assert_eq!(error.outcome, Outcome::Failed);
                assert_eq!(error.phrase, "a fetched file has a reserved name");
            }
        }
    }
    for name in [".claude", ".codex", ".agents"] {
        for name in [name.to_owned(), name.to_ascii_uppercase()] {
            for path in [
                name.clone(),
                format!("{name}/text.txt"),
                format!("nested/{name}/text.txt"),
            ] {
                t.fetched[0].path = path;
                let error = read_untrusted(&t).unwrap_err();
                assert_eq!(error.outcome, Outcome::Failed);
                assert_eq!(error.phrase, "a fetched file has a reserved name");
            }
        }
    }
}

#[test]
fn fetched_similar_names_are_allowed() {
    let f = Folder::new();
    let mut t = fetched_task(&f);
    for path in [
        "CLAUDE.md.txt",
        "AGENTS.override.md.txt",
        ".claude-notes",
        ".codex-notes",
        ".agents-notes",
    ] {
        t.fetched[0].path = path.into();
        fs::write(f.0.join(path), "ok").unwrap();
        assert_eq!(read_untrusted(&t).unwrap().last().unwrap().text, "ok");
    }
}
