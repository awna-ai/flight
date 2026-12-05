use serde_json::{Value, json};
use std::{
    ffi::OsString,
    io::Write,
    time::{Duration, Instant},
};
pub mod check;
pub mod init;
pub mod show;
#[derive(Debug, PartialEq)]
pub enum Command {
    Serve,
    Help,
    Init {
        member: String,
        room: String,
        from_host: String,
        from_name: String,
        repos: Vec<String>,
    },
    Check,
    Socket {
        request: Value,
        json: bool,
    },
    Request {
        request: Value,
        json: bool,
        wait: Option<Duration>,
    },
}
pub const USAGE: &str = "usage: flight serve\n       flight init --member <name> --room <room id> --from-host <host> --from-name <name> --repo <owner/name>...\n       flight check\n       flight runs [--limit N] [--json]\n       flight runs --asked [--limit N] [--json]\n       flight held [--json] [[--] <room> <seq>]\n       flight approve [--json] [--] <room> <seq>\n       flight decline [--json] [--] <room> <seq>\n       flight request <action> --to <member> --room <room> --repo <owner/name> --pr <n> [--note <text>] [--wait [--timeout <minutes>]] [--json]\n       flight help";
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Command> {
    let args: Vec<String> = args
        .into_iter()
        .map(OsString::into_string)
        .collect::<Result<_, _>>()
        .ok()?;
    let (op, rest) = args.split_first()?;
    if op == "init" {
        return init::parse(rest);
    }
    if op == "check" {
        return rest.is_empty().then_some(Command::Check);
    }
    if matches!(op.as_str(), "serve" | "help" | "--help" | "-h") {
        return rest.is_empty().then_some(if op == "serve" {
            Command::Serve
        } else {
            Command::Help
        });
    }
    if op == "request" {
        return parse_request(rest);
    }
    if !matches!(op.as_str(), "runs" | "held" | "approve" | "decline") {
        return None;
    }
    let mut json = false;
    let mut limit = None;
    let mut asked = false;
    let mut pos = Vec::new();
    let mut positional = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            _ if positional => pos.push(arg),
            "--" => positional = true,
            "--json" if !json => json = true,
            "--asked" if op == "runs" && !asked => asked = true,
            "--limit" if op == "runs" && limit.is_none() => {
                let n = number(it.next()?, 500)?;
                limit = Some(n);
            }
            "--json" => return None,
            _ if arg.starts_with('-') => return None,
            _ => pos.push(arg),
        }
    }
    let mut request = json!({"v":1,"op":if asked { "asked" } else { op }});
    if op == "runs" {
        if !pos.is_empty() {
            return None;
        }
        if let Some(n) = limit {
            request["limit"] = json!(n);
        }
    } else if !(op == "held" && pos.is_empty()) {
        if pos.len() != 2 || !flight_core::contract::is_room_id(pos[0]) {
            return None;
        }
        request["room"] = json!(pos[0]);
        request["seq"] = json!(number(pos[1], 9_007_199_254_740_991)?);
    }
    Some(Command::Socket { request, json })
}
fn parse_request(args: &[String]) -> Option<Command> {
    let mut fields = serde_json::Map::new();
    let (mut action, mut json, mut wait, mut timeout) = (None, false, false, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--to" | "--room" | "--repo" | "--pr" | "--note" => {
                let key = &arg[2..];
                if fields.contains_key(key) {
                    return None;
                }
                fields.insert(key.into(), Value::String(it.next()?.clone()));
            }
            "--json" if !json => json = true,
            "--wait" if !wait => wait = true,
            "--timeout" if timeout.is_none() => timeout = Some(number(it.next()?, 1440)?),
            "pr.review" | "pr.summarize" | "ci.explain" if action.is_none() => action = Some(arg),
            _ => return None,
        }
    }
    if timeout.is_some() && !wait {
        return None;
    }
    let room = fields.get("room")?.as_str()?;
    if !flight_core::contract::is_room_id(room) {
        return None;
    }
    let mut request = json!({"v":1,"op":"request","room":room,"to":fields.get("to")?,"action":action?,"params":{"repo":fields.get("repo")?,"pr":number(fields.get("pr")?.as_str()?,9_007_199_254_740_991)?}});
    if let Some(note) = fields.get("note") {
        request["note"] = note.clone();
    }
    Some(Command::Request {
        request,
        json,
        wait: wait.then(|| Duration::from_secs(timeout.unwrap_or(30) * 60)),
    })
}
fn validate_request(request: &Value) -> Result<(), &'static str> {
    use flight_core::contract::{Post, RequestPost, encode_post};
    let post: RequestPost = serde_json::from_value(json!({"to":request["to"],"action":request["action"],"params":request["params"],"note":request.get("note")})).map_err(|_| "not a request")?;
    encode_post(&Post::Request(post))
        .map(|_| ())
        .map_err(|e| e.phrase())
}
pub fn request(
    request: &Value,
    json: bool,
    limit: Option<Duration>,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    if let Err(phrase) = validate_request(request) {
        write_output(stderr, &format!("flight: {phrase}\n"));
        return 2;
    }
    let state = match flight_core::config::state_dir() {
        Ok(s) => s,
        Err(e) => {
            write_output(stderr, &format!("flight: {}\n", e.phrase()));
            return 1;
        }
    };
    let socket = crate::socket::socket_path(&state);
    let answer = match crate::socket::call(&socket, request) {
        Ok(a) => a,
        Err(e) => {
            write_output(stderr, &format!("flight: {e}\n"));
            return 1;
        }
    };
    let Some(limit) = limit.filter(|_| answer.get("ok") == Some(&Value::Bool(true))) else {
        return render_to(request, &answer, json, stdout, stderr);
    };
    let (Some(room), Some(seq)) = (
        answer.get("room").and_then(Value::as_str),
        answer.get("seq").and_then(Value::as_u64),
    ) else {
        write_output(
            stderr,
            "flight: the companion's answer was not understood\n",
        );
        return 1;
    };
    show_asked(&answer, json, stdout, stderr);
    let poll_request = json!({"v":1,"op":"asked","room":room,"seq":seq});
    wait_for_reply(
        || crate::socket::call(&socket, &poll_request),
        std::thread::sleep,
        Instant::now,
        limit,
        json,
        stdout,
        stderr,
    )
}
fn show_asked(answer: &Value, json: bool, stdout: &mut dyn Write, stderr: &mut dyn Write) {
    if !json {
        render_to(&json!({"op":"request"}), answer, false, stdout, stderr);
    }
}
fn wait_for_reply(
    mut poll: impl FnMut() -> Result<Value, &'static str>,
    mut sleep: impl FnMut(Duration),
    mut now: impl FnMut() -> Instant,
    limit: Duration,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let start = now();
    let mut previous = None;
    loop {
        let answer = match poll() {
            Ok(a) if a.get("ok") == Some(&Value::Bool(true)) => a,
            Ok(a) => {
                let error = a
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("the companion's answer was not understood");
                write_output(stderr, &format!("flight: {}\n", show::escape_line(error)));
                return 1;
            }
            Err(error) => {
                write_output(stderr, &format!("flight: {}\n", show::escape_line(error)));
                return 1;
            }
        };
        let Some(ask) = answer.get("ask") else {
            write_output(
                stderr,
                "flight: the companion's answer was not understood\n",
            );
            return 1;
        };
        let Some(replies) = ask.get("replies").and_then(Value::as_array) else {
            write_output(
                stderr,
                "flight: the companion's answer was not understood\n",
            );
            return 1;
        };
        let latest = show::latest_reply(replies);
        if let Some(reply) = latest {
            let Some(status) = reply.get("status").and_then(Value::as_str) else {
                write_output(
                    stderr,
                    "flight: the companion's answer was not understood\n",
                );
                return 1;
            };
            let Some(line) = show::reply_status(reply) else {
                write_output(
                    stderr,
                    "flight: the companion's answer was not understood\n",
                );
                return 1;
            };
            if previous.as_deref() != Some(status) {
                if !json {
                    write_output(stdout, &format!("{line}\n"));
                }
                previous = Some(status.to_owned());
            }
            if matches!(
                status,
                "done" | "declined" | "not_taken" | "busy" | "failed"
            ) {
                if json {
                    write_output(stdout, &format!("{}\n", show::ascii_json(&answer)));
                } else if status == "done" {
                    let Some(details) = show::reply_details(reply) else {
                        write_output(
                            stderr,
                            "flight: the companion's answer was not understood\n",
                        );
                        return 1;
                    };
                    write_output(stdout, &details);
                }
                return if status == "done" { 0 } else { 4 };
            }
        }
        let elapsed = now().saturating_duration_since(start);
        if elapsed < limit {
            sleep(Duration::from_secs(2).min(limit - elapsed));
        }
        if now().saturating_duration_since(start) >= limit {
            if json {
                write_output(stdout, &format!("{}\n", show::ascii_json(&answer)));
            }
            write_output(stderr, "flight: no final answer in time\n");
            return 5;
        }
    }
}

fn number(s: &str, max: u64) -> Option<u64> {
    if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().filter(|n| (1..=max).contains(n))
}
pub fn write_output(writer: &mut dyn Write, text: &str) {
    let _ = writer.write_all(text.as_bytes());
    let _ = writer.flush();
}
fn render_to(
    request: &Value,
    answer: &Value,
    json: bool,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let (code, out, err) = show::render(request, answer, json);
    write_output(stdout, &out);
    write_output(stderr, &err);
    code
}
pub fn dispatch(request: &Value, json: bool, stdout: &mut dyn Write, stderr: &mut dyn Write) -> u8 {
    let state = match flight_core::config::state_dir() {
        Ok(s) => s,
        Err(e) => {
            write_output(stderr, &format!("flight: {}\n", e.phrase()));
            return 1;
        }
    };
    match crate::socket::call(&crate::socket::socket_path(&state), request) {
        Ok(answer) => render_to(request, &answer, json, stdout, stderr),
        Err(phrase) => {
            write_output(stderr, &format!("flight: {phrase}\n"));
            1
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn p(s: &str) -> Option<Command> {
        parse(s.split_whitespace().map(OsString::from))
    }
    #[test]
    fn init_and_check_parse() {
        let flags = [
            ("--member", "worker"),
            ("--room", "desk"),
            ("--from-host", "host"),
            ("--from-name", "sender"),
            ("--repo", "owner/project"),
        ];
        let args = |pairs: &[(&str, &str)]| {
            std::iter::once(OsString::from("init"))
                .chain(
                    pairs
                        .iter()
                        .flat_map(|(k, v)| [OsString::from(k), OsString::from(v)]),
                )
                .collect::<Vec<_>>()
        };
        assert!(parse(args(&flags)).is_some());
        let mut two = args(&flags);
        two.extend(["--repo", "owner/other"].map(OsString::from));
        assert_eq!(
            parse(two),
            Some(Command::Init {
                member: "worker".into(),
                room: "desk".into(),
                from_host: "host".into(),
                from_name: "sender".into(),
                repos: vec!["owner/project".into(), "owner/other".into()],
            })
        );
        for i in 0..flags.len() {
            let mut missing = flags.to_vec();
            missing.remove(i);
            assert!(parse(args(&missing)).is_none(), "missing {i}");
            let mut repeated = flags.to_vec();
            repeated.push(flags[i]);
            assert!(parse(args(&repeated)).is_none(), "repeated {i}");
        }
        for (i, bad) in [
            (0, ""),
            (1, "bad/room"),
            (2, "\n"),
            (3, " leading"),
            (4, "bad"),
        ] {
            let mut invalid = flags;
            invalid[i].1 = bad;
            assert!(parse(args(&invalid)).is_none());
        }
        for extra in [
            vec!["--other", "value"],
            vec!["extra"],
            vec!["--repo", "OWNER/PROJECT"],
            vec!["--repo"],
        ] {
            let mut invalid = args(&flags);
            invalid.extend(extra.into_iter().map(OsString::from));
            assert!(parse(invalid).is_none());
        }
        let mut many = args(&flags);
        for i in 0..16 {
            many.extend([
                OsString::from("--repo"),
                OsString::from(format!("owner/project{i}")),
            ]);
        }
        assert!(parse(many).is_none());
        assert_eq!(p("check"), Some(Command::Check));
        assert!(p("check extra").is_none());
    }
    #[test]
    fn failing_writers_keep_answer_code() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
        }
        for (answer, expected) in [
            (json!({"ok":true,"outcome":"posted"}), 0),
            (json!({"ok":true,"outcome":"expired"}), 3),
            (json!({"ok":false,"error":"no such held result"}), 1),
        ] {
            assert_eq!(
                render_to(
                    &json!({"op":"approve"}),
                    &answer,
                    false,
                    &mut Broken,
                    &mut Broken
                ),
                expected
            );
        }
    }
    #[test]
    fn request_shapes() {
        assert_eq!(
            p("held -- -ops 1"),
            Some(Command::Socket {
                request: json!({"v":1,"op":"held","room":"-ops","seq":1}),
                json: false
            })
        );
        assert_eq!(
            p("approve --json -- -ops 2"),
            Some(Command::Socket {
                request: json!({"v":1,"op":"approve","room":"-ops","seq":2}),
                json: true
            })
        );
        assert_eq!(
            p("held -- -- 1"),
            Some(Command::Socket {
                request: json!({"v":1,"op":"held","room":"--","seq":1}),
                json: false
            })
        );
        for op in ["held", "approve", "decline"] {
            assert_eq!(
                p(&format!("{op} desk 3")),
                Some(Command::Socket {
                    request: json!({"v":1,"op":op,"room":"desk","seq":3}),
                    json: false
                })
            );
        }
    }
    #[test]
    fn parsing() {
        for s in [
            "serve",
            "help",
            "--help",
            "-h",
            "runs",
            "runs --json --limit 500",
            "held",
            "held --json desk 1",
            "approve desk --json 9007199254740991",
            "decline desk 1",
            "held -- -ops 1",
            "approve --json -- -ops 2",
        ] {
            assert!(p(s).is_some(), "{s}");
        }
        for s in [
            "",
            "unknown",
            "held -ops 1",
            "held -- desk 1 --json",
            "held -- desk 1 --limit",
            "runs -- --limit 5",
            "held -desk 1",
            "held desk 007",
            "approve desk 0001",
            "runs --limit 007",
            "held bad/room 1",
            "held é 1",
            "held desk -1",
            "held desk",
            "approve desk 0",
            "approve desk 9007199254740992",
            "runs --limit 0",
            "runs --limit 501",
            "runs --json --json",
            "decline desk 1 extra",
            "serve extra",
            "runs --limit 1 --limit 2",
            "runs --limit -1",
        ] {
            assert!(p(s).is_none(), "{s}");
        }
        assert!(parse(["held", "", "1"].map(OsString::from)).is_none());
        use std::os::unix::ffi::OsStringExt;
        assert!(
            parse([
                OsString::from("held"),
                OsString::from_vec(vec![255]),
                OsString::from("1")
            ])
            .is_none()
        );
        assert_eq!(
            p("runs --limit 2"),
            Some(Command::Socket {
                request: json!({"v":1,"op":"runs","limit":2}),
                json: false
            })
        );
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;
    #[test]
    fn request_and_asked_parse() {
        for text in [
            "request pr.review --to sam --room desk --repo example/widgets --pr 42",
            "request --to sam --room desk --repo example/widgets --pr 42 ci.explain --note -text --wait --timeout 1 --json",
            "runs --asked --limit 5 --json",
        ] {
            assert!(
                parse(text.split_whitespace().map(OsString::from)).is_some(),
                "{text}"
            );
        }
    }
    #[test]
    fn request_shapes_and_rejections() {
        let base = "request pr.review --to sam --room desk --repo example/widgets --pr 42";
        let Some(Command::Request {
            request,
            json: false,
            wait: None,
        }) = parse(base.split_whitespace().map(OsString::from))
        else {
            panic!("not parsed");
        };
        assert_eq!(
            request,
            json!({"v":1,"op":"request","to":"sam","room":"desk","action":"pr.review","params":{"repo":"example/widgets","pr":42}})
        );
        for action in ["pr.review", "pr.summarize", "ci.explain"] {
            let text = format!(
                "request --to sam --room desk --repo example/widgets --pr 42 --note -text {action} --wait --timeout 1440 --json"
            );
            let Some(Command::Request {
                request,
                json,
                wait,
            }) = parse(text.split_whitespace().map(OsString::from))
            else {
                panic!("not parsed");
            };
            assert!(json);
            assert_eq!(wait, Some(Duration::from_secs(1440 * 60)));
            assert_eq!(
                request,
                json!({"v":1,"op":"request","room":"desk","to":"sam","action":action,"params":{"repo":"example/widgets","pr":42},"note":"-text"})
            );
        }
        for flag in [
            "--to sam",
            "--room desk",
            "--repo example/widgets",
            "--pr 42",
        ] {
            assert!(
                parse(
                    base.replace(flag, "")
                        .split_whitespace()
                        .map(OsString::from)
                )
                .is_none()
            );
            assert!(
                parse(
                    format!("{base} {flag}")
                        .split_whitespace()
                        .map(OsString::from)
                )
                .is_none()
            );
        }
        for suffix in [
            "--wait --wait",
            "--json --json",
            "--note a --note b",
            "--timeout 1",
            "--wait --timeout 0",
            "--wait --timeout 1441",
            "--wait --timeout 1 --timeout 2",
            "--unknown",
        ] {
            assert!(
                parse(
                    format!("{base} {suffix}")
                        .split_whitespace()
                        .map(OsString::from)
                )
                .is_none(),
                "{suffix}"
            );
        }
        for bad in [
            base.replace("pr.review", "unknown"),
            base.replace("desk", "bad/room"),
            "held --asked".into(),
            "runs --asked --asked".into(),
        ] {
            assert!(
                parse(bad.split_whitespace().map(OsString::from)).is_none(),
                "{bad}"
            );
        }
        assert_eq!(
            parse(["runs", "--asked", "--limit", "5", "--json"].map(OsString::from)),
            Some(Command::Socket {
                request: json!({"v":1,"op":"asked","limit":5}),
                json: true
            })
        );
    }
    #[test]
    fn note_bounds() {
        let mut req = json!({"v":1,"op":"request","room":"desk","to":"sam","action":"pr.review","params":{"repo":"example/widgets","pr":42},"note":""});
        let fixed = serde_json::to_string(&json!({"kind":"flight/request/1","to":"sam","action":"pr.review","params":{"repo":"example/widgets","pr":42},"note":""})).unwrap().len();
        let space = 4096 - fixed;
        let note = format!("{}{}", "\"".repeat(space / 2), "x".repeat(space % 2));
        req["note"] = json!(note);
        assert_eq!(validate_request(&req), Ok(()));
        req["note"] = json!(format!("{note}x"));
        assert_eq!(validate_request(&req), Err("the post is larger than 4 KiB"));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(request(&req, false, None, &mut out, &mut err), 2);
        assert!(out.is_empty());
        assert_eq!(
            String::from_utf8(err).unwrap(),
            "flight: the post is larger than 4 KiB\n"
        );
        req["note"] = json!("x".repeat(3073));
        assert_eq!(validate_request(&req), Err("the note is too long"));
    }
    fn drive(
        replies: Vec<Result<Value, &'static str>>,
        limit: u64,
        json: bool,
    ) -> (u8, String, String) {
        use std::{cell::Cell, collections::VecDeque};
        let mut replies: VecDeque<_> = replies.into();
        let elapsed = Cell::new(Duration::ZERO);
        let start = Instant::now();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        show_asked(
            &json!({"ok":true,"room":"desk","seq":57}),
            json,
            &mut out,
            &mut err,
        );
        let code = wait_for_reply(
            || {
                if replies.len() > 1 {
                    replies.pop_front().unwrap()
                } else {
                    replies.front().unwrap().clone()
                }
            },
            |d| elapsed.set(elapsed.get() + d),
            || start + elapsed.get(),
            Duration::from_secs(limit),
            json,
            &mut out,
            &mut err,
        );
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }
    fn answer(status: &str) -> Result<Value, &'static str> {
        Ok(json!({"ok":true,"ask":{"replies":[{"seq":1,"status":status}]}}))
    }
    #[test]
    fn wait_does_not_poll_at_deadline() {
        let (code, out, err) = drive(vec![answer("held"), answer("done")], 2, true);
        assert_eq!(code, 5);
        assert_eq!(err, "flight: no final answer in time\n");
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap()["ask"]["replies"][0]["status"],
            "held"
        );
    }
    #[test]
    fn wait_transitions() {
        assert_eq!(
            drive(
                vec![
                    answer("taken"),
                    answer("held"),
                    Ok(
                        json!({"ok":true,"ask":{"replies":[{"seq":1,"status":"done","summary":"Fine.","link":"https://github.com/example/widgets"}]}})
                    )
                ],
                30,
                false
            ),
            (
                0,
                "asked: desk 57\ntaken\nheld\ndone\n  Fine.\n  link: https://github.com/example/widgets\n".into(),
                String::new()
            )
        );
        assert_eq!(
            drive(vec![answer("held")], 3, false),
            (
                5,
                "asked: desk 57\nheld\n".into(),
                "flight: no final answer in time\n".into()
            )
        );
        assert_eq!(
            drive(vec![answer("not_taken")], 3, false),
            (4, "asked: desk 57\nnot taken\n".into(), String::new())
        );
        assert_eq!(
            drive(
                vec![answer("taken"), Err("the companion is not running")],
                3,
                false
            ),
            (
                1,
                "asked: desk 57\ntaken\n".into(),
                "flight: the companion is not running\n".into()
            )
        );
        assert_eq!(
            drive(
                vec![Ok(json!({"ok":false,"error":"no such request"}))],
                3,
                true
            ),
            (1, String::new(), "flight: no such request\n".into())
        );
        let (code, out, err) = drive(vec![answer("taken"), answer("not_taken")], 3, true);
        assert_eq!(code, 4);
        assert!(err.is_empty());
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap()["ask"]["replies"][0]["status"],
            "not_taken"
        );
    }
}
