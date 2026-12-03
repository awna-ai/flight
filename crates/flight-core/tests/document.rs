use flight_core::contract::*;
use std::{fs, path::Path};

#[test]
fn contract_document_matches_constants() {
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../CONTRACT.md"));
    let doc = fs::read_to_string(path).unwrap();
    assert!(
        doc.lines()
            .any(|line| line == format!("Contract version: {CONTRACT_VERSION}"))
    );
    let bounds = [
        ("CONTRACT_VERSION", CONTRACT_VERSION.to_string()),
        ("POST_BODY_MAX_BYTES", POST_BODY_MAX_BYTES.to_string()),
        (
            "RADIO_REQUEST_LINE_MAX_BYTES",
            RADIO_REQUEST_LINE_MAX_BYTES.to_string(),
        ),
        ("NAME_MAX_CHARS", NAME_MAX_CHARS.to_string()),
        ("NOTE_MAX_BYTES", NOTE_MAX_BYTES.to_string()),
        ("TASK_MAX_BYTES", TASK_MAX_BYTES.to_string()),
        ("RESULT_MAX_BYTES", RESULT_MAX_BYTES.to_string()),
        ("SUMMARY_MAX_BYTES", SUMMARY_MAX_BYTES.to_string()),
        ("REVIEW_BODY_MAX_BYTES", REVIEW_BODY_MAX_BYTES.to_string()),
        ("COMMENT_BODY_MAX_BYTES", COMMENT_BODY_MAX_BYTES.to_string()),
        ("COMMENTS_MAX", COMMENTS_MAX.to_string()),
        ("PATH_MAX_BYTES", PATH_MAX_BYTES.to_string()),
        ("LINK_MAX_BYTES", LINK_MAX_BYTES.to_string()),
        (
            "FETCHED_TITLE_MAX_BYTES",
            FETCHED_TITLE_MAX_BYTES.to_string(),
        ),
        ("FETCHED_BODY_MAX_BYTES", FETCHED_BODY_MAX_BYTES.to_string()),
        ("FETCHED_DIFF_MAX_BYTES", FETCHED_DIFF_MAX_BYTES.to_string()),
        (
            "FETCHED_CHECKS_MAX_BYTES",
            FETCHED_CHECKS_MAX_BYTES.to_string(),
        ),
        ("FETCHED_LOG_MAX_BYTES", FETCHED_LOG_MAX_BYTES.to_string()),
        ("FETCHED_MAX_ITEMS", FETCHED_MAX_ITEMS.to_string()),
        ("COMMAND_MAX_ARGS", COMMAND_MAX_ARGS.to_string()),
        ("COMMAND_ARG_MAX_BYTES", COMMAND_ARG_MAX_BYTES.to_string()),
        ("ENV_MAX_NAMES", ENV_MAX_NAMES.to_string()),
        ("FLIGHTS_MAX", FLIGHTS_MAX.to_string()),
        ("ROOMS_MAX", ROOMS_MAX.to_string()),
        ("FROM_MAX", FROM_MAX.to_string()),
        ("REPOS_MAX", REPOS_MAX.to_string()),
        ("EXIT_DONE", EXIT_DONE.to_string()),
        ("EXIT_REFUSED", EXIT_REFUSED.to_string()),
        ("EXIT_FAILED", EXIT_FAILED.to_string()),
    ];
    for (name, value) in bounds {
        assert!(
            doc.lines()
                .any(|line| line.starts_with(&format!("| `{name}` | {value} |"))),
            "missing bound {name}"
        );
    }
}
