//! The `-z` porcelain of `git worktree list`, read from bytes: every record exactly, or an error.

use fastgate_workspace::git::Worktree;
use std::path::PathBuf;

const ID: &str = "8897eeb66648e7b92df6003296c0ef43bbc30bf2";

/// The `-z` form: a NUL after every field, and one more after every record.
fn listing(records: &[&[&str]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for record in records {
        for field in *record {
            bytes.extend_from_slice(field.as_bytes());
            bytes.push(0);
        }
        bytes.push(0);
    }
    bytes
}

fn entry(path: &str, head: Option<&str>, branch: Option<&str>, detached: bool) -> Worktree {
    Worktree {
        path: PathBuf::from(path),
        head: head.map(String::from),
        branch: branch.map(String::from),
        detached,
        bare: false,
    }
}

#[test]
fn every_record_is_read_with_its_branch_or_detached_head() {
    let head = format!("HEAD {ID}");
    let zero = format!("HEAD {}", "0".repeat(40));
    let bytes = listing(&[
        &["worktree /r", &head, "branch refs/heads/main"],
        &["worktree /r/loose", &head, "detached", "locked why\nnot"],
        &["worktree /r/new\nline", &head, "branch refs/heads/odd"],
        &["worktree /r/orphan", &zero, "branch refs/heads/orphan"],
        &[
            "worktree /r/gone",
            &head,
            "branch refs/heads/gone",
            "prunable gitdir file points to non-existent location",
            "later-attribute x",
        ],
    ]);
    assert_eq!(
        Worktree::parse(&bytes).unwrap(),
        [
            entry("/r", Some(ID), Some("refs/heads/main"), false),
            entry("/r/loose", Some(ID), None, true),
            entry("/r/new\nline", Some(ID), Some("refs/heads/odd"), false),
            entry("/r/orphan", None, Some("refs/heads/orphan"), false),
            entry("/r/gone", Some(ID), Some("refs/heads/gone"), false),
        ]
    );
}

#[test]
fn a_bare_repository_has_no_head_and_a_sha256_head_is_read() {
    let long = "a".repeat(64);
    let head = format!("HEAD {long}");
    let bytes = listing(&[
        &["worktree /r.git", "bare"],
        &["worktree /w", &head, "detached"],
    ]);
    let listed = Worktree::parse(&bytes).unwrap();
    assert!(listed[0].bare && listed[0].head.is_none() && listed[0].branch.is_none());
    assert_eq!(listed[1], entry("/w", Some(&long), None, true));
}

// Git lists a worktree whose HEAD it cannot read with the all-zero ID and no branch or detached
// field. That one worktree has no head to match, and the others stay listed.
#[test]
fn a_worktree_whose_head_git_cannot_read_is_listed_with_no_head() {
    let head = format!("HEAD {ID}");
    let zero = format!("HEAD {}", "0".repeat(40));
    let bytes = listing(&[
        &["worktree /r", &head, "branch refs/heads/main"],
        &["worktree /r/broken", &zero],
        &["worktree /r/fine", &head, "detached"],
    ]);
    assert_eq!(
        Worktree::parse(&bytes).unwrap(),
        [
            entry("/r", Some(ID), Some("refs/heads/main"), false),
            entry("/r/broken", None, None, false),
            entry("/r/fine", Some(ID), None, true),
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_path_holding_any_byte_but_nul_is_kept() {
    use std::os::unix::ffi::OsStrExt;
    let mut bytes = b"worktree /r/\xff\n odd\0HEAD ".to_vec();
    bytes.extend_from_slice(ID.as_bytes());
    bytes.extend_from_slice(b"\0detached\0\0");
    let listed = Worktree::parse(&bytes).unwrap();
    assert_eq!(listed[0].path.as_os_str().as_bytes(), b"/r/\xff\n odd");
}

#[test]
fn output_that_breaks_the_format_is_an_error_not_a_partial_list() {
    let head = format!("HEAD {ID}");
    let mut unclosed = listing(&[&["worktree /r", &head, "branch refs/heads/main"]]);
    unclosed.pop();
    let mut cut = listing(&[&["worktree /r", &head, "branch refs/heads/main"]]);
    cut.truncate(cut.len() - 2);
    let broken: Vec<Vec<u8>> = vec![
        Vec::new(),
        unclosed,
        cut,
        listing(&[&["HEAD x", "worktree /r"]]),
        listing(&[&["worktree ", &head, "detached"]]),
        listing(&[&["worktree /r", &head]]),
        listing(&[&["worktree /r", "branch refs/heads/main"]]),
        listing(&[&["worktree /r", &head, "branch refs/heads/main", "detached"]]),
        listing(&[&["worktree /r", &head, &head, "detached"]]),
        listing(&[&["worktree /r", "HEAD 1234", "detached"]]),
        listing(&[&[
            "worktree /r",
            &format!("HEAD {}", ID.to_uppercase()),
            "detached",
        ]]),
        listing(&[&["worktree /r", &head, "branch"]]),
        listing(&[&["worktree /r.git", "bare", &head]]),
    ];
    for bytes in broken {
        let shown = String::from_utf8_lossy(&bytes).into_owned();
        let d = Worktree::parse(&bytes).expect_err(&shown);
        assert_eq!((d.code.id, d.exit_code()), ("FG3004", 3), "{shown}");
    }
}
