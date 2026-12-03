use flight_core::contract::*;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../contract/v1")
        .join(name);
    serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap()["value"].clone()
}

#[test]
fn escaped_invisible_text_is_refused() {
    let body = r#"{"kind":"flight/request/1","to":"alex","action":"pr.review","params":{"repo":"a/b","pr":5},"note":"ok\u202egnore\u200b"}"#;
    assert!(body.is_ascii());
    assert_eq!(decode_post(body).unwrap_err().phrase(), "not plain text");
    let tag = r#"{"kind":"flight/request/1","to":"alex","action":"pr.review","params":{"repo":"a/b","pr":5},"note":"ok\udb40\udc49"}"#;
    assert!(tag.is_ascii());
    assert_eq!(decode_post(tag).unwrap_err().phrase(), "not plain text");
    for pointer in ["/summary", "/review/body", "/review/comments/0/body"] {
        let mut result = fixture("16-review-result.json");
        *result.pointer_mut(pointer).unwrap() = json!("text\u{2066}\u{200b}");
        assert_eq!(
            decode_result(&serde_json::to_vec(&result).unwrap(), Action::PrReview)
                .unwrap_err()
                .phrase(),
            "not plain text"
        );
    }
    for pointer in ["/note/text", "/note/written_by", "/fetched/0/written_by"] {
        let mut task = fixture("14-review-task.json");
        *task.pointer_mut(pointer).unwrap() = json!("text\u{200b}");
        assert_eq!(
            decode_task(&serde_json::to_vec(&task).unwrap())
                .unwrap_err()
                .phrase(),
            "not plain text"
        );
    }
    assert_eq!(
        fit_summary(5, "text\u{feff}", None).unwrap_err().phrase(),
        "not plain text"
    );
    let reply = r#"{"kind":"flight/result/1","request":5,"status":"done","summary":"ok\u200b"}"#;
    assert_eq!(decode_post(reply).unwrap_err().phrase(), "not plain text");
    for c in [
        '\u{ad}',
        '\u{61c}',
        '\u{115f}',
        '\u{1160}',
        '\u{180e}',
        '\u{200b}',
        '\u{200f}',
        '\u{2028}',
        '\u{202e}',
        '\u{2060}',
        '\u{206f}',
        '\u{3164}',
        '\u{fe00}',
        '\u{fe0f}',
        '\u{feff}',
        '\u{ffa0}',
        '\u{fff9}',
        '\u{fffb}',
        '\u{1d173}',
        '\u{1d17a}',
        '\u{e0000}',
        '\u{e007f}',
    ] {
        assert!(!is_plain_text(&format!("ok{c}")));
    }
    assert!(is_plain_text("ok\n\t"));
}

#[test]
fn written_by_is_one_line() {
    for pointer in ["/note/written_by", "/fetched/0/written_by"] {
        for text in ["", "a\nb", "a\tb", &"a".repeat(201)] {
            let mut task = fixture("14-review-task.json");
            *task.pointer_mut(pointer).unwrap() = json!(text);
            assert_eq!(
                decode_task(&serde_json::to_vec(&task).unwrap())
                    .unwrap_err()
                    .phrase(),
                "not written by"
            );
        }
        for text in ["a", &"é".repeat(100)] {
            let mut task = fixture("14-review-task.json");
            *task.pointer_mut(pointer).unwrap() = json!(text);
            assert!(decode_task(&serde_json::to_vec(&task).unwrap()).is_ok());
        }
    }
}

#[test]
fn config_allow_is_relative() {
    for allow in ["", "a/../b", "a\0b"] {
        let mut config: Config = serde_json::from_value(fixture("18-minimal-config.json")).unwrap();
        config.flight[0].allow = Some(allow.into());
        assert_eq!(
            config.validate().unwrap_err().phrase(),
            "not a relative path"
        );
    }
}

#[test]
fn paths_refuse_options_empty_components_and_invisibles() {
    for path in ["-x", "pr/-x", "pr/ok\u{200b}"] {
        assert!(!is_relative_path(path), "{path:?}");
    }
    for path in ["/", "//pr", "/pr//x", "/pr/", "/pr/ok\u{2066}"] {
        assert!(!is_absolute_path(path), "{path:?}");
    }
    assert!(is_relative_path("pr/a-b"));
    assert!(is_absolute_path("/pr/a-b"));
}

#[test]
fn fetched_paths_collide_ignoring_ascii_case() {
    let mut task = fixture("14-review-task.json");
    task["fetched"][0]["path"] = json!("pr/T");
    task["fetched"][1]["path"] = json!("pr/t");
    assert_eq!(
        decode_task(&serde_json::to_vec(&task).unwrap())
            .unwrap_err()
            .phrase(),
        "a duplicate name"
    );
}

#[test]
fn review_requires_done() {
    for status in ["refused", "failed"] {
        let mut result = fixture("16-review-result.json");
        result["status"] = json!(status);
        assert_eq!(
            decode_result(&serde_json::to_vec(&result).unwrap(), Action::PrReview)
                .unwrap_err()
                .phrase(),
            "a review without done"
        );
    }
}

#[test]
fn done_reply_requires_summary_and_link_destination() {
    for summary in [Value::Null, json!("")] {
        let reply = json!({"kind":"flight/result/1","request":5,"status":"done","summary":summary});
        assert_eq!(
            decode_post(&reply.to_string()).unwrap_err().phrase(),
            "a summary is missing"
        );
    }
    assert!(!is_link("https://"));
    assert!(is_link("https://x"));
}

#[test]
fn array_structs_are_refused() {
    let request =
        r#"{"kind":"flight/request/1","to":"alex","action":"pr.review","params":["a/b",5]}"#;
    assert_eq!(
        decode_post(request).unwrap_err().phrase(),
        "a malformed field"
    );
    let mut task = fixture("14-review-task.json");
    task["params"] = json!(["a/b", 5]);
    assert_eq!(
        decode_task(&serde_json::to_vec(&task).unwrap())
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
    assert_eq!(
        decode_result(br#"[1,"done","fine",null]"#, Action::PrSummarize)
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn config_arrays_and_duplicate_fields_are_refused() {
    let mut config = fixture("18-minimal-config.json");
    config["room"][0] = json!(["desk", null]);
    assert_eq!(
        decode_config_json(&serde_json::to_vec(&config).unwrap())
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
    assert_eq!(
        decode_config_json(br#"{"member":"alex","member":"sam","room":[],"flight":[]}"#)
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
    assert_eq!(
        decode_config_json(br#"["alex",[],[]]"#)
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn duplicate_flight_kind_is_refused_in_both_orders() {
    for body in [
        r#"{"kind":"flight/claim/1","request":5,"kind":"chat"}"#,
        r#"{"kind":"chat","request":5,"kind":"flight/claim/1"}"#,
        r#"{"kind":"flight/claim/1","request":5,"kind":"flight/claim/1"}"#,
        r#"{"kind":null,"request":5,"kind":"flight/claim/1"}"#,
    ] {
        assert_eq!(decode_post(body).unwrap_err().phrase(), "a duplicate key");
    }
    assert_eq!(
        decode_post(r#"{"kind":"chat","kind":"other"}"#).unwrap(),
        None
    );
}

#[test]
fn config_duplicate_rooms_and_repositories_are_refused() {
    let mut config: Config = serde_json::from_value(fixture("18-minimal-config.json")).unwrap();
    config.room.push(config.room[0].clone());
    assert_eq!(config.validate().unwrap_err().phrase(), "a duplicate name");
    config.room.pop();
    config.flight[0].repos = vec!["a/b".into(), "A/B".into()];
    assert_eq!(config.validate().unwrap_err().phrase(), "a duplicate name");
}

#[test]
fn other_posts_keep_their_own_array_shapes() {
    assert_eq!(
        decode_post(r#"{"kind":"chat","params":["anything",[]]}"#).unwrap(),
        None
    );
}

#[test]
fn map_form_action_is_refused() {
    let mut value = fixture("01-pr-review.json");
    let field = value.pointer_mut("/action").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_post(&value.to_string()).unwrap_err().phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_status_is_refused() {
    let mut value = fixture("05-reply-taken.json");
    let field = value.pointer_mut("/status").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_post(&value.to_string()).unwrap_err().phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_reason_is_refused() {
    let mut value = fixture("08-reply-declined-expired.json");
    let field = value.pointer_mut("/reason").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_post(&value.to_string()).unwrap_err().phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_trust_is_refused() {
    let mut value = fixture("14-review-task.json");
    let field = value.pointer_mut("/note/trust").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_task(&serde_json::to_vec(&value).unwrap())
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_fetched_kind_is_refused() {
    let mut value = fixture("14-review-task.json");
    let field = value.pointer_mut("/fetched/0/what").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_task(&serde_json::to_vec(&value).unwrap())
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_side_is_refused() {
    let mut value = fixture("16-review-result.json");
    let field = value.pointer_mut("/review/comments/0/side").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_result(&serde_json::to_vec(&value).unwrap(), Action::PrReview)
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_post_mode_is_refused() {
    let mut value = fixture("18-minimal-config.json");
    value["flight"][0]["post"] = json!("held");
    let field = value.pointer_mut("/flight/0/post").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_config_json(&serde_json::to_vec(&value).unwrap())
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn map_form_command_outcome_is_refused() {
    let mut value = fixture("16-review-result.json");
    let field = value.pointer_mut("/status").unwrap();
    let variant = field.as_str().unwrap().to_owned();
    *field = json!({variant: null});
    assert_eq!(
        decode_result(&serde_json::to_vec(&value).unwrap(), Action::PrReview)
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}

#[test]
fn reason_requires_a_string_or_null() {
    for reason in [json!({"expired": null}), json!([]), json!(1), json!(true)] {
        let mut value = fixture("08-reply-declined-expired.json");
        *value.pointer_mut("/reason").unwrap() = reason;
        assert_eq!(
            decode_post(&value.to_string()).unwrap_err().phrase(),
            "a malformed field"
        );
    }
    for reason in [json!("expired"), Value::Null] {
        let mut value = fixture("08-reply-declined-expired.json");
        *value.pointer_mut("/reason").unwrap() = reason;
        assert!(decode_post(&value.to_string()).is_ok());
    }
}
