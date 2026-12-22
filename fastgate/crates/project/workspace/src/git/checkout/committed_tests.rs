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
    crate::config::migrate::write_test_project(project.join("fastgate.toml"), "other\n").unwrap();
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
    let base = repo.head().unwrap().unwrap();
    assert_eq!(repo.declarations_at(&base, &[name]).unwrap(), ["old\n"]);
    assert!(repo.declarations_at(&base, &[name, "absent"]).is_none());
    assert!(
        repo.committed_blobs(&[".fastgate".into()])
            .unwrap()
            .is_empty()
    );
    for bad in [
        ".fastgate/./reads.toml",
        "../app[1]/.fastgate/reads.toml",
        "docs/.env/.fastignore",
        "docs/.env.local",
        ".cswap/.fastignore",
    ] {
        assert!(repo.committed_blobs(&[bad.into()]).is_err());
    }
}

#[test]
fn a_folder_with_the_name_of_a_secret_holds_ordinary_files() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("token-api");
    let names = ["docs/api-key/.fastignore", "private/reads.toml"].map(str::to_owned);
    for name in &names {
        let file = project.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, name).unwrap();
    }
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "initial"]);
    let repo = Repo::open_with(&project, &Inherited::default()).unwrap();
    assert_eq!(repo.committed_blobs(&names).unwrap().len(), 2);
    let base = repo.head().unwrap().unwrap();
    let texts = repo.declarations_at(&base, &names.each_ref().map(String::as_str));
    assert_eq!(texts.unwrap(), names);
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
    let base = repo.head().unwrap().unwrap();
    assert!(repo.declarations_at(&base, &["link"]).is_none());
}

#[test]
fn committed_layers_share_checkout_conversion_with_a_project_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("app root");
    fs::create_dir_all(&project).unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["config", "core.autocrlf", "true"]);
    let names = ["fastgate.toml".to_owned(), "extra layer.toml".to_owned()];
    for name in &names {
        fs::write(project.join(name), format!("# {name}\n")).unwrap();
    }
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "initial"]);
    let repo = Repo::open_with(&project, &Inherited::default()).unwrap();
    let ids = repo.committed_blobs(&names).unwrap();
    let mut layers = std::collections::BTreeMap::from([
        (
            names[0].clone(),
            (ids[&names[0]].clone(), b"# fastgate.toml\r\n".as_slice()),
        ),
        (
            names[1].clone(),
            (ids[&names[1]].clone(), b"# extra layer.toml\r\n".as_slice()),
        ),
    ]);
    assert_eq!(
        repo.converted_declarations(&layers).unwrap(),
        names.clone().into()
    );
    fs::write(project.join(&names[0]), b"# edited\r\n").unwrap();
    git(&project, &["add", "."]);
    layers.get_mut(&names[0]).unwrap().1 = b"# edited\r\n";
    assert_eq!(
        repo.converted_declarations(&layers).unwrap(),
        [names[1].clone()].into()
    );
}
