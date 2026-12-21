//! A run makes the missing build folder of a target that it runs, and starts from a look taken
//! after that. It makes none for a target that reuses its pass, and none outside the checkout.

use super::*;

/// Two targets that each read a file at the checkout's top, where the build folder goes too.
fn checkout() -> Checkout {
    Checkout::new(vec!["t".into(), "u".into()], |_| "read.txt")
}

fn building(folder: std::path::PathBuf) -> StubRust {
    StubRust {
        builds: Some(folder),
        ..StubRust::default()
    }
}

fn asked(c: &Checkout) -> Vec<crate::verdict_cache::Asked> {
    let asked = c.asked(&c.names).into_iter();
    asked.map(|(name, env)| (name, env, Vec::new())).collect()
}

#[test]
fn the_build_folder_is_there_before_the_look_a_target_starts_from() {
    let c = checkout();
    let folder = c.loaded.root.join("out/deep");
    let lang = building(folder.clone());
    let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    let decided = run.decide_leaves(asked(&c), &BTreeSet::new());
    assert!(folder.is_dir());
    for name in &c.names {
        assert_eq!(decided.snapshots[name], run.pending[name].before.key());
    }
    let finished = run.finish(&passing_report(&c.names), Ok(()));
    for name in &c.names {
        let why = &finished.notes[name].why;
        assert!(why.contains("a verified pass was stored"), "{name}: {why}");
    }

    fs::remove_dir_all(c.loaded.root.join("out")).unwrap();
    let dir = c.claim("second");
    let mut run = c.run(&c.home, &dir, &languages);
    let decided = run.decide_leaves(asked(&c), &BTreeSet::new());
    assert_eq!(decided.reused.len(), 2);
    assert!(!folder.exists(), "a reused target builds nothing");
}

#[test]
fn a_name_made_after_the_starting_look_still_stores_no_pass() {
    let c = checkout();
    let lang = building(c.loaded.root.join("out"));
    let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_leaves(asked(&c), &BTreeSet::new());
    c.write("passing", "read and removed");
    fs::remove_file(c.loaded.root.join("passing")).unwrap();
    let finished = run.finish(&passing_report(&c.names), Ok(()));
    let why = &finished.notes["t"].why;
    assert!(why.contains("a folder covered by a declared read"), "{why}");
}

/// The key comes from the first look, so a later look over other bytes never replaces it.
#[test]
fn an_input_that_moved_before_the_second_look_stores_no_pass() {
    let c = checkout();
    let folder = c.loaded.root.join("out");
    let lang = building(folder.clone());
    let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    let mut decided = run.decide_all(&c.asked(&c.names));
    let first = decided.snapshots.clone();
    c.write("read.txt", "after\n");
    run.make_build_folders(&c.asked(&c.names), &mut decided);
    assert!(folder.is_dir());
    assert_eq!(decided.snapshots, first);
    let finished = run.finish(&passing_report(&c.names), Ok(()));
    let why = &finished.notes["t"].why;
    assert!(!why.contains("a verified pass was stored"), "{why}");
}

#[test]
fn a_build_folder_outside_the_checkout_is_left_to_the_build() {
    let c = checkout();
    let folder = c.dir.path().join("elsewhere");
    let lang = building(folder.clone());
    let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_leaves(asked(&c), &BTreeSet::new());
    assert!(!folder.exists());
}
