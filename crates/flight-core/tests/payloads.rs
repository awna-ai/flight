use flight_core::contract::*;
use serde_json::{Value, json};

fn task() -> Value {
    json!({"version":1,"action":"pr.review","params":{"repo":"example/widgets","pr":42},
    "request":{"room":"desk","network":null,"seq":7},
    "requester":{"network":null,"author_host":"laptop","kind":"assistant","name":"sam","fingerprint":null},
    "note":{"trust":"untrusted","written_by":"the requester","text":"Please review."},
    "workdir":"/home/alex/run","head_commit":"a".repeat(40),
    "fetched":[{"what":"pr_title","path":"pr/title.txt","bytes":31,"truncated":false,"trust":"untrusted","written_by":"the author"}],
    "allow":null,"limits":{"minutes":15,"result_max_bytes":1048576}})
}
fn config() -> Value {
    json!({"member":"alex","room":[{"id":"desk","network":null}],"flight":[{"name":"review","match":{"action":"pr.review","room":"desk","from":[{"host":"laptop","name":"sam","fingerprint":null}]},"command":["command"]}]})
}
#[test]
fn task_round_trip_and_trust_labels() {
    let v = task();
    let decoded = decode_task(&serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&encode_task(&decoded).unwrap()).unwrap(),
        v
    );
    for pointer in ["/note/trust", "/fetched/0/trust"] {
        let mut bad = v.clone();
        let parent = pointer.rsplit_once('/').unwrap().0;
        bad.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("trust");
        assert_eq!(
            decode_task(&serde_json::to_vec(&bad).unwrap())
                .unwrap_err()
                .phrase(),
            "a missing field"
        );
        *bad.pointer_mut(parent)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .entry("trust")
            .or_insert(Value::Null) = json!("trusted");
        assert_eq!(
            decode_task(&serde_json::to_vec(&bad).unwrap())
                .unwrap_err()
                .phrase(),
            "a malformed field"
        );
    }
}
#[test]
fn task_field_rules() {
    for (pointer, value, phrase) in [
        ("/version", json!(2), "not a contract version"),
        ("/request/room", json!("../desk"), "not a room id"),
        ("/request/network", json!("bad"), "not a network id"),
        ("/request/seq", json!(0), "not a seq"),
        ("/requester/network", json!("bad"), "not a network id"),
        ("/requester/author_host", json!("desk "), "not a name"),
        ("/requester/kind", json!("Assistant"), "not a member kind"),
        ("/requester/name", json!("sam "), "not a name"),
        ("/requester/fingerprint", json!("bad"), "not a fingerprint"),
        (
            "/note/text",
            json!("a".repeat(3073)),
            "the note is too long",
        ),
        ("/note/written_by", json!(""), "not written by"),
        ("/workdir", json!("relative"), "not an absolute path"),
        ("/head_commit", json!("bad"), "not a commit id"),
        ("/fetched/0/path", json!("a/../b"), "not a relative path"),
        (
            "/fetched/0/bytes",
            json!(1025),
            "a fetched item over its cap",
        ),
        ("/allow", json!("relative"), "not an absolute path"),
        ("/limits/minutes", json!(0), "a limit out of range"),
        (
            "/limits/result_max_bytes",
            json!(1048577),
            "a limit out of range",
        ),
    ] {
        let mut v = task();
        *v.pointer_mut(pointer).unwrap() = value;
        assert_eq!(
            decode_task(&serde_json::to_vec(&v).unwrap())
                .unwrap_err()
                .phrase(),
            phrase,
            "{pointer}"
        );
    }
    let mut v = task();
    v["fetched"] = json!([v["fetched"][0].clone(), v["fetched"][0].clone()]);
    assert_eq!(
        decode_task(&serde_json::to_vec(&v).unwrap())
            .unwrap_err()
            .phrase(),
        "a duplicate name"
    );
}
#[test]
fn task_and_result_size_caps() {
    let mut v = task();
    let mut items = Vec::new();
    for n in 0..32 {
        let mut item = v["fetched"][0].clone();
        item["path"] = json!(format!("{}{:02}", "\"".repeat(1022), n));
        items.push(item);
    }
    v["fetched"] = json!(items);
    let bytes = serde_json::to_vec(&v).unwrap();
    assert!(bytes.len() > TASK_MAX_BYTES);
    assert_eq!(
        decode_task(&bytes).unwrap_err().phrase(),
        "the task is too large"
    );
    let typed: Task = serde_json::from_value(v).unwrap();
    assert_eq!(
        encode_task(&typed).unwrap_err().phrase(),
        "the task is too large"
    );
    assert_eq!(
        decode_result(&vec![b'x'; RESULT_MAX_BYTES + 1], Action::PrReview)
            .unwrap_err()
            .phrase(),
        "the result is too large"
    );
    assert_eq!(
        decode_result(&[255], Action::PrReview)
            .unwrap_err()
            .phrase(),
        "a malformed field"
    );
}
#[test]
fn result_action_and_comment_rules() {
    let v = json!({"version":1,"status":"done","summary":"fine","review":{"body":"review","comments":[{"path":"src/lib.rs","line":12,"side":"RIGHT","body":"look here"}]}});
    assert!(decode_result(&serde_json::to_vec(&v).unwrap(), Action::PrReview).is_ok());
    for (pointer, value, phrase) in [
        ("/version", json!(2), "not a contract version"),
        ("/summary", json!(""), "a summary is missing"),
        (
            "/summary",
            json!("a".repeat(16385)),
            "the summary is too long",
        ),
        ("/review/body", json!("\u{1}"), "not plain text"),
        (
            "/review/body",
            json!("a".repeat(65537)),
            "the review is too long",
        ),
        ("/review/comments/0/line", json!(0), "not a line number"),
        (
            "/review/comments/0/side",
            json!("right"),
            "a malformed field",
        ),
        (
            "/review/comments/0/path",
            json!("../a"),
            "not a relative path",
        ),
        ("/review/comments/0/body", json!(""), "not a comment body"),
        ("/review", Value::Null, "a review is missing"),
    ] {
        let mut bad = v.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert_eq!(
            decode_result(&serde_json::to_vec(&bad).unwrap(), Action::PrReview)
                .unwrap_err()
                .phrase(),
            phrase,
            "{pointer}"
        );
    }
    for action in [Action::PrSummarize, Action::CiExplain] {
        assert_eq!(
            decode_result(&serde_json::to_vec(&v).unwrap(), action)
                .unwrap_err()
                .phrase(),
            "an output for another action"
        );
    }
    for status in ["refused", "failed"] {
        let v = json!({"version":1,"status":status,"summary":"","review":null});
        assert!(decode_result(&serde_json::to_vec(&v).unwrap(), Action::PrReview).is_ok());
    }
}
#[test]
fn exit_codes() {
    for (code, outcome) in [
        (Some(0), CommandOutcome::Done),
        (Some(2), CommandOutcome::Refused),
        (Some(3), CommandOutcome::Failed),
        (Some(1), CommandOutcome::Failed),
        (Some(137), CommandOutcome::Failed),
        (None, CommandOutcome::Failed),
    ] {
        assert_eq!(outcome_from_exit(code), outcome);
    }
}
#[test]
fn config_defaults_and_structural_rules() {
    let base = config();
    let cfg: Config = serde_json::from_value(base.clone()).unwrap();
    cfg.validate().unwrap();
    assert_eq!(cfg.flight[0].post, PostMode::Held);
    assert_eq!(
        cfg.flight[0].limits,
        Limits {
            minutes: 15,
            wait_minutes: 30,
            per_day: 10,
            queue: 5
        }
    );
    let mut partial = base.clone();
    partial["flight"][0]["limits"] = json!({"minutes":20});
    let cfg: Config = serde_json::from_value(partial).unwrap();
    assert_eq!(
        cfg.flight[0].limits,
        Limits {
            minutes: 20,
            ..Limits::default()
        }
    );
    for (pointer, value, phrase) in [
        ("/member", json!("alex "), "not a name"),
        ("/room/0/id", json!("a/b"), "not a room id"),
        ("/room/0/network", json!("bad"), "not a network id"),
        ("/flight/0/name", json!(""), "not a name"),
        ("/flight/0/command", json!([]), "not a command"),
        ("/flight/0/command", json!(["a\0"]), "not a command"),
        ("/flight/0/match/from", json!([]), "not a requester rule"),
        ("/flight/0/match/room", json!("a/b"), "not a room id"),
    ] {
        let mut v = base.clone();
        *v.pointer_mut(pointer).unwrap() = value;
        let c: Config = serde_json::from_value(v).unwrap();
        assert_eq!(c.validate().unwrap_err().phrase(), phrase, "{pointer}");
    }
    for (key, value, phrase) in [
        ("env", json!(["path"]), "not a variable name"),
        ("env", json!(["PATH", "PATH"]), "a duplicate name"),
        ("repos", json!(["a/b/c"]), "not a repository"),
        ("limits", json!({"minutes":241}), "a limit out of range"),
    ] {
        let mut v = base.clone();
        v["flight"][0][key] = value;
        let c: Config = serde_json::from_value(v).unwrap();
        assert_eq!(c.validate().unwrap_err().phrase(), phrase);
    }
    let mut v = base;
    v["flight"] = json!([v["flight"][0].clone(), v["flight"][0].clone()]);
    let c: Config = serde_json::from_value(v).unwrap();
    assert_eq!(c.validate().unwrap_err().phrase(), "a duplicate name");
}

#[test]
fn all_collection_caps_and_fetched_kind_caps() {
    let base = config();
    for (key, count) in [("room", ROOMS_MAX + 1), ("flight", FLIGHTS_MAX + 1)] {
        let mut v = base.clone();
        v[key] = Value::Array(vec![v[key][0].clone(); count]);
        let cfg: Config = serde_json::from_value(v).unwrap();
        assert_eq!(cfg.validate().unwrap_err().phrase(), "too many items");
    }
    for (pointer, count, item) in [
        (
            "from",
            FROM_MAX + 1,
            base["flight"][0]["match"]["from"][0].clone(),
        ),
        ("repos", REPOS_MAX + 1, json!("example/widgets")),
        ("env", ENV_MAX_NAMES + 1, json!("PATH")),
    ] {
        let mut v = base.clone();
        if pointer == "from" {
            v["flight"][0]["match"][pointer] = Value::Array(vec![item; count]);
        } else {
            v["flight"][0][pointer] = Value::Array(vec![item; count]);
        }
        let cfg: Config = serde_json::from_value(v).unwrap();
        assert_eq!(cfg.validate().unwrap_err().phrase(), "too many items");
    }
    for args in [
        vec!["x".to_owned(); COMMAND_MAX_ARGS + 1],
        vec!["x".repeat(COMMAND_ARG_MAX_BYTES + 1)],
        vec![String::new()],
    ] {
        let mut v = base.clone();
        v["flight"][0]["command"] = json!(args);
        let cfg: Config = serde_json::from_value(v).unwrap();
        assert_eq!(cfg.validate().unwrap_err().phrase(), "not a command");
    }
    for (kind, cap) in [
        ("pr_title", 1024),
        ("pr_body", 262144),
        ("pr_diff", 2097152),
        ("ci_checks", 262144),
        ("ci_log", 1048576),
    ] {
        let mut v = task();
        v["fetched"][0]["what"] = json!(kind);
        v["fetched"][0]["bytes"] = json!(cap);
        assert!(decode_task(&serde_json::to_vec(&v).unwrap()).is_ok());
        v["fetched"][0]["bytes"] = json!(cap + 1);
        assert_eq!(
            decode_task(&serde_json::to_vec(&v).unwrap())
                .unwrap_err()
                .phrase(),
            "a fetched item over its cap"
        );
    }
    let mut v = task();
    v["fetched"] = Value::Array(vec![v["fetched"][0].clone(); FETCHED_MAX_ITEMS + 1]);
    assert_eq!(
        decode_task(&serde_json::to_vec(&v).unwrap())
            .unwrap_err()
            .phrase(),
        "too many items"
    );
    let comment = json!({"path":"src/lib.rs","line":1,"side":"LEFT","body":"look here"});
    let v = json!({"version":1,"status":"done","summary":"fine","review":{"body":"","comments":vec![comment;COMMENTS_MAX+1]}});
    assert_eq!(
        decode_result(&serde_json::to_vec(&v).unwrap(), Action::PrReview)
            .unwrap_err()
            .phrase(),
        "too many items"
    );
}

#[test]
fn config_limit_ranges_and_deferred_checks() {
    for (field, max) in [
        ("minutes", 240),
        ("wait_minutes", 1440),
        ("per_day", 1000),
        ("queue", 100),
    ] {
        for (value, valid) in [
            (0, field == "queue"),
            (1, true),
            (max, true),
            (max + 1, false),
        ] {
            let mut v = config();
            v["flight"][0]["limits"] = json!({field:value});
            let cfg: Config = serde_json::from_value(v).unwrap();
            assert_eq!(cfg.validate().is_ok(), valid, "{field}={value}");
        }
    }
    let mut v = config();
    v["room"][0]["network"] = json!("a".repeat(64));
    v["flight"][0]["match"]["room"] = json!("another-room");
    v["flight"][0]["allow"] = json!("../allow.json");
    let cfg: Config = serde_json::from_value(v).unwrap();
    assert!(
        cfg.validate().is_ok(),
        "filesystem and room-membership rules belong to the next step"
    );
}
