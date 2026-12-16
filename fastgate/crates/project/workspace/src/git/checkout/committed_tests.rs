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
    let names = [
        name.to_owned(),
        "fastgate.toml".to_owned(),
        "absent".to_owned(),
    ];
    fs::write(project.join("fastgate.toml"), "other\n").unwrap();
    git(dir.path(), &["init", "-q"]);
    fs::write(&table, "old\n").unwrap();
    let repo = Repo::open_with(&project, &Inherited::default()).unwrap();
    assert!(repo.committed_blobs(&names).is_err());
    git(&project, &["add", "."]);
    assert!(repo.committed_blobs(&names).is_err());
    git(&project, &["commit", "-qm", "initial"]);
    let original = repo.committed_blobs(&names).unwrap();
    assert_eq!(original.len(), 2);
    assert_ne!(original[name], original["fastgate.toml"]);
    fs::write(&table, "staged\n").unwrap();
    git(&project, &["add", "."]);
    fs::write(&table, "changed\n").unwrap();
    assert_eq!(repo.committed_blobs(&names).unwrap(), original);
    assert!(
        repo.committed_blobs(&[".fastgate".into()])
            .unwrap()
            .is_empty()
    );
    for bad in [".fastgate/./reads.toml", "../app[1]/.fastgate/reads.toml"] {
        assert!(repo.committed_blobs(&[bad.into()]).is_err());
    }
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
    assert!(repo.committed_blobs(&["link".into()]).unwrap().is_empty());
}
