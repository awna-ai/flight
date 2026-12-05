use serde_json::{Value, json};
use std::{ffi::OsString, io::Write};
pub mod show;
#[derive(Debug, PartialEq)]
pub enum Command {
    Serve,
    Help,
    Socket { request: Value, json: bool },
}
pub const USAGE: &str = "usage: flight serve\n       flight runs [--limit N] [--json]\n       flight held [[--] <room> <seq>] [--json]\n       flight approve [--] <room> <seq> [--json]\n       flight decline [--] <room> <seq> [--json]\n       flight help";
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Command> {
    let args: Vec<String> = args
        .into_iter()
        .map(OsString::into_string)
        .collect::<Result<_, _>>()
        .ok()?;
    let (op, rest) = args.split_first()?;
    if matches!(op.as_str(), "serve" | "help" | "--help" | "-h") {
        return rest.is_empty().then_some(if op == "serve" {
            Command::Serve
        } else {
            Command::Help
        });
    }
    if !matches!(op.as_str(), "runs" | "held" | "approve" | "decline") {
        return None;
    }
    let mut json = false;
    let mut limit = None;
    let mut pos = Vec::new();
    let mut positional = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            _ if positional => pos.push(arg),
            "--" => positional = true,
            "--json" if !json => json = true,
            "--limit" if op == "runs" && limit.is_none() => {
                let n = number(it.next()?, 500)?;
                limit = Some(n);
            }
            "--json" => return None,
            _ if arg.starts_with('-') => return None,
            _ => pos.push(arg),
        }
    }
    let mut request = json!({"v":1,"op":op});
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
