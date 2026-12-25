//! A run makes the missing build folder of a target that it runs, and starts from a look taken
//! after that. It makes none for a target that reuses its pass, and none outside the checkout.

use super::*;

/// Two targets that each read a file at the checkout's top, where the build folder goes too.
fn checkout() -> Checkout {
    Checkout::new(vec!["t".into(), "u".into()], |_| "read.txt")
}

fn building(folder: std::path::PathBuf) -> StubRust {
    StubRust {
        builds: vec![folder],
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

/// A tool marks only a folder that it makes itself, so the run marks the one that it makes for it.
/// No other folder of the build gets the mark, because it can hold what a test reads.
#[test]
fn the_build_folder_holds_the_mark_of_its_tool() {
    let c = checkout();
    let root = &c.loaded.root;
    let (state, programs) = (root.join("out/state"), root.join("out/programs"));
    let lang = StubRust {
        builds: vec![state.clone(), programs.clone()],
        build_mark: Some((state.clone(), "the tool's own words")),
        ..StubRust::default()
    };
    let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_leaves(asked(&c), &BTreeSet::new());
    let mark = fastgate_base::ignored::CACHE_TAG;
    assert_eq!(
        fs::read_to_string(state.join(mark)).unwrap(),
        "the tool's own words"
    );
    assert!(programs.is_dir() && !programs.join(mark).exists());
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
    let why = &finished.notes["t.unit"].why;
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
    let why = &finished.notes["t.unit"].why;
    assert!(!why.contains("a verified pass was stored"), "{why}");
}

/// A new folder moves the stamp of the folder it is in and of no other. When no target holds that
/// one, the build can make its own, and a second look would tell nothing new.
#[test]
fn a_build_folder_beside_no_read_costs_no_second_look() {
    let c = checkout();
    let root = &c.loaded.root;
    for (folder, looks) in [("t/out", 1), ("out", 2)] {
        // The stub counts its calls only when it names a package to panic in.
        let lang = StubRust {
            panic_pkg: Some("t"),
            ..building(root.join(folder))
        };
        let (dir, languages) = (
            c.claim(looks.to_string().as_str()),
            Languages::new().with(&lang),
        );
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_leaves(asked(&c), &BTreeSet::new());
        assert_eq!(lang.calls.load(Ordering::SeqCst), looks, "{folder}");
        assert_eq!(root.join(folder).exists(), looks == 2, "{folder}");
    }
}

/// Runs a build that names each of `named` in turn, and checks that none is made. `outside` is a
/// folder beside the checkout.
fn assert_left_to_the_build(c: &Checkout, outside: &Path, named: Vec<std::path::PathBuf>) {
    for (at, folder) in named.into_iter().enumerate() {
        let lang = building(folder.clone());
        let dir = c.claim(&format!("run-{at}"));
        let languages = Languages::new().with(&lang);
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_leaves(asked(c), &BTreeSet::new());
        assert!(!folder.exists(), "{}", folder.display());
        assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
    }
}

#[test]
fn a_build_folder_outside_the_checkout_is_left_to_the_build() {
    let c = checkout();
    let outside = c.dir.path().join("elsewhere");
    fs::create_dir(&outside).unwrap();
    let named = vec![
        outside.join("plain"),
        c.loaded.root.join("../elsewhere/dotted"),
        // Nothing says where a `..` after a missing folder leads.
        c.loaded.root.join("missing/../unclear"),
    ];
    assert_left_to_the_build(&c, &outside, named);
    assert!(!c.loaded.root.join("unclear").exists());
}

/// `..` that leads back into the checkout names a folder there.
#[test]
fn a_build_folder_named_from_a_sibling_is_made() {
    let c = checkout();
    let lang = building(c.loaded.root.join("t/../out"));
    let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_leaves(asked(&c), &BTreeSet::new());
    assert!(c.loaded.root.join("out").is_dir());
}

#[test]
fn a_worker_leaves_the_folder_to_its_coordinator() {
    let c = checkout();
    let folder = c.loaded.root.join("out");
    let lang = building(folder.clone());
    let (dir, languages) = (c.claim("worker"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    // Its coordinator took no look, so there is no digest to hand it.
    run.set_coordinator_snapshot("t.unit", None, None);
    run.look_up(c.asked(&c.names[..1]), &[]);
    assert!(run.pending.contains_key("t.unit"));
    assert!(!folder.exists());
}

/// A later target's build may never start, such as after a step that fails. A folder made for it
/// all the same would cost a target that already ran its pass.
#[test]
fn a_serial_run_makes_no_folder_after_a_command_ran() {
    let c = checkout();
    let folder = c.loaded.root.join("out");
    let lang = StubRust {
        builds_for: Some("u"),
        ..building(folder.clone())
    };
    let (dir, languages) = (c.claim("serial"), Languages::new().with(&lang));
    let mut run = c.run(&c.home, &dir, &languages);
    run.look_up(c.asked(&c.names[..1]), &[]);
    fastgate_base::started::count();
    run.commands_ended();
    run.look_up(c.asked(&c.names[1..]), &[]);
    assert!(!folder.exists());
    let finished = run.finish(&passing_report(&c.names[..1]), Ok(()));
    let why = &finished.notes["t.unit"].why;
    assert!(why.contains("a verified pass was stored"), "{why}");
}

/// Only Unix makes a link without a right that most accounts lack.
#[cfg(all(test, unix))]
mod links {
    use super::*;

    #[test]
    fn a_build_folder_under_a_link_out_of_the_checkout_is_left_to_the_build() {
        let c = checkout();
        let outside = c.dir.path().join("elsewhere");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, c.loaded.root.join("link")).unwrap();
        let named = vec![c.loaded.root.join("link/linked")];
        assert_left_to_the_build(&c, &outside, named);
    }

    /// A link whose target is missing leads nowhere until the first folder is made, and then outside.
    #[test]
    fn a_folder_that_makes_a_link_lead_outside_opens_no_way_there() {
        let c = checkout();
        let (root, outside) = (&c.loaded.root, c.dir.path().join("elsewhere"));
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink("cache/../../elsewhere", root.join("link")).unwrap();
        let lang = StubRust {
            builds: vec![root.join("cache"), root.join("link/build")],
            ..StubRust::default()
        };
        let (dir, languages) = (c.claim("first"), Languages::new().with(&lang));
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_leaves(asked(&c), &BTreeSet::new());
        assert!(root.join("cache").is_dir() && root.join("link").is_dir());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    }
}

/// Only Linux has the watch of the files that a target opens.
#[cfg(all(test, target_os = "linux"))]
mod watched {
    use super::*;

    /// An ignored file that no declared read names is in no key, so only the watch can learn that a
    /// test read it. One that appears between the two looks must be watched like any other.
    #[test]
    fn an_ignored_file_new_between_the_looks_is_watched() {
        let c = Checkout::with_sources(vec!["t".into()], |_| "read.txt", |_| "data/**".to_owned());
        fs::create_dir(c.loaded.root.join("data")).unwrap();
        c.write(".gitignore", "/data/fixture.log\n");
        let lang = building(c.loaded.root.join("out"));
        let languages = Languages::new().with(&lang);
        let dir = c.claim("first");
        let mut run = c.run(&c.home, &dir, &languages);
        let mut decided = run.decide_all(&c.asked(&c.names));
        c.write("data/fixture.log", "A");
        run.make_build_folders(&c.asked(&c.names), &mut decided);
        run.target_starts("t.unit");
        fs::read(c.loaded.root.join("data/fixture.log")).unwrap();
        run.target_ends("t.unit");
        let finished = run.finish(&passing_report(&c.names), Ok(()));
        let why = &finished.notes["t.unit"].why;
        assert!(why.contains("a verified pass was stored"), "{why}");

        let decide = |name: &str| {
            let dir = c.claim(name);
            let mut run = c.run(&c.home, &dir, &languages);
            run.decide_all(&c.asked(&c.names)).reused.len()
        };
        assert_eq!(decide("same"), 1);
        c.write("data/fixture.log", "B");
        assert_eq!(decide("edited"), 0, "the test read the file that changed");
    }
}
