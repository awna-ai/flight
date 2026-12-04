use flight_core::{contract::Side, diff::DiffLines};
#[test]
fn hunk_lines_and_paths() {
    let d=DiffLines::parse(b"diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,3 +20,3 @@\n context\n-old\n+new\n\n@@ -30 +40 @@\n+++ x\n-old\n");
    for (side, line) in [
        (Side::Left, 10),
        (Side::Right, 20),
        (Side::Left, 11),
        (Side::Right, 21),
        (Side::Left, 12),
        (Side::Right, 22),
        (Side::Right, 40),
        (Side::Left, 30),
    ] {
        assert!(
            d.contains("src/lib.rs", side, line),
            "missing {side:?} {line}"
        );
    }
    for (side, line) in [
        (Side::Left, 0),
        (Side::Left, 20),
        (Side::Right, 10),
        (Side::Right, 39),
    ] {
        assert!(!d.contains("src/lib.rs", side, line));
    }
}
#[test]
fn special_files_and_truncation() {
    for (old, new, path) in [
        ("/dev/null", "b/new.rs", "new.rs"),
        ("a/old.rs", "/dev/null", "old.rs"),
        ("a/old.rs", "b/new.rs", "new.rs"),
    ] {
        let text =
            format!("diff --git a/old.rs b/new.rs\n--- {old}\n+++ {new}\n@@ -1,2 +1,2 @@\n same\n");
        let d = DiffLines::parse(text.as_bytes());
        assert!(d.contains(path, Side::Left, 1));
        assert!(d.contains(path, Side::Right, 1));
        assert!(!d.contains(path, Side::Right, 2));
    }
    for text in [
        b"diff --git a/x b/x\nBinary files differ\n".as_slice(),
        b"diff --git a/x b/x\n--- \"a/x\"\n+++ b/x\n@@ -1 +1 @@\n x\n",
    ] {
        assert!(!DiffLines::parse(text).contains("x", Side::Right, 1));
    }
    let d=DiffLines::parse(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n x\n\\ No newline at end of file\n y\n");
    assert!(d.contains("x", Side::Right, 2));
}
#[test]
fn trailing_newline_is_not_unseen_context() {
    let d = DiffLines::parse(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n x\n");
    assert!(d.contains("x", Side::Right, 1));
    assert!(!d.contains("x", Side::Right, 2));
}
#[test]
fn hunk_closing_delimiter_accepts_immediate_suffix() {
    let d = DiffLines::parse(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@suffix\n x\n");
    assert!(d.contains("x", Side::Right, 1));
}
#[test]
fn spaced_path_drops_one_git_trailing_tab() {
    let d = DiffLines::parse(b"diff --git a/my file.txt b/my file.txt\n--- a/my file.txt\t\n+++ b/my file.txt\t\n@@ -0,0 +1,1 @@\n+added\n");
    assert!(d.contains("my file.txt", Side::Right, 1));
    assert!(!d.contains("my file.txt", Side::Left, 1));
    let doubled =
        DiffLines::parse(b"diff --git a/x b/x\n--- a/x\t\t\n+++ b/x\t\t\n@@ -0,0 +1 @@\n+added\n");
    assert!(!doubled.contains("x", Side::Right, 1));
}
#[test]
fn extra_deleted_line_ends_hunk_without_underflow() {
    let d =
        DiffLines::parse(b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n-a\n-b\n+c\n");
    assert!(d.contains("x", Side::Left, 1));
    assert!(!d.contains("x", Side::Left, 2));
    assert!(!d.contains("x", Side::Right, 1));
}
