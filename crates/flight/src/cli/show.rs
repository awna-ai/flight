use serde_json::Value;
pub fn escape_line(s: &str) -> String {
    escape(s, false)
}
pub fn escape_block(s: &str) -> String {
    escape(s, true)
}
pub fn time(seconds: u64) -> String {
    let z = i128::from(seconds / 86400) + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += i128::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}
pub fn ascii_json(v: &Value) -> String {
    v.to_string()
        .chars()
        .map(|c| {
            if (' '..='~').contains(&c) {
                c.to_string()
            } else {
                let mut buf = [0; 2];
                c.encode_utf16(&mut buf)
                    .iter()
                    .map(|u| format!("\\u{u:04x}"))
                    .collect()
            }
        })
        .collect()
}
fn escape(s: &str, block: bool) -> String {
    s.chars()
        .map(|c| {
            // Unicode 16: Default_Ignorable_Code_Point union Cf, Zl and Zp.
            // https://www.unicode.org/Public/16.0.0/ucd/DerivedCoreProperties.txt
            // https://www.unicode.org/Public/16.0.0/ucd/extracted/DerivedGeneralCategory.txt
            let invisible = matches!(c,
                '\u{ad}' | '\u{34f}' | '\u{600}'..='\u{605}' | '\u{61c}'
                | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}' | '\u{8e2}'
                | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}'
                | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}');
            if c == '\\' {
                return "\\\\".into();
            }
            if (c.is_control() && !(block && c == '\n')) || invisible {
                c.escape_unicode().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}
pub fn render(request: &Value, answer: &Value, json: bool) -> (u8, String, String) {
    let result = text(request, answer);
    let (code, out, err) = match result {
        Some(x) => x,
        None => (
            1,
            String::new(),
            "flight: the companion's answer was not understood\n".into(),
        ),
    };
    if json {
        (code, format!("{}\n", ascii_json(answer)), String::new())
    } else {
        (code, out, err)
    }
}
fn string(v: &Value, key: &str) -> Option<String> {
    Some(escape_line(v.get(key)?.as_str()?))
}
fn integer(v: &Value, key: &str) -> Option<u64> {
    v.get(key)?.as_u64()
}
fn stamp(v: &Value, key: &str) -> Option<String> {
    Some(time(integer(v, key)?))
}
fn block(s: &str) -> String {
    escape_block(s)
        .split('\n')
        .map(|line| format!("  {line}\n"))
        .collect()
}
pub(super) fn latest_reply(replies: &[Value]) -> Option<&Value> {
    replies
        .iter()
        .max_by_key(|r| r.get("seq").and_then(Value::as_u64).unwrap_or(0))
}
pub(super) fn reply_status(reply: &Value) -> Option<String> {
    let mut status = match reply.get("status")?.as_str()? {
        "not_taken" => "not taken".to_owned(),
        "taken" | "held" | "done" | "declined" | "busy" | "failed" => string(reply, "status")?,
        _ => return None,
    };
    if let Some(reason) = reply.get("reason").filter(|v| !v.is_null()) {
        let reason = reason.as_str()?;
        status += &format!(
            " ({})",
            escape_line(if reason == "head_moved" {
                "head moved"
            } else {
                reason
            })
        );
    }
    Some(status)
}
pub(super) fn reply_details(reply: &Value) -> Option<String> {
    let mut out = String::new();
    if reply.get("status")?.as_str()? == "done"
        && let Some(summary) = reply.get("summary").filter(|v| !v.is_null())
    {
        out += &block(summary.as_str()?);
    }
    if let Some(link) = reply.get("link").filter(|v| !v.is_null()) {
        out += &format!("  link: {}\n", escape_line(link.as_str()?));
    }
    Some(out)
}

fn text(req: &Value, a: &Value) -> Option<(u8, String, String)> {
    if !a.get("ok")?.as_bool()? {
        return Some((
            1,
            String::new(),
            format!("flight: {}\n", string(a, "error")?),
        ));
    }
    let mut out = String::new();
    let mut code = 0;
    match req.get("op")?.as_str()? {
        "request" => out = format!("asked: {} {}\n", string(a, "room")?, integer(a, "seq")?),
        "asked" => {
            let rows = a.get("asked")?.as_array()?;
            if rows.is_empty() {
                out += "nothing asked\n";
            }
            for ask in rows {
                let reply = latest_reply(ask.get("replies")?.as_array()?);
                let status = match reply {
                    Some(r) => reply_status(r)?,
                    None => "no answer yet".into(),
                };
                out += &format!(
                    "{} {}  {} {}#{}  to {}  asked {}  {}\n",
                    string(ask, "room")?,
                    integer(ask, "seq")?,
                    string(ask, "action")?,
                    string(ask, "repo")?,
                    integer(ask, "pr")?,
                    string(ask, "to")?,
                    stamp(ask, "asked_at")?,
                    status
                );
                if let Some(reply) = reply {
                    out += &reply_details(reply)?;
                }
            }
        }
        "runs" => {
            let rows = a.get("runs")?.as_array()?;
            if rows.is_empty() {
                out.push_str("no runs\n");
            }
            for r in rows {
                out += &format!(
                    "{} {}  {}  {}",
                    string(r, "room")?,
                    integer(r, "seq")?,
                    string(r, "flight")?,
                    string(r, "status")?
                );
                if let Some(reason) = r.get("reason").filter(|v| !v.is_null()) {
                    out += &format!(" ({})", escape_line(reason.as_str()?));
                }
                out += &format!("  started {}", stamp(r, "started")?);
                if let Some(ended) = r.get("ended").filter(|v| !v.is_null()) {
                    out += &format!("  ended {}", time(ended.as_u64()?));
                }
                for (key, label) in [("exit_code", "exit"), ("signal", "signal")] {
                    if let Some(n) = r.get(key).filter(|v| !v.is_null()) {
                        out += &format!("  {label} {}", n.as_i64()?);
                    }
                }
                out.push('\n');
            }
        }
        "held" if req.get("room").is_none() => {
            let rows = a.get("held")?.as_array()?;
            if rows.is_empty() {
                out.push_str("nothing held\n");
            }
            for r in rows {
                out += &format!(
                    "{} {}  {}  {} {}#{}  expires {}",
                    string(r, "room")?,
                    integer(r, "seq")?,
                    string(r, "flight")?,
                    string(r, "action")?,
                    string(r, "repo")?,
                    integer(r, "pr")?,
                    stamp(r, "expires_at")?
                );
                if r.get("head_moved")?.as_bool()? {
                    out += "  head moved";
                }
                let n = integer(r, "comments")?;
                if n > 0 {
                    out += &format!("  {n} line comments");
                }
                out.push('\n');
                out += &format!("  {}\n", string(r, "summary")?);
            }
        }
        "held" => {
            let r = a.get("item")?;
            if r.get("room")?.as_str()? != req.get("room")?.as_str()?
                || integer(r, "seq")? != integer(req, "seq")?
            {
                return None;
            }
            for key in ["room", "seq", "flight", "action"] {
                let value = if key == "seq" {
                    integer(r, key)?.to_string()
                } else {
                    string(r, key)?
                };
                out += &format!("{key}: {value}\n");
            }
            out += &format!(
                "pull request: {}#{}\nhead commit: {}\nheld at: {}\nexpires: {}\n",
                string(r, "repo")?,
                integer(r, "pr")?,
                match r.get("head_commit") {
                    None | Some(Value::Null) => "unknown".into(),
                    Some(v) => escape_line(v.as_str()?),
                },
                stamp(r, "held_at")?,
                stamp(a, "expires_at")?
            );
            if r.get("head_moved")?.as_bool()? {
                out += "head moved: true\n";
            }
            out += "\nsummary:\n";
            out += &block(r.get("summary")?.as_str()?);
            if let Some(review) = r.get("review").filter(|v| !v.is_null()) {
                out += "review:\n";
                out += &block(review.get("body")?.as_str()?);
                for c in review.get("comments")?.as_array()? {
                    out += &format!(
                        "{}:{} ({})\n",
                        string(c, "path")?,
                        integer(c, "line")?,
                        escape_line(&c.get("side")?.as_str()?.to_lowercase())
                    );
                    out += &block(c.get("body")?.as_str()?);
                }
            }
        }
        "approve" => match a.get("outcome")?.as_str()? {
            "posted" => {
                out = "posted".into();
                if let Some(link) = a.get("link").filter(|v| !v.is_null()) {
                    out += &format!(": {}", escape_line(link.as_str()?));
                }
                out.push('\n');
            }
            "expired" => {
                code = 3;
                out = "not posted: the held result expired and is gone\n".into();
            }
            "closed" => {
                code = 3;
                out = "not posted: the pull request is closed; the result stays held\n".into();
            }
            "head_moved" => {
                code = 3;
                out = "not posted: the pull request's head moved; the result stays held\n".into();
            }
            _ => return None,
        },
        "decline" if a.get("outcome")?.as_str()? == "declined" => out = "declined\n".into(),
        _ => return None,
    }
    Some((code, out, String::new()))
}
#[cfg(test)]
mod tests {
    #[test]
    fn request_rendering() {
        use serde_json::json;
        let request = json!({"op":"request"});
        assert_eq!(
            render(&request, &json!({"ok":true,"room":"desk","seq":57}), false),
            (0, "asked: desk 57\n".into(), String::new())
        );
        assert_eq!(
            render(
                &request,
                &json!({"ok":true,"room":"desk\u{1b}","seq":57}),
                false
            )
            .1,
            "asked: desk\\u{1b} 57\n"
        );
        let answer = json!({"ok":false,"error":"not a configured room"});
        let (code, out, err) = render(&request, &answer, true);
        assert_eq!(code, 1);
        assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), answer);
        assert!(err.is_empty());
    }

    use super::*;
    #[test]
    fn escapes() {
        for n in [
            0xad, 0x34f, 0x61c, 0x115f, 0x17b4, 0x180b, 0x200b, 0x2028, 0x2060, 0x3164, 0xfe00,
            0xfeff, 0xffa0, 0xfff0, 0x110bd, 0x110cd, 0x13430, 0x1bca0, 0x1d173, 0xe0000, 0x600,
            0x6dd, 0x70f, 0x890, 0x8e2,
        ] {
            let c = char::from_u32(n).unwrap();
            let expected = format!("\\u{{{n:x}}}");
            assert_eq!(escape_line(&c.to_string()), expected, "{n:x}");
            assert_eq!(escape_block(&c.to_string()), expected, "{n:x}");
        }
        assert_eq!(escape_line(r"\u{1b}"), r"\\u{1b}");

        assert_eq!(
            escape_line("\u{1b}[31mred\u{9b}\u{202e}\u{2066}\u{7f}\r\n\t"),
            "\\u{1b}[31mred\\u{9b}\\u{202e}\\u{2066}\\u{7f}\\u{d}\\u{a}\\u{9}"
        );
        assert_eq!(escape_block("a\nb\r"), "a\nb\\u{d}");
        assert_eq!(escape_line("plain é 日本"), "plain é 日本");
    }
    #[test]
    fn times() {
        for (n, s) in [
            (4107542400, "2100-03-01 00:00:00Z"),
            (0, "1970-01-01 00:00:00Z"),
            (951782400, "2000-02-29 00:00:00Z"),
            (4102444799, "2099-12-31 23:59:59Z"),
        ] {
            assert_eq!(time(n), s);
        }
    }
    #[test]
    fn json_ascii() {
        let v = serde_json::json!({"text":"é😀\u{1b}\u{202e}\u{7f}"});
        let s = ascii_json(&v);
        assert!(s.bytes().all(|b| (32..=126).contains(&b)));
        assert_eq!(serde_json::from_str::<Value>(&s).unwrap(), v);
    }
}

#[cfg(test)]
mod rendering_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn answers() {
        for (op, a, code, out, err) in [
            ("runs", json!({"ok":true,"runs":[]}), 0, "no runs\n", ""),
            (
                "held",
                json!({"ok":true,"held":[]}),
                0,
                "nothing held\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"posted"}),
                0,
                "posted\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"posted","link":"https://github.com/example/widgets"}),
                0,
                "posted: https://github.com/example/widgets\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"posted","link":null}),
                0,
                "posted\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"posted","link":5}),
                1,
                "",
                "flight: the companion's answer was not understood\n",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"expired"}),
                3,
                "not posted: the held result expired and is gone\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"closed"}),
                3,
                "not posted: the pull request is closed; the result stays held\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"head_moved"}),
                3,
                "not posted: the pull request's head moved; the result stays held\n",
                "",
            ),
            (
                "decline",
                json!({"ok":true,"outcome":"declined"}),
                0,
                "declined\n",
                "",
            ),
            (
                "approve",
                json!({"ok":true,"outcome":"other"}),
                1,
                "",
                "flight: the companion's answer was not understood\n",
            ),
            (
                "runs",
                json!({}),
                1,
                "",
                "flight: the companion's answer was not understood\n",
            ),
            (
                "held",
                json!({"ok":false,"error":"bad\u{1b}"}),
                1,
                "",
                "flight: bad\\u{1b}\n",
            ),
        ] {
            let req = json!({"op":op});
            assert_eq!(
                render(&req, &a, false),
                (code, out.into(), err.into()),
                "{a}"
            );
            let (c, o, e) = render(&req, &a, true);
            assert_eq!(c, code);
            assert!(e.is_empty());
            assert_eq!(serde_json::from_str::<Value>(&o).unwrap(), a);
        }
    }
}
#[cfg(test)]
mod record_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn records_and_held() {
        let run = json!({"ok":true,"runs":[{"room":"desk","seq":1,"flight":"review","status":"failed","reason":"refused","started":0,"ended":1,"exit_code":2,"signal":9},{"room":"desk","seq":2,"flight":"review","status":"started","started":0}]});
        assert_eq!(render(&json!({"op":"runs"}),&run,false),(0,"desk 1  review  failed (refused)  started 1970-01-01 00:00:00Z  ended 1970-01-01 00:00:01Z  exit 2  signal 9\ndesk 2  review  started  started 1970-01-01 00:00:00Z\n".into(),String::new()));
        let item = json!({"room":"desk","seq":1,"flight":"review","action":"pr.review","repo":"example/widgets","pr":42,"head_commit":null,"held_at":0,"expires_at":1,"head_moved":true,"summary":"Reviewed.\u{1b}","comments":2,"review":{"body":"Looks good.\nFine.","comments":[{"path":"src/a.rs","line":1,"side":"LEFT","body":"One."},{"path":"src/b.rs","line":2,"side":"RIGHT","body":"Two."}]}});
        assert_eq!(render(&json!({"op":"held"}),&json!({"ok":true,"held":[item.clone()]}),false),(0,"desk 1  review  pr.review example/widgets#42  expires 1970-01-01 00:00:01Z  head moved  2 line comments\n  Reviewed.\\u{1b}\n".into(),String::new()));
        for req in [
            json!({"op":"held","room":"other","seq":1}),
            json!({"op":"held","room":"desk","seq":2}),
        ] {
            assert_eq!(
                render(
                    &req,
                    &json!({"ok":true,"item":item.clone(),"expires_at":1}),
                    false
                ),
                (
                    1,
                    String::new(),
                    "flight: the companion's answer was not understood\n".into()
                )
            );
        }
        assert_eq!(render(&json!({"op":"held","room":"desk","seq":1}),&json!({"ok":true,"item":item,"expires_at":1}),false),(0,"room: desk\nseq: 1\nflight: review\naction: pr.review\npull request: example/widgets#42\nhead commit: unknown\nheld at: 1970-01-01 00:00:00Z\nexpires: 1970-01-01 00:00:01Z\nhead moved: true\n\nsummary:\n  Reviewed.\\u{1b}\nreview:\n  Looks good.\n  Fine.\nsrc/a.rs:1 (left)\n  One.\nsrc/b.rs:2 (right)\n  Two.\n".into(),String::new()));
    }
}

#[cfg(test)]
mod asked_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn empty_asked() {
        assert_eq!(
            render(
                &json!({"op":"asked"}),
                &json!({"ok":true,"asked":[]}),
                false
            ),
            (0, "nothing asked\n".into(), String::new())
        );
    }
    #[test]
    fn asked_rows_escape_and_latest() {
        let mut ask = json!({"room":"desk","seq":57,"action":"pr.review","repo":"example/widgets","pr":42,"to":"sam","asked_at":0,"replies":[]});
        let req = json!({"op":"asked"});
        let prefix = "desk 57  pr.review example/widgets#42  to sam  asked 1970-01-01 00:00:00Z  ";
        for (replies, suffix) in [
            (json!([]), "no answer yet\n"),
            (
                json!([{"seq":2,"status":"done","summary":"Fine.\n\u{1b}[31m","link":"https://github.com/example/widgets"},{"seq":1,"status":"taken"}]),
                "done\n  Fine.\n  \\u{1b}[31m\n  link: https://github.com/example/widgets\n",
            ),
            (
                json!([{"seq":1,"status":"declined","reason":"head_moved"}]),
                "declined (head moved)\n",
            ),
        ] {
            ask["replies"] = replies;
            let (code, out, err) = render(&req, &json!({"ok":true,"asked":[ask.clone()]}), false);
            assert_eq!(code, 0);
            assert!(err.is_empty());
            assert_eq!(out, format!("{prefix}{suffix}"));
        }
    }
}
