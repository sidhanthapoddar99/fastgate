use super::*;

const PATCH: &str = concat!(
    "diff --git a/a b b/a b\n--- a/a b\t\n+++ b/a b\t\n",
    "@@ -1 +1,4 @@\n--- a/x\n\\ No newline at end of file\n",
    "+++ b/x\r\n+@@ -1 +1 @@\n+diff --git a/y b/y\n+last\n\\ No newline at end of file\n",
    "diff --git a/empty b/empty\n--- a/empty\n+++ b/empty\n@@ -1 +0,0 @@\n-only\n",
    "diff --git a/other b/other\nBinary files a/other and b/other differ\n",
    "commit 1234\nAuthor: Test\n\n    a message\n\n",
    "diff --git a/a b b/a b\n--- a/a b\t\n+++ b/a b\t\n@@ -2,0 +3 @@\n+again\n",
    "diff --git a/q b/q\n--- a/q\n+++ \"b/a\\303\\244\\t\\\"\\\\\"\n",
    "@@ -1,2 +1,2 @@ more\n context\n-old\n+new\n",
);

fn feed(size: usize, only: Option<&Names>) -> (Sizes, String) {
    let mut out = Vec::new();
    let mut writer = Patch::new(&mut out, only);
    for chunk in PATCH.as_bytes().chunks(size) {
        writer.write_all(chunk).unwrap();
    }
    let sizes = writer.finish().unwrap();
    (sizes, String::from_utf8(out).unwrap())
}

#[test]
fn only_added_bytes_count_even_one_byte_at_a_time() {
    let text = "++ b/x\r\n@@ -1 +1 @@\ndiff --git a/y b/y\nlastagain\n";
    let expected = Sizes::from([("a b".into(), text.len() as u64), ("aä\t\"\\".into(), 4)]);
    for size in [1, 2, 13, PATCH.len()] {
        let (sizes, out) = feed(size, None);
        assert_eq!(out, PATCH);
        assert_eq!(sizes, expected);
    }
}

#[test]
fn only_selected_sections_and_commit_ids_pass_under_plain_names() {
    let only = Names::from([("aä\t\"\\".into(), "../left-out/1.txt".into())]);
    let (sizes, out) = feed(1, Some(&only));
    assert_eq!(sizes, Sizes::from([("aä\t\"\\".into(), 4)]));
    assert_eq!(
        out,
        concat!(
            "commit 1234\n",
            "diff --git a/../left-out/1.txt b/../left-out/1.txt\n",
            "--- a/../left-out/1.txt\n+++ b/../left-out/1.txt\n",
            "@@ -1,2 +1,2 @@ more\n context\n-old\n+new\n",
        )
    );
}

#[test]
fn an_incomplete_hunk_never_looks_like_a_smaller_patch() {
    let mut writer = Patch::new(io::sink(), None);
    writer
        .write_all(b"+++ b/f\n@@ -0,0 +1,2 @@\n+one\n")
        .unwrap();
    assert!(writer.finish().is_err());
}
