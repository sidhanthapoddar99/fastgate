//! A project right after `fastgate config migrate`, before its moves are staged.

use super::{Project, migrate, old_project};
use crate::common::write;

/// Migrate deletes `.fastgate/.fastignore` from disk. Until that deletion is staged the file is
/// still in Git's index, but the working tree is the truth, so `fastgate check` reads it as gone.
#[test]
fn a_moved_ignore_file_is_gone_before_its_deletion_is_staged() {
    let project = old_project();
    let root = project.dir.path();
    write(root, ".fastgate/.fastignore", "/logs/\n");
    project.git(&["add", "-A"]);
    let (doc, code, _) = migrate(&project, &[]);
    assert_eq!(code, Some(0), "{doc}");
    assert!(!root.join(".fastgate/.fastignore").exists(), "{doc}");
    assert!(root.join(".fastignore").exists(), "{doc}");
    let out = project.run(&["check"], &[("FASTGATE_GUARD", "off")]);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!said.contains("FG2054"), "{said}");
    assert_eq!(out.status.code(), Some(0), "{said}");
}
