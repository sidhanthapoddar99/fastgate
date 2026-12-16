use crate::git::{Inherited, Repo, command};
use std::fs;
use std::path::Path;

fn git(dir: &Path, args: &[&str]) {
    let mut cmd = command(dir).unwrap();
    cmd.args(["-c", "user.name=Test", "-c", "user.email=test@example.org"]);
    cmd.args(["-c", "commit.gpgSign=false", "-c", "core.autocrlf=false"]);
    let out = fastgate_base::launch::output(cmd.args(args)).unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn committed_file_is_the_project_blob_in_head_even_with_pending_edits() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("app[1]");
    fs::create_dir_all(project.join(".fastgate")).unwrap();
    let name = ".fastgate/reads.toml";
    let table = project.join(name);
    git(dir.path(), &["init", "-q"]);
    fs::write(&table, "old\n").unwrap();
    let repo = Repo::open_with(&project, &Inherited::default()).unwrap();
    assert!(repo.committed_file(name, 4).is_err());
    git(&project, &["add", "."]);
    assert!(repo.committed_file(name, 4).is_err());
    git(&project, &["commit", "-qm", "initial"]);
    fs::write(&table, "staged\n").unwrap();
    git(&project, &["add", "."]);
    fs::write(&table, "changed\n").unwrap();
    assert_eq!(repo.committed_file(name, 4).unwrap(), b"old\n");
    assert!(repo.committed_file(name, 3).is_err());
    assert!(repo.committed_file(".fastgate", 1000).is_err());
    assert!(repo.committed_file(".fastgate/./reads.toml", 10).is_err());
    assert!(
        repo.committed_file("../app[1]/.fastgate/reads.toml", 10)
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn committed_file_never_returns_a_link_blob() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    std::os::unix::fs::symlink("other", dir.path().join("link")).unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    let repo = Repo::open_with(dir.path(), &Inherited::default()).unwrap();
    assert!(repo.committed_file("link", 20).is_err());
}
