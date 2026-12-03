use flight_core::{
    agent::{AgentError, Outcome, reply::*},
    contract::*,
};
use serde_json::json;
fn review(v: serde_json::Value) -> Result<CommandResult, AgentError> {
    result_from_reply(Action::PrReview, &v.to_string())
}
#[test]
fn fenced_bare_and_prose_reviews_match_and_hide_work_product() {
    let raw = r#"{"body":"private review","comments":[],"extra":true}"#;
    let bare = result_from_reply(Action::PrReview, raw).unwrap();
    assert_eq!(
        result_from_reply(Action::PrReview, &format!("```json\n{raw}\n```\n")).unwrap(),
        bare
    );
    assert_eq!(
        result_from_reply(
            Action::PrReview,
            &format!("Here is the object: {raw} done.")
        )
        .unwrap(),
        bare
    );
    assert_eq!(bare.summary, "Review ready: 0 line comments.");
    assert!(!bare.summary.contains("private review"));
}
#[test]
fn review_comments_are_strict_on_path_line_and_types() {
    for (path, line) in [
        ("../x", json!(1)),
        ("x", json!(0)),
        ("x", json!(9_007_199_254_740_992_u64)),
    ] {
        assert_eq!(review(json!({"body":"ok","comments":[{"path":path,"line":line,"side":"RIGHT","body":"ok"}]})).unwrap_err().phrase, "the agent's reply is not a valid review");
    }
    for value in [
        json!({"body":1,"comments":[]}),
        json!({"body":"ok","comments":[{"path":"x","line":"1","side":"RIGHT","body":"ok"}]}),
    ] {
        assert_eq!(
            review(value).unwrap_err().phrase,
            "the agent's reply is not the expected JSON"
        );
    }
}
#[test]
fn comments_drop_empty_keep_first_hundred_and_use_singular_summary() {
    let comment = json!({"path":"x","line":1,"side":"RIGHT","body":"ok","extra":true});
    let r = review(json!({"body":"ok","comments":vec![comment.clone();150]})).unwrap();
    assert_eq!(r.review.unwrap().comments.len(), 100);
    assert_eq!(r.summary, "Review ready: 100 line comments.");
    let r = review(json!({"body":"ok","comments":[{"path":"x","line":1,"side":"LEFT","body":"\r\u{202e}"},comment]})).unwrap();
    assert_eq!(r.review.unwrap().comments.len(), 1);
    assert_eq!(r.summary, "Review ready: 1 line comment.");
}
#[test]
fn review_bodies_are_cleaned_and_cut_on_character_boundaries() {
    let body = format!("{}éz", "x".repeat(REVIEW_BODY_MAX_BYTES - 1));
    let comment = format!("{}éz", "x".repeat(COMMENT_BODY_MAX_BYTES - 1));
    let r = review(json!({"body":format!("\r\u{202e}\u{1b}{body}"),"comments":[{"path":"x","line":1,"side":"RIGHT","body":format!("\r\u{202e}\u{1b}{comment}")}]})).unwrap().review.unwrap();
    assert_eq!(r.body, "x".repeat(REVIEW_BODY_MAX_BYTES - 1));
    assert_eq!(r.comments[0].body, "x".repeat(COMMENT_BODY_MAX_BYTES - 1));
}
#[test]
fn summaries_are_cleaned_trimmed_capped_and_nonempty() {
    for action in [Action::PrSummarize, Action::CiExplain] {
        assert_eq!(
            result_from_reply(action, r#"{"summary":"  hi\r\u202e\u001b  ","extra":1}"#)
                .unwrap()
                .summary,
            "hi"
        );
        assert_eq!(
            result_from_reply(action, r#"{"summary":""}"#)
                .unwrap_err()
                .phrase,
            "the agent's reply is empty"
        );
        let s = format!("{}éz", "x".repeat(SUMMARY_MAX_BYTES - 1));
        assert_eq!(
            result_from_reply(action, &json!({"summary":s}).to_string())
                .unwrap()
                .summary,
            "x".repeat(SUMMARY_MAX_BYTES - 1)
        );
    }
}
#[test]
fn malformed_replies_use_fixed_phrases() {
    assert_eq!(
        result_from_reply(Action::PrReview, "no braces")
            .unwrap_err()
            .phrase,
        "the agent's reply holds no JSON object"
    );
    assert_eq!(
        result_from_reply(Action::PrReview, "{bad}")
            .unwrap_err()
            .phrase,
        "the agent's reply is not the expected JSON"
    );
}
#[test]
fn result_encoder_validates_and_caps_serialized_bytes() {
    let r = CommandResult {
        version: 1,
        status: CommandOutcome::Done,
        summary: "ok".into(),
        review: None,
    };
    assert!(
        decode_result(
            &encode_result(&r, Action::PrSummarize, RESULT_MAX_BYTES).unwrap(),
            Action::PrSummarize
        )
        .is_ok()
    );
    assert_eq!(
        encode_result(&r, Action::PrSummarize, 10)
            .unwrap_err()
            .phrase(),
        "the result is too large"
    );
    assert_eq!(
        encode_result(&r, Action::PrReview, RESULT_MAX_BYTES)
            .unwrap_err()
            .phrase(),
        "a review is missing"
    );
}
#[test]
fn emit_falls_back_on_encoding_error_and_reports_actual_exit() {
    let r = CommandResult {
        version: 1,
        status: CommandOutcome::Done,
        summary: "ok".into(),
        review: None,
    };
    let mut out = Vec::new();
    assert_eq!(emit(&r, Some(Action::PrSummarize), 10, &mut out), 3);
    assert!(out.ends_with(b"\n"));
    let failed = decode_result(&out, Action::PrSummarize).unwrap();
    assert_eq!(failed.status, CommandOutcome::Failed);
    assert_eq!(failed.summary, "the result is too large");
}
#[test]
fn failures_and_emission_map_outcomes_to_wire_and_exit() {
    for (outcome, status, code) in [
        (Outcome::Refused, CommandOutcome::Refused, 2),
        (Outcome::Failed, CommandOutcome::Failed, 3),
    ] {
        let r = failure(outcome, "fixed phrase");
        assert_eq!(r.version, 1);
        assert_eq!(r.status, status);
        assert_eq!(r.summary, "fixed phrase");
        assert!(r.review.is_none());
        let mut out = Vec::new();
        assert_eq!(emit(&r, None, RESULT_MAX_BYTES, &mut out), code);
        assert_eq!(decode_result(&out, Action::PrSummarize).unwrap(), r);
    }
}
#[test]
fn text_cleaning_agrees_with_validator_and_prefix_is_byte_bounded() {
    assert_eq!(plain_text_lossy("a\r\u{1b}[31m\u{202e}é\n\t"), "a[31mé\n\t");
    let all: String = (0..=0x10ffff).filter_map(char::from_u32).collect();
    let cleaned = plain_text_lossy(&all);
    assert!(is_plain_text(&cleaned));
    let expected: String = all
        .chars()
        .filter(|c| is_plain_text(&c.to_string()))
        .collect();
    assert_eq!(cleaned, expected);
    assert_eq!(cut_at_char("aéb", 2), "a");
    assert_eq!(cut_at_char("aéb", 3), "aé");
    assert_eq!(cut_at_char("aéb", 99), "aéb");
}
