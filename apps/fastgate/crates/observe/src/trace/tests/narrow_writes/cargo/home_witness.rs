use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

fn rename(from: &Path, to: &Path) -> String {
    format!(
        "1 rename(\"{}\", \"{}\") = 0\n",
        from.display(),
        to.display()
    )
}

fn mkdir(path: &Path) -> String {
    format!("1 mkdir(\"{}\", 0777) = 0\n", path.display())
}

#[test]
fn a_verified_bookkeeping_mutation_preserves_the_exact_cargo_home_identity() {
    let setup = Setup::new();
    let journal = setup.home.join(".global-cache-journal");
    fs::remove_file(&journal).unwrap();
    let proof = setup.capture();
    let before = fs::metadata(&setup.home).unwrap();
    fs::write(&journal, "bookkeeping").unwrap();
    let create = open(&journal, &journal, "O_RDWR|O_CREAT|O_CLOEXEC, 0666");
    let log = setup.finish(&create, Some(proof)).unwrap();
    let witness = log.cargo_home().expect("the directory is verified");
    assert_eq!(witness.path(), setup.home);
    let identity = witness.identity();
    assert_eq!(identity.device, before.dev());
    assert_eq!(identity.inode, before.ino());
    assert_eq!(identity.mode, before.mode());
    assert_eq!(identity.uid, before.uid());
    assert_eq!(identity.gid, before.gid());
    let replay = QuestionLog::from_parts(
        log.root().to_owned(),
        log.cwd().to_owned(),
        log.questions().to_vec(),
        vec![],
        0,
    );
    assert!(replay.cargo_home().is_none());
    assert_eq!(
        replay.with_cargo_home(Some(witness.clone())).cargo_home(),
        Some(witness)
    );
}

#[test]
fn a_direct_unrelated_create_or_registry_rename_withholds_the_witness() {
    let setup = Setup::new();
    let registry = setup.home.join("registry");
    let moved = setup.home.join("moved-registry");
    fs::create_dir(&registry).unwrap();
    let proof = setup.capture();
    let unrelated = setup.home.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    assert!(
        setup
            .finish(&mkdir(&unrelated), Some(proof.clone()))
            .unwrap()
            .cargo_home()
            .is_none()
    );
    fs::rename(&registry, &moved).unwrap();
    assert!(
        setup
            .finish(&rename(&registry, &moved), Some(proof))
            .unwrap()
            .cargo_home()
            .is_none()
    );
}

#[test]
fn a_changed_cargo_home_mode_withholds_the_witness() {
    let setup = Setup::new();
    fs::set_permissions(&setup.home, fs::Permissions::from_mode(0o755)).unwrap();
    let proof = setup.capture();
    fs::set_permissions(&setup.home, fs::Permissions::from_mode(0o700)).unwrap();
    let log = setup.finish("", Some(proof)).unwrap();
    assert!(log.cargo_home().is_none());
}

#[test]
fn an_unrelated_mutation_through_a_home_alias_withholds_the_witness() {
    let setup = Setup::new();
    let alias = setup.home.with_file_name("alias");
    symlink(&setup.home, &alias).unwrap();
    let proof = setup.capture();
    let child = alias.join("unrelated");
    fs::create_dir(&child).unwrap();
    fs::remove_dir(&child).unwrap();
    let events = format!("{}1 rmdir(\"{}\") = 0\n", mkdir(&child), child.display());
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.cargo_home().is_none());
}

#[test]
fn a_disjoint_temporary_directory_keeps_its_ordinary_mutations() {
    let setup = Setup::new();
    let temporary = setup.home.with_file_name("temporary");
    let nested = temporary.join("nested");
    let proof = setup.capture();
    let events = format!(
        "{}{}1 rmdir(\"{}\") = 0\n1 rmdir(\"{}\") = 0\n",
        mkdir(&temporary),
        mkdir(&nested),
        nested.display(),
        temporary.display(),
    );
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.cargo_home().is_some());
    assert!(
        log.questions()
            .iter()
            .any(|call| call.path == nested && call.call == "mkdir")
    );
}

#[test]
fn a_replaced_alias_cannot_hide_an_unrelated_cargo_home_mutation() {
    let setup = Setup::new();
    let alias = setup.home.with_file_name("alias");
    let parked = setup.home.with_file_name("parked");
    symlink(&setup.home, &alias).unwrap();
    let proof = setup.capture();
    let unrelated = alias.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::rename(&alias, &parked).unwrap();
    fs::create_dir(&alias).unwrap();
    let events = [mkdir(&unrelated), rename(&alias, &parked), mkdir(&alias)].concat();
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.cargo_home().is_none());
}

#[test]
fn a_foreign_bookkeeping_unlink_cannot_prove_cargo_home() {
    let setup = Setup::new();
    let trusted_name = setup.home.join(".package-cache");
    let proof = setup.capture();
    fs::remove_file(&trusted_name).unwrap();
    let events = format!(
        "1 vfork() = 2\n2 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n\
         2 unlink(\"{}\") = 0\n2 +++ exited with 0 +++\n",
        trusted_name.display(),
    );
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.cargo_home().is_none());
    assert!(
        log.questions()
            .iter()
            .any(|call| call.path == trusted_name && call.pid == 2)
    );
}
