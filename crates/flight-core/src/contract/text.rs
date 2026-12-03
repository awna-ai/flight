use super::limits::*;

/// Whether text contains only plain text controls (newlines and tabs).
pub fn is_plain_text(s: &str) -> bool {
    s.chars().all(is_plain_char)
}

fn is_plain_char(c: char) -> bool {
    (!c.is_control() || matches!(c, '\n' | '\t')) && !is_invisible(c)
}

fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}'
        | '\u{034F}'
        | '\u{0600}'..='\u{0605}'
        | '\u{061C}'
        | '\u{06DD}'
        | '\u{070F}'
        | '\u{0890}'..='\u{0891}'
        | '\u{08E2}'
        | '\u{115F}'..='\u{1160}'
        | '\u{17B4}'..='\u{17B5}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200F}'
        | '\u{2028}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}'
        | '\u{FFA0}'
        | '\u{FFF0}'..='\u{FFFB}'
        | '\u{110BD}'
        | '\u{110CD}'
        | '\u{13430}'..='\u{1343F}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E0FFF}')
}

/// Whether Radio would preserve this name unchanged.
pub fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= NAME_MAX_CHARS
        && s.trim() == s
        && s.chars().all(|c| !c.is_control() && !is_invisible(c))
}
/// Whether this is a Radio member kind.
pub fn is_member_kind(s: &str) -> bool {
    (1..=40).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c))
}
/// Whether this is a Radio room id.
pub fn is_room_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
fn is_hex(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
/// Whether this is a network id.
pub fn is_network_id(s: &str) -> bool {
    s.len() == 64 && is_hex(s)
}
/// Whether this is a key fingerprint.
pub fn is_fingerprint(s: &str) -> bool {
    is_network_id(s)
}
/// Whether this is an owner/name repository.
pub fn is_repository(s: &str) -> bool {
    let Some((owner, name)) = s.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && (1..=100).contains(&name.len())
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
/// Whether a positive integer is exactly representable in JSON consumers.
pub fn is_json_integer(n: u64) -> bool {
    (1..=9_007_199_254_740_991).contains(&n)
}
/// Whether this is a lowercase full commit id.
pub fn is_commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && is_hex(s)
}
/// Whether this is a bounded relative path without traversal components.
pub fn is_relative_path(s: &str) -> bool {
    (1..=PATH_MAX_BYTES).contains(&s.len())
        && !s.starts_with('/')
        && !s.contains('\\')
        && s.chars().all(|c| !c.is_control() && !is_invisible(c))
        && s.split('/')
            .all(|c| !matches!(c, "" | "." | "..") && !c.starts_with('-'))
}
/// Whether this is an absolute path without traversal components.
pub fn is_absolute_path(s: &str) -> bool {
    s.starts_with('/')
        && s.len() <= 4096
        && s.chars().all(|c| !c.is_control() && !is_invisible(c))
        && s[1..].split('/').all(|c| !matches!(c, "" | "." | ".."))
}
/// Whether this is a bounded printable HTTPS link.
pub fn is_link(s: &str) -> bool {
    s.starts_with("https://")
        && s.len() > "https://".len()
        && s.len() <= LINK_MAX_BYTES
        && s.bytes().all(|c| (b'!'..=b'~').contains(&c))
}
/// Whether this is an uppercase environment variable name.
pub fn is_variable_name(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && (s.as_bytes()[0].is_ascii_uppercase() || s.starts_with('_'))
        && s.bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

/// Remove text rejected by the contract's plain text rule.
pub fn plain_text_lossy(s: &str) -> String {
    s.chars().filter(|c| is_plain_char(*c)).collect()
}
/// Return a prefix within the byte cap, ending at a character boundary.
pub fn cut_at_char(s: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
