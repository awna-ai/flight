use flight_core::contract::*;

#[test]
fn text_rules() {
    assert!(is_plain_text("hello\n\té\u{200b}"));
    for c in ['\0', '\u{1}', '\r', '\u{7f}', '\u{85}', '\u{9f}'] {
        assert!(!is_plain_text(&format!("a{c}")));
    }
}
#[test]
fn name_rules() {
    assert!(is_name(&"😀".repeat(64)));
    for s in ["", " sam", "sam ", "a\n", "a\t", "a\u{200b}", "a\u{e0001}"] {
        assert!(!is_name(s), "{s:?}");
    }
    assert!(!is_name(&"a".repeat(65)));
}
#[test]
fn identifier_rules() {
    assert!(is_member_kind("assistant-1_x"));
    assert!(is_member_kind("human"));
    assert!(!is_member_kind("Assistant"));
    assert!(!is_member_kind(&"a".repeat(41)));
    assert!(is_room_id("team-room.1_x"));
    assert!(!is_room_id("a/b"));
    assert!(is_network_id(&"a".repeat(64)));
    assert!(is_fingerprint(&"0".repeat(64)));
    assert!(!is_network_id(&"A".repeat(64)));
    assert!(is_repository("example/widgets"));
    for s in ["a/b/c", "-a/b", "a/..", "a/.", "/b", "a/"] {
        assert!(!is_repository(s));
    }
    assert!(is_json_integer(1));
    assert!(is_json_integer(9_007_199_254_740_991));
    assert!(!is_json_integer(0));
    assert!(!is_json_integer(9_007_199_254_740_992));
    assert!(is_commit_id(&"a".repeat(40)));
    assert!(is_commit_id(&"0".repeat(64)));
    assert!(!is_commit_id(&"A".repeat(40)));
}
#[test]
fn path_link_and_env_rules() {
    assert!(is_relative_path("src/lib.rs"));
    for s in [
        "", "/a", "a//b", "a/../b", "./a", "a/", "a\\b", "a\nb", "a\tb",
    ] {
        assert!(!is_relative_path(s));
    }
    assert!(is_absolute_path("/home/alex/run"));
    assert!(is_absolute_path("/"));
    for s in ["a", "/a/../b", "/./b", "/a\n"] {
        assert!(!is_absolute_path(s));
    }
    assert!(is_link("https://example.invalid/a"));
    for s in ["http://example.invalid", "https://a b", "https://é"] {
        assert!(!is_link(s));
    }
    assert!(is_variable_name("EXAMPLE_API_KEY"));
    for s in ["", "path", "1PATH", "A-B"] {
        assert!(!is_variable_name(s));
    }
}
