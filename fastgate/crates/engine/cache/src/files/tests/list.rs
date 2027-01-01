//! The list must always be the one that Git gives now.

use super::*;
use fastgate_workspace::config::IGNORED;
use std::collections::BTreeMap;

#[test]
fn a_file_made_after_git_listed_and_before_its_folder_was_stamped_is_seen() {
    let fixture = Fixture::new(&["tests/a"]);
    let late = fixture.root.join("tests/conftest.py");
    let made = late.clone();
    AFTER_LIST.set(Some(Box::new(move || fs::write(made, "x").expect("made"))));
    let files = fixture.look();
    assert!(late.exists() && files.file(Path::new("tests/conftest.py")).is_none());
    assert_eq!(files.again(until()), changed(&["tests/conftest.py"]));
    later();
    let next = fixture.look();
    assert!(next.file(Path::new("tests/conftest.py")).is_some());
}

/// No key may hold the list, or an entry of it would cost every pass of a check that reads the
/// whole checkout.
#[test]
fn the_list_of_ignored_warnings_is_never_listed() {
    let fixture = Fixture::new(&["a", ".fastgate/fastgate.yaml"]);
    later();
    let files = fixture.look();
    fixture.write(IGNORED, "one");
    assert_eq!(files.again(until()), Ok(()), "untracked");
    git(&fixture.root, &["add", "-A"]);
    assert_eq!(files.again(until()), Ok(()), "staged");
    fixture.write(IGNORED, "another");
    assert_eq!(files.again(until()), Ok(()), "tracked and edited");
    assert_eq!(files.whole(), fixture.afresh().whole());
}

#[test]
fn a_file_in_a_folder_that_held_nothing_git_lists_is_seen() {
    let fixture = Fixture::new(&["a", ".gitignore"]);
    fixture.write(".gitignore", "*.log\ncache/\n");
    fixture.write("logs/x.log", "x");
    fixture.write("cache/y", "x");
    fs::create_dir_all(fixture.root.join("empty/inner")).expect("folders");
    later();
    let files = fixture.look();
    fixture.write("logs/z.log", "x");
    fixture.write("cache/z", "x");
    assert_eq!(files.again(until()), Ok(()));
    let new = ["empty/inner/new", "logs/new"];
    for path in new {
        fixture.write(path, "x");
    }
    assert_eq!(files.again(until()), changed(&new));
    assert_eq!(fixture.look().whole(), fixture.afresh().whole());
}

#[test]
fn every_kind_of_ignore_rule_lists_the_checkout_again() {
    let fixture = Fixture::new(&["a", "sub/.gitignore", "tool/kept"]);
    let user = fixture.home.path().join("ignore");
    fs::write(&user, "").expect("written");
    git(
        &fixture.root,
        &["config", "core.excludesFile", user.to_str().expect("text")],
    );
    git(&fixture.root, &["config", "core.ignoreCase", "false"]);
    fixture.write(".gitignore", "upper\n");
    fixture.write("UPPER", "x");
    fixture.write("tool/deep/new", "x");
    fixture.write("sub/one", "x");
    fixture.write("two", "x");
    fixture.write("three", "x");
    fixture.write("hidden/.gitignore", "*\n");
    fixture.write("hidden/four", "x");
    later();
    let seen = |files: &Files, path: &str| files.file(Path::new(path)).is_some();
    let was = fixture.look();
    assert!(
        ["sub/one", "two", "three", "UPPER"]
            .iter()
            .all(|path| seen(&was, path))
    );
    assert!(!seen(&was, "hidden/four"));
    let rules = [
        (fixture.root.join("sub/.gitignore"), "one\n", "sub/one"),
        (fixture.root.join(".git/info/exclude"), "two\n", "two"),
        (user.clone(), "three\n", "three"),
        (fixture.root.join("hidden/.gitignore"), "\n", "hidden/four"),
    ];
    for (file, text, path) in rules {
        sleep(Duration::from_millis(10));
        fs::write(file, text).expect("written");
        assert_eq!(seen(&fixture.look(), path), path == "hidden/four", "{path}");
    }
    git(&fixture.root, &["config", "core.excludesFile", ""]);
    assert!(seen(&fixture.look(), "three"));
    assert!(seen(&fixture.look(), "tool/deep/new"));
    fixture.write("tool/.gitignore", "new\n");
    assert!(!seen(&fixture.look(), "tool/deep/new"));
    git(&fixture.root, &["config", "core.ignoreCase", "true"]);
    assert!(!seen(&fixture.look(), "UPPER"));
}

#[test]
fn a_repository_inside_the_checkout_gives_no_key_until_it_is_ignored() {
    let mut fixture = Fixture::new(&["a", "tracked/b"]);
    later();
    // No index yet, so the refused look keeps its list.
    fixture.write("nested/x", "x");
    git(&fixture.root.join("nested"), &["init", "-q"]);
    let why = fixture.refusal();
    assert!(
        why.starts_with("`nested` is a Git repository of its own"),
        "{why}"
    );
    let border = fixture.root.join("nested/.git");
    let aside = fixture.root.join("nested/git");
    fs::rename(&border, &aside).expect("renamed");
    let files = fixture.look();
    assert!(files.file(Path::new("nested/x")).is_some());
    fs::rename(&aside, &border).expect("renamed");
    let Err(Changed::Files(moved)) = files.again(until()) else {
        panic!("the nested files were not seen");
    };
    assert!(moved.contains(&"nested".into()) && moved.contains(&"nested/x".into()));
    fixture.exclude = ["nested".into()].into();
    let files = fixture.look();
    assert_eq!(files.again(until()), Ok(()));
    fixture.exclude = Default::default();
    fixture.write(".gitignore", "nested\n");
    fixture.look();
    // One around files that this checkout tracks hides nothing.
    git(&fixture.root.join("tracked"), &["init", "-q"]);
    fixture.write("tracked/new", "x");
    let files = fixture.look();
    assert!(files.file(Path::new("tracked/new")).is_some());
}

/// The look that found a move is the checkout at that moment, so a change after it is named by the
/// next look.
#[test]
fn a_change_after_a_moved_look_is_named_by_the_next_again() {
    let fixture = Fixture::new(&["a", "b"]);
    later();
    let files = fixture.look();
    fixture.write("a", "edited");
    let (next, moved) = files.later(until()).expect("a look").expect("a move");
    assert_eq!(moved, names(&["a"]));
    assert_eq!(next.whole(), fixture.afresh().whole());
    fixture.write("b", "edited");
    assert_eq!(next.again(until()), changed(&["b"]));
}

/// A reader that says whose work a move touches needs to know what kind of move it is.
#[test]
fn a_move_says_whether_the_file_holds_other_bytes_and_whether_git_tracks_it() {
    let fixture = Fixture::new(&["a", "b", "c"]);
    fixture.write("loose", "one");
    later();
    let files = fixture.look();
    assert!(files.next(until()).expect("a look").is_none());
    fixture.write("a", "edited");
    let same = fs::read_to_string(fixture.root.join("b")).expect("read");
    fixture.write("b", &same);
    fs::remove_file(fixture.root.join("c")).expect("removed");
    fixture.write("loose", "two");
    fixture.write("new", "x");
    let (next, moves) = files.next(until()).expect("a look").expect("a move");
    let told = moves.files.iter();
    let told: Vec<_> = told
        .map(|moved| (moved.path.as_str(), moved.other, moved.untracked))
        .collect();
    let all = [
        ("a", true, false),
        ("b", false, false),
        ("c", true, false),
        ("loose", true, true),
        ("new", true, true),
    ];
    assert_eq!(told, all);
    assert!(!moves.head && !moves.staged);
    git(&fixture.root, &["add", "a"]);
    let (next, moves) = next.next(until()).expect("a look").expect("a move");
    assert!(moves.files.is_empty() && !moves.head && moves.staged);
    // The digest of what is staged is an input of every answer of Git.
    assert_ne!(next.staged(), files.staged());
    git(&fixture.root, &["commit", "-qm", "a"]);
    let (_, moves) = next.next(until()).expect("a look").expect("a move");
    assert!(moves.files.is_empty() && moves.head);
}

#[cfg(unix)]
#[test]
fn an_edit_behind_a_link_writes_no_link() {
    let fixture = Fixture::new(&["a", "b"]);
    link("a", fixture.root.join("to"));
    git(&fixture.root, &["add", "to"]);
    later();
    let files = fixture.look();
    let relinked = |files: &Files| {
        let (next, moves) = files.next(until()).expect("a look").expect("a move");
        let to = moves.files.into_iter().find(|moved| moved.path == "to");
        let to = to.expect("the link moved");
        assert!(to.other);
        (next, to.relinked)
    };
    fixture.write("a", "edited");
    let (files, edited) = relinked(&files);
    assert!(!edited);
    fs::remove_file(fixture.root.join("to")).expect("removed");
    link("b", fixture.root.join("to"));
    let (files, elsewhere) = relinked(&files);
    assert!(elsewhere);
    fs::remove_file(fixture.root.join("to")).expect("removed");
    assert!(relinked(&files).1);
}

#[test]
fn a_moved_look_gives_the_refusals_a_fresh_look_gives() {
    let fixture = Fixture::new(&["a"]);
    later();
    let files = fixture.look();
    fixture.write("nested/x", "x");
    git(&fixture.root.join("nested"), &["init", "-q"]);
    #[cfg(unix)]
    link(fixture.home.path(), fixture.root.join("away"));
    let (next, _) = files.later(until()).expect("a look").expect("a move");
    let fresh = fixture.afresh();
    let refused = |files: &Files| -> Vec<(PathBuf, String)> {
        let refused = files.refused();
        refused
            .map(|(path, why)| (path.into(), why.into()))
            .collect()
    };
    assert_eq!(refused(&next).len(), if cfg!(unix) { 2 } else { 1 });
    assert_eq!(refused(&next), refused(&fresh));
    assert_eq!(next.whole(), fresh.whole());
}

#[test]
fn a_submodule_is_listed_like_the_rest() {
    let inner = Fixture::new(&["lib/x", ".env.x"]);
    let fixture = Fixture::new(&["a"]);
    let from = inner.root.to_str().expect("text");
    git(
        &fixture.root,
        &["submodule", "--quiet", "add", from, "deps/inner"],
    );
    git(&fixture.root, &["commit", "-qm", "submodule"]);
    later();
    let files = fixture.look();
    let state = |path| files.file(Path::new(path)).map(|file| file.kind);
    assert_eq!(state("deps/inner/lib/x"), Some(Kind::File));
    assert_eq!(state("deps/inner/.env.x"), Some(Kind::Blob));
    assert_eq!(fixture.look().hashed(), 0);
    fixture.write("deps/inner/new", "x");
    assert_eq!(files.again(until()), changed(&["deps/inner/new"]));
    let clone = fixture.home.path().join("clone");
    let here = fixture.root.to_str().expect("text");
    git(
        &fixture.root,
        &["clone", "-q", here, clone.to_str().expect("text")],
    );
    fixture
        .try_at(&clone)
        .expect("a submodule that is not checked out");
    fs::write(clone.join("deps/inner/stray"), "x").expect("written");
    let files = fixture.try_at(&clone).expect("the rest has a key");
    assert_eq!(
        files.refused().collect::<Vec<_>>()[0].1,
        "`deps/inner` is a submodule with files but no checkout"
    );
}

const SEEDS: u64 = 4;

/// The bytes at each path that Git lists, read with no help from the code under test. `None` is a
/// path with no file.
fn truth(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut git = fastgate_base::test_git::command(root);
    git.args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]);
    let listed = git.output().expect("git starts").stdout;
    let listed = String::from_utf8(listed).expect("text");
    let paths = listed.split_terminator('\0');
    let state = |path: &str| {
        let full = root.join(path);
        match fs::read_link(&full) {
            Ok(text) => Some(text.into_os_string().into_encoded_bytes()),
            Err(_) => fs::read(&full).ok(),
        }
    };
    paths.map(|path| (path.to_owned(), state(path))).collect()
}

fn check(fixture: &Fixture, kept: &Files, was: &BTreeMap<String, Option<Vec<u8>>>) -> Files {
    let again = kept.again(until());
    let now = fixture.look();
    let is = truth(&fixture.root);
    let listed: Vec<PathBuf> = now.paths().map(Into::into).collect();
    assert_eq!(listed, is.keys().map(PathBuf::from).collect::<Vec<_>>());
    for (path, bytes) in &is {
        let found = now.file(Path::new(path)).expect("listed");
        assert_eq!(found.kind == Kind::Absent, bytes.is_none(), "{path}");
        if found.kind == Kind::File {
            let bytes = bytes.as_ref().expect("a file");
            assert_eq!(found.digest[..], Sha256::digest(bytes)[..], "{path}");
        }
    }
    let moved = is.keys().chain(was.keys());
    for path in moved.filter(|path| is.get(*path) != was.get(*path)) {
        match &again {
            Err(Changed::Files(named)) => assert!(named.contains(&path.into()), "{path}"),
            other => panic!("{path} moved, and the answer was {other:?}"),
        }
    }
    now
}

/// Random work in a checkout. After each step a look must list what Git lists now, with the bytes
/// on disk, and `again` on the look before must name every path that differs.
#[test]
fn a_look_is_what_git_and_the_disk_say_and_again_names_every_change() {
    let folders = ["", "src/", "src/deep/", "lib/", "new/", "new/in/", "src/a/"];
    let leaves = ["a", "b", "c", "x.log", "y", ".env", "build"];
    let steps = [
        "write", "write", "write", "delete", "drop", "mkdir", "add", "untrack", "commit", "rules",
        "rename", "link",
    ];
    for seed in 1..=SEEDS {
        let fixture = Fixture::new(&["a", "src/b", "src/deep/c", "lib/d", ".gitignore"]);
        fixture.write(".gitignore", "*.log\nbuild/\n");
        later();
        let mut random = seed;
        let mut pick = |from: &[&'static str]| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            from[(random >> 33) as usize % from.len()]
        };
        let mut kept = fixture.look();
        for _ in 0..30 {
            let was = truth(&fixture.root);
            let (step, path) = (pick(&steps), pick(&folders).to_owned() + pick(&leaves));
            step_in(&fixture.root, step, &path, pick(&folders));
            // Shown only when the test fails.
            println!("seed {seed}: {step} {path}");
            sleep(Duration::from_millis(5));
            kept = check(&fixture, &kept, &was);
        }
    }
}

fn step_in(root: &Path, step: &str, path: &str, folder: &str) {
    let full = root.join(path);
    let quiet = |args: &[&str]| {
        fastgate_base::test_git::command(root)
            .args(args)
            .output()
            .expect("git starts");
    };
    // A step that the tree does not allow does nothing, such as a file where a folder is.
    match step {
        "write" => {
            let _ = fs::create_dir_all(full.parent().expect("a parent"));
            let _ = fs::write(&full, format!("{path}{}", full.exists()));
        }
        "delete" => drop(fs::remove_file(&full).or_else(|_| fs::remove_dir_all(&full))),
        "drop" if !folder.is_empty() => drop(fs::remove_dir_all(root.join(folder))),
        "mkdir" => drop(fs::create_dir_all(&full)),
        "add" => quiet(&["add", "-f", "--", path]),
        "untrack" => quiet(&["rm", "-rq", "--cached", "--", path]),
        "commit" => quiet(&["commit", "-qam", "x"]),
        "rules" => {
            let _ = fs::write(
                root.join(folder).join(".gitignore"),
                format!("{path}\n*.log\n"),
            );
        }
        "rename" => drop(fs::rename(&full, root.join(folder).join("moved"))),
        "link" if cfg!(unix) => {
            let _ = fastgate_base::fs::link::symlink(&root.join("lib"), &full);
        }
        _ => {}
    }
}

#[cfg(unix)]
#[test]
fn the_checkout_lists_index_names_and_expands_only_untracked_folders() {
    let fixture = Fixture::new(&["src/a", "web/b"]);
    fixture.write("src/? tab\tname", "loose");
    fixture.write("new/folder/sub/file", "nested");
    let files = fixture.look();
    assert_eq!(files.tracked(), ["src/a", "web/b"]);
    assert!(files.file(Path::new("src/? tab\tname")).is_some());
    assert!(files.file(Path::new("new/folder/sub/file")).is_some());
}

/// A name on the list of caches says nothing of a file that Git would add, because `coverage`
/// is a source folder too. Only Git's ignore makes such a name an output.
#[test]
fn a_file_git_would_add_counts_in_a_folder_named_like_a_cache() {
    let fixture = Fixture::new(&["coverage/a.txt", ".gitignore"]);
    fixture.write(".gitignore", "/ignored/coverage/\n");
    fixture.write("coverage/b.txt", "new");
    fixture.write("ignored/coverage/c.txt", "made");
    later();
    let files = fixture.look();
    assert!(files.file(Path::new("coverage/b.txt")).is_some());
    assert!(files.file(Path::new("ignored/coverage/c.txt")).is_none());
}

#[test]
fn the_first_look_takes_a_readers_listing_and_the_look_after_it_names_what_came_since() {
    let fixture = Fixture::new(&["a"]);
    let repo = Repo::open(&fixture.root).expect("a checkout");
    assert_eq!(repo.first_candidates().expect("a listing"), ["a"]);
    fixture.write("came-between", "x");
    let files = fixture.confirmed();
    let between = Path::new("came-between");
    assert!(
        files.file(between).is_none(),
        "the look took the reader's listing"
    );
    assert_eq!(files.again(until()), changed(&["came-between"]));
    assert!(
        fixture.look().file(between).is_some(),
        "the next look lists anew"
    );
}

#[test]
fn a_look_that_no_later_look_confirms_lists_anew() {
    let fixture = Fixture::new(&["a"]);
    let repo = Repo::open(&fixture.root).expect("a checkout");
    assert_eq!(repo.first_candidates().expect("a listing"), ["a"]);
    fixture.write("came-between", "x");
    assert!(fixture.look().file(Path::new("came-between")).is_some());
}
