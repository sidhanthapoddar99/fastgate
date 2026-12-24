use super::{Facts, Hash, Look, Mode, Passes, Under, checkout, storable};
use crate::table::{Language, Table};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

fn hash(path: &Path) -> Option<Hash> {
    Some(Sha256::digest(fs::read(path).ok()?).into())
}

fn facts() -> Facts {
    Facts {
        program: [1; 32],
        loads: vec![
            ("lib/a.so".into(), [2; 32]),
            ("/usr/lib/c.so".into(), [3; 32]),
        ],
        folder: [4; 32],
        named: vec![("data.txt".into(), Some([5; 32])), ("gone".into(), None)],
        reads: [6; 32],
        definition: vec!["test_a".into(), "--verbose".into()],
    }
}

#[test]
fn every_fact_is_in_the_key() {
    let key = facts().key();
    assert_eq!(key, facts().key());
    assert_eq!(key.as_str().len(), 64);
    let changes: [fn(&mut Facts); 9] = [
        |f| f.program = [9; 32],
        |f| f.loads[0].1 = [9; 32],
        |f| f.loads[0].0 = "lib/b.so".into(),
        |f| f.folder = [9; 32],
        |f| f.named[1].1 = Some([9; 32]),
        |f| f.named.pop().map(drop).unwrap_or_default(),
        |f| f.reads = [9; 32],
        |f| f.definition[1] = "--quiet".into(),
        |f| f.definition = vec!["test_a --verbose".into()],
    ];
    for (n, change) in changes.iter().enumerate() {
        let mut changed = facts();
        change(&mut changed);
        assert_ne!(changed.key(), key, "change {n}");
    }
}

#[test]
fn the_order_a_language_finds_libraries_and_names_in_is_no_fact() {
    let mut turned = facts();
    turned.loads.reverse();
    turned.named.reverse();
    assert_eq!(turned.key(), facts().key());
}

/// The answer for the test `test` with `facts` when no pass is drawn, and where its pass lies.
fn look(passes: &Passes, facts: &Facts, test: &str) -> (Look, Under) {
    passes.look(facts.key(), test, Mode::On, &mut || false)
}

#[test]
fn a_stored_pass_is_kept_until_its_test_was_red() {
    let dir = tempfile::tempdir().expect("a folder");
    let folder = dir.path().join("passes");
    let passes = Passes::open(&folder);
    let store = |facts: &Facts, test: &str| {
        let (_, under) = look(&passes, facts, test);
        passes.store(&under).expect("stored");
    };
    let is = |facts: &Facts, test: &str| look(&passes, facts, test).0;
    let (facts, other) = (facts(), Facts::default());
    assert_eq!(is(&facts, "a"), Look::Run);
    for of in [&facts, &other] {
        store(of, "a");
        assert_eq!(is(of, "a"), Look::Kept);
    }
    // An older version of fastgate names a pass by its key alone, and finds it.
    assert!(folder.join(facts.key().as_str()).is_file());
    let another = Facts {
        program: [7; 32],
        ..Facts::default()
    };
    store(&another, "b");
    // So a run that knows the key deletes that file beside the mark.
    let (_, under) = look(&passes, &other, "a");
    passes.forget(&under);
    assert!(!folder.join(other.key().as_str()).exists());
    store(&other, "a");
    // A run of the test alone, or one that reuses nothing, opens the same folder and knows no key.
    let elsewhere = Passes::new(&folder);
    for round in ["once", "twice"] {
        elsewhere.red("a");
        for of in [&facts, &other] {
            assert_eq!(is(of, "a"), Look::Run, "{round}");
        }
        assert_eq!(is(&another, "b"), Look::Kept, "{round}");
        store(&facts, "a");
        assert_eq!(is(&facts, "a"), Look::Kept, "{round}");
        assert_eq!(is(&other, "a"), Look::Run, "{round}");
    }
}

/// Both runs start the test over the same files. The green one began before the red one ended, so
/// what it stores counts for nothing.
#[test]
fn a_run_that_began_before_a_red_end_stores_no_pass() {
    let dir = tempfile::tempdir().expect("a folder");
    let passes = Passes::open(&dir.path().join("passes"));
    let facts = facts();
    // The folder is there, so the red end leaves its mark although no pass is in it.
    let (_, first) = look(&passes, &facts, "a");
    passes.red("a");
    passes.store(&first).expect_err("red meanwhile");
    let (_, second) = look(&passes, &facts, "a");
    // A writer that a version without marks held back stores under the old name.
    fs::write(dir.path().join("passes").join(facts.key().as_str()), "").expect("write");
    assert_eq!(look(&passes, &facts, "a").0, Look::Run);
    passes.store(&second).expect("stored");
    assert_eq!(look(&passes, &facts, "a").0, Look::Kept);
    passes.red("a");
    passes.store(&second).expect_err("red again");
}

/// A folder that nothing ever looked in stays as it is. Where the mark cannot be written, all passes
/// go, and one whose mark cannot be read is none.
#[test]
fn a_mark_that_cannot_be_kept_or_read_leaves_no_pass() {
    let dir = tempfile::tempdir().expect("a folder");
    let folder = dir.path().join("passes");
    Passes::new(&folder).red("a");
    assert!(!folder.exists());
    let facts = facts();
    let passes = Passes::open(&folder);
    let (_, under) = look(&passes, &facts, "a");
    passes.store(&under).expect("stored");
    // A file in the place of the marks' folder refuses the mark, as a full disk does.
    let refused = |test: &str| {
        fs::write(folder.join("red"), "").expect("write");
        Passes::new(&folder).red(test);
        fs::remove_file(folder.join("red")).ok();
    };
    refused("a");
    assert_eq!(look(&passes, &facts, "a").0, Look::Run);
    // A run that began before that stores none later. Its name says nothing of the red end.
    passes.store(&under).expect_err("red meanwhile");
    assert_eq!(look(&Passes::open(&folder), &facts, "a").0, Look::Run);
    let next = Passes::open(&folder);
    next.store(&look(&next, &facts, "a").1).expect("stored");
    assert_eq!(look(&next, &facts, "a").0, Look::Kept);

    let passes = next;
    passes.red("a");
    let mark = fs::read_dir(folder.join("red")).expect("the marks");
    let mark = mark.map(|mark| mark.expect("a mark").path()).next();
    let mark = mark.expect("a mark");
    fs::remove_file(&mark).expect("removed");
    fs::create_dir(&mark).expect("a folder");
    let (found, under) = look(&passes, &facts, "a");
    assert_eq!(found, Look::Run);
    passes.store(&under).expect_err("no mark");
}

#[test]
fn a_kept_pass_runs_with_reuse_off_and_is_checked_in_a_sample_or_a_shadow_run() {
    let dir = tempfile::tempdir().expect("a folder");
    let passes = Passes::open(dir.path());
    let (_, under) = look(&passes, &facts(), "a");
    passes.store(&under).expect("stored");
    let mut asked = Vec::new();
    let mut draw = || {
        asked.push(());
        true
    };
    let mut look = |facts: Facts, mode| passes.look(facts.key(), "a", mode, &mut draw).0;
    assert_eq!(look(facts(), Mode::On), Look::Check);
    assert_eq!(look(facts(), Mode::Shadow), Look::Check);
    assert_eq!(look(facts(), Mode::Off), Look::Run);
    assert_eq!(look(Facts::default(), Mode::Shadow), Look::Run);
    assert_eq!(asked.len(), 1, "only a kept pass is drawn");
}

#[test]
fn only_a_first_pass_under_a_key_that_held_while_it_ran_is_stored() {
    let (key, other) = (facts().key(), Facts::default().key());
    assert!(storable(true, &key, Some(&key)));
    assert!(!storable(false, &key, Some(&key)));
    assert!(!storable(true, &key, Some(&other)));
    assert!(!storable(true, &key, None));
}

/// A checkout with `a.txt`, `data/x.txt` and `src/b.c`.
fn checkout_folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    fs::create_dir_all(dir.path().join("data")).expect("a folder");
    fs::create_dir_all(dir.path().join("src")).expect("a folder");
    for file in ["a.txt", "data/x.txt", "src/b.c"] {
        fs::write(dir.path().join(file), "1").expect("a file");
    }
    dir
}

fn files(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for file in ["a.txt", "data/x.txt", "src/b.c", "new.txt", "config.h"] {
        if root.join(file).exists() {
            found.push(file.to_owned());
        }
    }
    found
}

fn reads(text: &str, program: &str, root: &Path) -> Option<Result<Hash, String>> {
    let table = Table::parse(text, Path::new("/p/.fastgate/reads.toml")).expect("a table");
    let section = table.section(Language::Cmake).expect("a section");
    checkout(section, program, root, (&files(root), &[]), &hash)
}

#[test]
fn a_program_no_entry_speaks_for_has_no_promise() {
    let dir = checkout_folder();
    let text = "[cmake]\n\"(configure)\" = [\"data/**\"]\nother = [\"data/**\"]\n";
    assert_eq!(reads(text, "test_a", dir.path()), None);
    for text in [
        "[cmake]\n\"*\" = [\"data/**\"]\n",
        "[cmake]\ntest_a = [\"data/**\"]\n",
    ] {
        assert!(
            matches!(reads(text, "test_a", dir.path()), Some(Ok(_))),
            "{text}"
        );
    }
}

#[test]
fn a_promised_read_counts_by_content_and_every_other_file_by_name() {
    let dir = checkout_folder();
    let root = dir.path();
    let text = "[cmake]\ntest_a = { reads = [\"data/**\"], looks = [\"config.h\"] }\n";
    let first = reads(text, "test_a", root)
        .expect("a promise")
        .expect("a digest");
    fs::write(root.join("src/b.c"), "22").expect("an edit");
    assert_eq!(
        reads(text, "test_a", root),
        Some(Ok(first)),
        "an edit nothing reads"
    );
    fs::write(root.join("data/x.txt"), "22").expect("an edit");
    let read = reads(text, "test_a", root)
        .expect("a promise")
        .expect("a digest");
    assert_ne!(read, first, "an edit to a promised read");
    fs::write(root.join("new.txt"), "").expect("a new file");
    let added = reads(text, "test_a", root)
        .expect("a promise")
        .expect("a digest");
    assert_ne!(added, read, "a file that came");
    fs::write(root.join("config.h"), "").expect("a look");
    assert_ne!(
        reads(text, "test_a", root),
        Some(Ok(added)),
        "something at a looked path"
    );
    // Another program's entry says nothing of this one.
    let other =
        "[cmake]\ntest_a = { reads = [\"data/**\"], looks = [\"config.h\"] }\nb = [\"src/**\"]\n";
    assert_eq!(reads(other, "test_a", root), reads(text, "test_a", root));
}

#[test]
fn a_file_beside_counts_only_where_an_entry_names_it() {
    let dir = checkout_folder();
    let root = dir.path();
    let of = |text: &str, beside: &[&str]| {
        let table = Table::parse(text, Path::new("/p/r.toml")).expect("a table");
        let section = table.section(Language::Cmake).expect("a section");
        let files = files(root);
        let reads = super::Reads::new(section, root, (&files, &[]), &hash);
        let reads = reads.beside(beside.iter().map(|&path| path.to_owned()).collect());
        reads.of("a").expect("a promise").expect("a digest")
    };
    let none = "[cmake]\n\"*\" = []\n";
    let data = "[cmake]\n\"*\" = [\"data/**\"]\n";
    let look = || {
        let beside = &["data", "new.txt"][..];
        (
            of(none, beside),
            of(data, beside),
            of(none, &["dat", "new"]),
        )
    };
    fs::remove_file(root.join("data/x.txt")).expect("removed");
    let before = look();
    fs::write(root.join("data/x.txt"), "1").expect("a new file");
    fs::write(root.join("new.txt"), "1").expect("a new file");
    let after = look();
    assert_eq!(after.0, before.0, "below `data`, and `new.txt` itself");
    assert_ne!(after.1, before.1, "the entry names it");
    assert_ne!(after.2, before.2, "a name that only begins alike");
}

#[test]
fn a_link_where_a_promised_glob_reaches_cannot_be_followed() {
    let dir = checkout_folder();
    let table = Table::parse("[cmake]\n\"*\" = [\"data/**\"]\n", Path::new("/p/r.toml"));
    let table = table.expect("a table");
    let section = table.section(Language::Cmake).expect("a section");
    let found = files(dir.path());
    let unfollowed = checkout(
        section,
        "a",
        dir.path(),
        (&found, &["data/link".into()]),
        &hash,
    );
    assert!(matches!(unfollowed, Some(Err(_))), "{unfollowed:?}");
    let beside = checkout(
        section,
        "a",
        dir.path(),
        (&found, &["src/link".into()]),
        &hash,
    );
    assert!(matches!(beside, Some(Ok(_))), "{beside:?}");
}

#[cfg(unix)]
#[test]
fn a_working_folder_counts_what_its_links_lead_to_but_what_it_skips() {
    use super::folder;
    let dir = tempfile::tempdir().expect("a folder");
    let (work, data) = (dir.path().join("work"), dir.path().join("data"));
    fs::create_dir_all(work.join("CMakeFiles")).expect("a folder");
    fs::create_dir_all(&data).expect("a folder");
    fs::write(work.join("suite.datax"), "1").expect("a file");
    fs::write(work.join("CMakeFiles/a.o"), "1").expect("a file");
    fs::write(data.join("key.pem"), "1").expect("a file");
    std::os::unix::fs::symlink(&data, work.join("data_files")).expect("a link");
    let skip = |path: &str| path == "CMakeFiles";
    let first = folder(&work, &skip, &hash).expect("a digest");
    fs::write(work.join("CMakeFiles/a.o"), "2").expect("an edit it skips");
    assert_eq!(folder(&work, &skip, &hash), Ok(first));
    fs::write(data.join("key.pem"), "2").expect("an edit behind a link");
    let behind = folder(&work, &skip, &hash).expect("a digest");
    assert_ne!(behind, first);
    fs::write(work.join("suite.datax"), "2").expect("an edit");
    assert_ne!(folder(&work, &skip, &hash), Ok(behind));
    std::os::unix::fs::symlink(&work, data.join("back")).expect("a loop");
    assert!(folder(&work, &skip, &hash).is_err());
}

#[test]
fn a_key_names_the_parts_that_changed() {
    let before = Facts::default();
    let mut after = before.clone();
    after.folder = [1; 32];
    after.named.push(("<build>/x".to_owned(), None));
    assert_eq!(
        after.changed_from(&before),
        ["its working folder", "the paths it names"]
    );
    assert!(before.changed_from(&before).is_empty());
}

#[cfg(unix)]
#[test]
fn a_folder_s_files_say_which_came_went_or_changed() {
    use super::files;
    let dir = tempfile::tempdir().expect("a folder");
    std::fs::write(dir.path().join("kept"), "1").expect("write");
    std::fs::write(dir.path().join("edited"), "1").expect("write");
    std::fs::write(dir.path().join("gone"), "1").expect("write");
    let before = files(dir.path(), &|_| false, &hash).expect("files");
    std::fs::write(dir.path().join("edited"), "2").expect("write");
    std::fs::remove_file(dir.path().join("gone")).expect("remove");
    std::fs::write(dir.path().join("new"), "1").expect("write");
    let after = files(dir.path(), &|_| false, &hash).expect("files");
    assert_eq!(after.changed_from(&before), ["edited", "gone", "new"]);
    assert_ne!(after.digest(), before.digest());
}

#[test]
fn what_programs_read_is_worked_out_once_for_each_set_of_entries() {
    use super::Reads;
    use std::cell::Cell;
    let dir = checkout_folder();
    let root = dir.path();
    let text = "[cmake]\n\"*\" = [\"data/**\"]\ntest_b = { reads = [\"src/**\"], looks = [\"config.h\"] }\nother = [\"a.txt\"]\n";
    let table = Table::parse(text, Path::new("/p/.fastgate/reads.toml")).expect("a table");
    let section = table.section(Language::Cmake).expect("a section");
    let found = files(root);
    let calls = Cell::new(0);
    let counted = |path: &Path| {
        calls.set(calls.get() + 1);
        hash(path)
    };
    let reads = Reads::new(section, root, (&found, &[]), &counted);
    for program in ["test_a", "test_b", "test_c", "test_b", "test_a"] {
        let alone = checkout(section, program, root, (&found, &[]), &hash);
        assert_eq!(reads.of(program), alone, "{program}");
        assert!(matches!(alone, Some(Ok(_))), "{program}");
    }
    // `test_a` and `test_c` share the one entry `"*"`: one file each for the two sets.
    assert_eq!(calls.get(), 1 + 2);
    assert_ne!(reads.of("test_a"), reads.of("test_b"));
    let none = Table::parse("[cmake]\nother = [\"a.txt\"]\n", Path::new("/p/r.toml"));
    let none = none.expect("a table");
    let section = none.section(Language::Cmake).expect("a section");
    assert_eq!(
        Reads::new(section, root, (&found, &[]), &hash).of("test_a"),
        None
    );
}
