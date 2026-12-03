use flight_core::contract::*;
use serde_json::{Value, json};

fn request(note: Option<String>) -> Post {
    Post::Request(RequestPost {
        to: "alex".into(),
        action: Action::PrReview,
        params: Params {
            repo: "example/widgets".into(),
            pr: 42,
        },
        note,
    })
}
#[test]
fn post_fields_and_classification() {
    for body in [
        "plain text",
        "[]",
        "{}",
        r#"{"kind":"chat"}"#,
        r#"{"kind":4}"#,
    ] {
        assert_eq!(decode_post(body).unwrap(), None);
    }
    assert_eq!(
        decode_post(r#"{"kind":"flight/request/2"}"#)
            .unwrap_err()
            .phrase(),
        "not a flight kind"
    );
    let value = request(None);
    assert_eq!(
        decode_post(&encode_post(&value).unwrap()).unwrap(),
        Some(value)
    );
    let base = json!({"kind":"flight/request/1","to":"alex","action":"pr.review","params":{"repo":"example/widgets","pr":42}});
    for (field, value, phrase) in [
        ("to", json!("alex "), "not a name"),
        ("action", json!("pr.merge"), "not an action"),
        ("extra", json!(true), "an unknown field"),
    ] {
        let mut v = base.clone();
        v[field] = value;
        assert_eq!(decode_post(&v.to_string()).unwrap_err().phrase(), phrase);
    }
    for (value, phrase) in [
        (json!(0), "not a pull request number"),
        (json!("42"), "a malformed field"),
        (json!(-1), "a malformed field"),
        (json!(1.5), "a malformed field"),
        (
            json!(9_007_199_254_740_992_u64),
            "not a pull request number",
        ),
    ] {
        let mut v = base.clone();
        v["params"]["pr"] = value;
        assert_eq!(decode_post(&v.to_string()).unwrap_err().phrase(), phrase);
    }
    let duplicate = r#"{"kind":"flight/claim/1","request":1,"request":2}"#;
    assert_eq!(
        decode_post(duplicate).unwrap_err().phrase(),
        "a malformed field"
    );
}
#[test]
fn oversized_notes_and_posts_are_refused() {
    assert!(encode_post(&request(Some("a".repeat(NOTE_MAX_BYTES)))).is_ok());
    assert_eq!(
        encode_post(&request(Some("a".repeat(NOTE_MAX_BYTES + 1))))
            .unwrap_err()
            .phrase(),
        "the note is too long"
    );
    assert_eq!(
        decode_post(&"x".repeat(4097)).unwrap_err().phrase(),
        "the post is larger than 4 KiB"
    );
    assert_eq!(
        encode_post(&request(Some("\"".repeat(NOTE_MAX_BYTES))))
            .unwrap_err()
            .phrase(),
        "the post is larger than 4 KiB"
    );
}
#[test]
fn escaped_posts_fit_radio_request_lines() {
    for c in ['"', '\\', '\n', '\t', 'é', '😀'] {
        let mut longest = None;
        for n in 0..=NOTE_MAX_BYTES / c.len_utf8() {
            if let Ok(body) = encode_post(&request(Some(c.to_string().repeat(n)))) {
                longest = Some(body);
            }
        }
        let body = longest.unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        assert!(!value["note"].as_str().unwrap().is_empty(), "{c:?}");
        assert!(body.len() <= POST_BODY_MAX_BYTES);
        let line=serde_json::to_string(&json!({"v":1,"op":"post","room":"r".repeat(64),"author":{"kind":"a".repeat(40),"name":"😀".repeat(64)},"body":body})).unwrap();
        assert!(line.len() <= RADIO_REQUEST_LINE_MAX_BYTES);
    }
}
#[test]
fn summary_fitting_preserves_text_and_longest_prefix() {
    assert_eq!(
        fit_summary(7, "hello", None).unwrap().summary.as_deref(),
        Some("hello")
    );
    let link = Some("https://example.invalid/42");
    for c in ['a', '😀', '"'] {
        let input = c.to_string().repeat(16000 / c.len_utf8());
        let reply = fit_summary(7, &input, link).unwrap();
        assert_eq!(reply.link.as_deref(), link);
        let summary = reply.summary.clone().unwrap();
        let prefix = summary.strip_suffix(CUT_MARK).unwrap();
        assert!(input.starts_with(prefix));
        let body = encode_post(&Post::Result(reply.clone())).unwrap();
        assert!(body.len() <= 4096 && body.len() > 4088);
        let mut longer = reply;
        longer.summary = Some(format!("{prefix}{c}{CUT_MARK}"));
        assert_eq!(
            encode_post(&Post::Result(longer)).unwrap_err().phrase(),
            "the post is larger than 4 KiB"
        );
    }
}
#[test]
fn errors_never_echo_input() {
    let mut v = json!({"kind":"flight/request/1","to":"alex","action":"pr.review","params":{"repo":"example/widgets","pr":42}});
    for field in ["ZZPLANTEDZZ", "to", "note"] {
        let mut bad = v.clone();
        bad[field] = match field {
            "to" => json!("ZZPLANTEDZZ "),
            "note" => json!("ZZPLANTEDZZ".repeat(1000)),
            _ => json!(true),
        };
        let error = decode_post(&bad.to_string()).unwrap_err();
        assert!(!error.to_string().contains("ZZPLANTEDZZ"));
    }
    v["params"]["ZZPLANTEDZZ"] = json!(true);
    assert_eq!(
        decode_post(&v.to_string()).unwrap_err().phrase(),
        "an unknown field"
    );
}
#[test]
fn result_post_field_combinations() {
    let base = json!({"kind":"flight/result/1","request":7,"status":"done","summary":"fine","link":"https://example.invalid"});
    assert!(decode_post(&base.to_string()).is_ok());
    let mut v = base.clone();
    v["reason"] = json!("refused");
    assert_eq!(
        decode_post(&v.to_string()).unwrap_err().phrase(),
        "a reason without declined"
    );
    let mut v = base;
    v["status"] = json!("held");
    assert_eq!(
        decode_post(&v.to_string()).unwrap_err().phrase(),
        "a summary or link without done"
    );
    let mut v = json!({"kind":"flight/claim/1","request":0});
    assert_eq!(
        decode_post(&v.to_string()).unwrap_err().phrase(),
        "not a seq"
    );
    v["request"] = Value::from(1);
    assert!(decode_post(&v.to_string()).is_ok());
}

#[test]
fn room_summary_size_is_measured_on_encoded_body() {
    let input = "a".repeat(SUMMARY_MAX_BYTES + 1);
    let reply = ResultPost {
        request: 7,
        status: Status::Done,
        reason: None,
        summary: Some(input.clone()),
        link: None,
    };
    assert_eq!(
        encode_post(&Post::Result(reply)).unwrap_err().phrase(),
        "the post is larger than 4 KiB"
    );
    let fitted = fit_summary(7, &input, None).unwrap();
    assert!(fitted.summary.as_deref().unwrap().ends_with(CUT_MARK));
    assert!(encode_post(&Post::Result(fitted)).unwrap().len() <= POST_BODY_MAX_BYTES);
}
