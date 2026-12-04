use crate::contract::{Side, is_relative_path};
use std::collections::{HashMap, HashSet};
#[derive(Default)]
pub struct DiffLines {
    lines: HashMap<String, (HashSet<u64>, HashSet<u64>)>,
}
fn path(bytes: &[u8]) -> Option<String> {
    let bytes = bytes.strip_suffix(b"\t").unwrap_or(bytes);
    let s = std::str::from_utf8(bytes).ok()?;
    if s == "/dev/null" {
        return None;
    }
    let s = s
        .strip_prefix("a/")
        .or_else(|| s.strip_prefix("b/"))
        .unwrap_or(s);
    (!bytes.starts_with(b"\"") && is_relative_path(s)).then(|| s.to_owned())
}
fn range(s: &str, prefix: char) -> Option<(u64, u64)> {
    let s = s.strip_prefix(prefix)?;
    let (line, count) = s.split_once(',').unwrap_or((s, "1"));
    Some((line.parse().ok()?, count.parse().ok()?))
}
impl DiffLines {
    pub fn parse(diff: &[u8]) -> Self {
        let mut result = Self::default();
        let (mut old, mut new): (Option<String>, Option<String>) = (None, None);
        let mut invalid = false;
        let mut hunk: Option<(u64, u64, u64, u64)> = None;
        for line in diff.split_inclusive(|b| *b == b'\n') {
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            if let Some((a, b, c, d)) = hunk.as_mut() {
                if *b > 0 || *d > 0 {
                    let kind = line.first().copied().unwrap_or(b' ');
                    if kind == b'\\' {
                        continue;
                    }
                    let take_old = matches!(kind, b' ' | b'-');
                    let take_new = matches!(kind, b' ' | b'+');
                    if (take_old || take_new) && (!take_old || *b > 0) && (!take_new || *d > 0) {
                        if !invalid && let Some(p) = new.as_ref().or(old.as_ref()) {
                            let (left, right) = result.lines.entry(p.clone()).or_default();
                            if take_old && *a > 0 {
                                left.insert(*a);
                            }
                            if take_new && *c > 0 {
                                right.insert(*c);
                            }
                        }
                        if take_old {
                            *a = a.saturating_add(1);
                            *b -= 1;
                        }
                        if take_new {
                            *c = c.saturating_add(1);
                            *d -= 1;
                        }
                        continue;
                    }
                }
                hunk = None;
            }
            if line.starts_with(b"diff --git ") {
                old = None;
                new = None;
                invalid = false;
            } else if let Some(bytes) = line.strip_prefix(b"--- ") {
                old = path(bytes);
                invalid |= old.is_none() && bytes != b"/dev/null";
            } else if let Some(bytes) = line.strip_prefix(b"+++ ") {
                new = path(bytes);
                invalid |= new.is_none() && bytes != b"/dev/null";
            } else if let Ok(s) = std::str::from_utf8(line)
                && let Some(s) = s.strip_prefix("@@ ")
            {
                let mut parts = s.split(' ');
                if let (Some(left), Some(right), Some(closing)) =
                    (parts.next(), parts.next(), parts.next())
                    && closing.starts_with("@@")
                    && let (Some((a, b)), Some((c, d))) = (range(left, '-'), range(right, '+'))
                {
                    hunk = Some((a, b, c, d));
                }
            }
        }
        result
    }
    pub fn contains(&self, path: &str, side: Side, line: u64) -> bool {
        self.lines
            .get(path)
            .is_some_and(|(left, right)| match side {
                Side::Left => left.contains(&line),
                Side::Right => right.contains(&line),
            })
    }
}
