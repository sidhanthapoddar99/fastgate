use super::*;

const CREATE: &str = "O_RDWR|O_CREAT|O_CLOEXEC, 0666";
const JOURNAL: &str = ".global-cache-journal";

fn unlink(path: &Path) -> String {
    format!("1 unlink(\"{}\") = 0\n", path.display())
}

#[test]
fn a_nonexclusive_cargo_journal_lifetime_can_disappear_before_retirement() {
    let setup = Setup::new();
    let journal = setup.home.join(JOURNAL);
    fs::remove_file(&journal).unwrap();
    let proof = setup.capture();
    let absent = format!(
        "1 stat(\"{}\", 0x0) = -1 ENOENT (No such file or directory)\n",
        journal.display()
    );
    let events = [open(&journal, &journal, CREATE), unlink(&journal), absent].concat();
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.questions().iter().all(|call| call.path != journal));
}

#[test]
fn a_cargo_journal_unlink_can_leave_no_file_at_either_boundary() {
    let setup = Setup::new();
    let journal = setup.home.join(JOURNAL);
    fs::remove_file(&journal).unwrap();
    let proof = setup.capture();
    let events = format!(
        "{}1 stat(\"{}\", 0x0) = -1 ENOENT (No such file or directory)\n",
        unlink(&journal),
        journal.display(),
    );
    let log = setup.finish(&events, Some(proof)).unwrap();
    assert!(log.questions().iter().all(|call| call.path != journal));
}

#[test]
fn all_six_bookkeeping_names_can_be_unlinked_and_recreated() {
    let setup = Setup::new();
    for name in NAMES {
        let file = setup.home.join(name);
        let proof = setup.capture();
        let retired = setup.home.with_file_name("retired");
        fs::rename(&file, &retired).unwrap();
        fs::write(&file, "").unwrap();
        let events = [unlink(&file), open(&file, &file, CREATE)].concat();
        let log = setup.finish(&events, Some(proof)).unwrap();
        assert!(log.questions().iter().all(|call| call.path != file));
    }
}

#[test]
fn a_foreign_read_invalidates_a_projected_cargo_home_file() {
    let setup = Setup::new();
    let journal = setup.home.join(JOURNAL);
    let trusted = open(&journal, &journal, "O_RDONLY");
    let foreign = trusted.replacen('1', "2", 1);
    let events = format!(
        "{trusted}1 vfork() = 2\n2 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n{foreign}2 +++ exited with 0 +++\n",
    );
    assert_bookkeeping_refusal(
        setup.finish(&events, Some(setup.capture())),
        &[
            &format!("Cargo-home file {}", journal.display()),
            "outside the verified Cargo lineage",
        ],
    );
}

#[test]
fn a_same_name_alias_cannot_replace_a_projected_cargo_home_file() {
    let setup = Setup::new();
    let journal = setup.home.join(JOURNAL);
    let alias = setup.home.with_file_name("alias");
    symlink(&setup.home, &alias).unwrap();
    let alias_journal = alias.join(JOURNAL);
    let parked = alias.join("saved");
    let original = open(&journal, &journal, CREATE);
    let events = format!(
        "{original}1 rename(\"{}\", \"{}\") = 0\n1 rename(\"{}\", \"{}\") = 0\n",
        alias_journal.display(),
        parked.display(),
        parked.display(),
        alias_journal.display(),
    );
    assert_bookkeeping_refusal(
        setup.finish(&events, Some(setup.capture())),
        &[
            &format!("Cargo-home file {}", journal.display()),
            &format!("unverified alias on {}", alias_journal.display()),
            "rename at trace byte",
        ],
    );
}
