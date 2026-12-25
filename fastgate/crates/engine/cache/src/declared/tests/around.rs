//! What a runner adds to a declaration: the programs a target starts, found behind a version
//! manager's stand-in, the files that it reads, and those that its build makes.

use super::*;
use std::ffi::OsString;

/// A folder of small programs, each a file that only its content tells apart.
struct Programs(tempfile::TempDir);

impl Programs {
    fn new(files: &[&str]) -> Self {
        let programs = Self(crate::test_temp::tempdir());
        for file in files {
            programs.write(file, file);
        }
        programs
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0
            .path()
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn search(&self, folders: &[&str]) -> OsString {
        std::env::join_paths(folders.iter().map(|folder| self.0.path().join(folder))).unwrap()
    }
}

/// The inputs of a target that may start `name`, when its managers answer as `which` does.
fn stamps(
    fixture: &Fixture,
    search: &OsStr,
    name: &str,
    which: Option<&Which<'_>>,
) -> Result<Vec<InputStamp>, Unkeyable> {
    let request = Request {
        search,
        around: Around {
            programs: &[name],
            which,
            ..Around::default()
        },
        ..fixture.request(&fixture.project.root, &[])
    };
    verdict(&request, &Derived::default()).map(RunInputs::into_stamps)
}

fn same(left: &[InputStamp], right: &[InputStamp]) -> bool {
    compare_inputs(left, right).is_ok()
}

#[test]
fn a_manager_that_starts_another_version_changes_the_inputs() {
    let fixture = Fixture::new("", "always", None);
    for (name, stand_in, manager) in [
        ("python3", ".pyenv/shims/python3", ".pyenv/bin/pyenv"),
        ("node", "asdf/shims/node", "asdf/bin/asdf"),
        ("node", "volta/volta-shim", "volta/volta"),
    ] {
        let programs = Programs::new(&[stand_in, manager, "v1/tool", "v2/tool"]);
        // Volta names each stand-in after its program, as a link to its one file.
        let folder = Path::new(stand_in).parent().unwrap().to_str().unwrap();
        if stand_in.ends_with("volta-shim") {
            if cfg!(windows) {
                continue;
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(programs.path(stand_in), programs.path("volta/node"))
                .unwrap();
        }
        let search = programs.search(&[folder]);
        let at = |version: &str| {
            let chosen = programs.path(&format!("{version}/tool"));
            let which = |asked: &Path, program: &str| {
                assert_eq!(asked, programs.path(manager));
                assert_eq!(program, name);
                Ok(Some(format!("{}\n", chosen.display())))
            };
            stamps(&fixture, &search, name, Some(&which)).unwrap()
        };
        assert!(same(&at("v1"), &at("v1")), "{stand_in}");
        assert!(!same(&at("v1"), &at("v2")), "{stand_in}");
    }
}

#[test]
fn a_stand_in_whose_version_cannot_be_read_gives_no_key() {
    let fixture = Fixture::new("", "always", None);
    let programs = Programs::new(&[".pyenv/shims/python3", ".pyenv/bin/pyenv"]);
    let search = programs.search(&[".pyenv/shims"]);
    let failed = |_: &Path, _: &str| Err("it did not finish in time".to_owned());
    let nonsense = |_: &Path, _: &str| Ok(Some("not a path".to_owned()));
    for (which, part) in [
        (None, "nothing can ask it"),
        (Some(&failed as &Which<'_>), "did not finish"),
        (Some(&nonsense as &Which<'_>), "names no program"),
    ] {
        let why = stamps(&fixture, &search, "python3", which).unwrap_err().0;
        assert!(why.contains("`python3`") && why.contains(part), "{why}");
    }
    let gone = Programs::new(&[".pyenv/shims/python3"]);
    let search = gone.search(&[".pyenv/shims"]);
    let why = stamps(&fixture, &search, "python3", None).unwrap_err().0;
    assert!(why.contains("`pyenv` was not found"), "{why}");
}

/// Which program mise starts is told by a rule of its own, so another mise is another input, also
/// behind a stand-in that is no link to it. Every other manager was asked, and its answer counts.
#[cfg(unix)]
#[test]
fn another_mise_changes_the_inputs_and_another_pyenv_does_not() {
    let fixture = Fixture::new("", "always", None);
    for (manager, counts) in [("mise", true), ("pyenv", false)] {
        let program = format!("{manager}/bin/{manager}");
        let programs = Programs::new(&[&format!("{manager}/shims/node"), &program, "v1/node"]);
        let search = programs.search(&[&format!("{manager}/shims")]);
        let chosen = programs.path("v1/node").display().to_string();
        for answer in [Some(chosen), None] {
            let which = |_: &Path, _: &str| Ok(answer.clone());
            let collect = || stamps(&fixture, &search, "node", Some(&which)).unwrap();
            let before = collect();
            assert!(same(&before, &collect()), "{manager}");
            programs.write(
                &program,
                &format!("{manager} of another release {answer:?}"),
            );
            assert_eq!(!same(&before, &collect()), counts, "{manager}");
        }
    }
}

#[test]
fn the_search_goes_on_behind_a_stand_in_that_starts_nothing_here() {
    let fixture = Fixture::new("", "always", None);
    let programs = Programs::new(&[".pyenv/shims/python3", ".pyenv/bin/pyenv", "own/python3"]);
    let search = programs.search(&[".pyenv/shims", "own"]);
    let idle = |_: &Path, _: &str| Ok(None);
    let collect = || stamps(&fixture, &search, "python3", Some(&idle)).unwrap();
    let before = collect();
    programs.write("own/python3", "another build");
    assert!(!same(&before, &collect()));
}

#[test]
fn rustups_copies_of_itself_stand_for_the_toolchains_programs() {
    let fixture = Fixture::new("", "always", None);
    let programs = Programs::new(&["bin/rustup", "bin/cargo", "toolchain/cargo"]);
    // rustup installs each proxy as a byte-for-byte copy of itself.
    std::fs::copy(programs.path("bin/rustup"), programs.path("bin/cargo")).unwrap();
    let search = programs.search(&["bin"]);
    let chosen = programs.path("toolchain/cargo");
    let which = |_: &Path, _: &str| Ok(Some(chosen.display().to_string()));
    let collect = || stamps(&fixture, &search, "cargo", Some(&which)).unwrap();
    let before = collect();
    programs.write("toolchain/cargo", "a newer toolchain");
    assert!(!same(&before, &collect()), "the stand-in hid the toolchain");

    // A Cargo of its own beside rustup is the program itself, and nothing is asked.
    programs.write("bin/cargo", "a system package");
    let never = |_: &Path, _: &str| panic!("the program itself was asked about");
    stamps(&fixture, &search, "cargo", Some(&never)).unwrap();
}

/// What a search for `tool` finds in `v1/bin` and then in `own`, before and after `change`. The targets
/// of one look search once, so a second one of the same look finds the same. The next look searches
/// again.
#[cfg(unix)]
fn searched_again(change: impl FnOnce(&Programs), found: [&[&str]; 2]) {
    let fixture = Fixture::new("", "always", None);
    let programs = Programs::new(&["v1/bin/tool", "v2/bin/tool", "own/tool"]);
    let search = programs.search(&["v1/bin", "own"]);
    let request = Request {
        search: &search,
        around: Around {
            programs: &["tool"],
            ..Around::default()
        },
        ..fixture.request(&fixture.project.root, &[])
    };
    let finds = |listing: &Listing<'_>| -> BTreeSet<PathBuf> {
        let derived = Derived::default();
        let inputs = collect_shared_verdict(&request, &derived, listing, deadline()).unwrap();
        let keys = inputs.stamps().iter().map(InputStamp::key);
        let programs = keys.filter(|(_, kind)| *kind == InputKind::Executable);
        programs.map(|(path, _)| path.to_owned()).collect()
    };
    let [before, after] = found.map(|names| {
        let paths = names.iter().map(|name| programs.path(name));
        paths.collect::<BTreeSet<_>>()
    });
    let first = look(&request).unwrap();
    assert_eq!(finds(&first), before);
    change(&programs);
    assert_eq!(finds(&first), before, "the same look");
    let later = first.next(deadline()).unwrap();
    assert_eq!(finds(&later), after, "the next look");
}

#[cfg(unix)]
#[test]
fn the_next_look_sees_that_a_program_was_replaced() {
    let notes = |at: &Programs| {
        fs::remove_file(at.path("v1/bin/tool")).unwrap();
        fs::write(at.path("v1/bin/tool"), "nobody may start this").unwrap();
    };
    searched_again(notes, [&["v1/bin/tool"], &["own/tool"]]);
}

#[cfg(unix)]
#[test]
fn the_next_look_sees_that_a_link_was_turned() {
    let turn = |at: &Programs| {
        fs::remove_file(at.path("v1/bin/tool")).unwrap();
        std::os::unix::fs::symlink(at.path("v2/bin/tool"), at.path("v1/bin/tool")).unwrap();
    };
    searched_again(turn, [&["v1/bin/tool"], &["v1/bin/tool", "v2/bin/tool"]]);
}

#[cfg(unix)]
#[test]
fn the_next_look_sees_that_a_folder_moved() {
    let away = |at: &Programs| fs::rename(at.path("v1"), at.path("old")).unwrap();
    searched_again(away, [&["v1/bin/tool"], &["own/tool"]]);
    let another = |at: &Programs| {
        away(at);
        std::os::unix::fs::symlink(at.path("v2"), at.path("v1")).unwrap();
    };
    searched_again(another, [&["v1/bin/tool"], &["v1/bin/tool", "v2/bin/tool"]]);
}

#[test]
fn a_steps_inputs_are_inputs_and_the_files_it_makes_are_not() {
    let fixture = Fixture::new("", "always", None);
    let write = |name: &str, text: &str| {
        let path = fixture.project.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(".gitignore", "/schema/made/\n");
    write("schema/a.txt", "one");
    write("schema/made/out.txt", "one");
    let command = fixture.project.project.target["suite.t"]
        .value
        .command
        .as_ref();
    let place = command.and_then(|words| words.source.location("")).unwrap();
    let pattern = |glob: &str| Pattern {
        glob: glob.into(),
        source: place.clone(),
    };
    let reads = [pattern("schema")];
    let made = [pattern("schema/made")];
    let collect = |made: &[Pattern]| {
        let request = Request {
            around: Around {
                reads: &reads,
                made,
                own: true,
                ..Around::default()
            },
            ..fixture.request(&fixture.project.root, &[])
        };
        keyed(&request, &Derived::default()).unwrap()
    };
    let before = collect(&made);
    write("schema/made/out.txt", "two");
    assert!(
        same_key(&before, &collect(&made)),
        "a file that the build makes is no input"
    );
    let without = collect(&[]);
    write("schema/made/out.txt", "three");
    assert!(!same_key(&without, &collect(&[])));
    write("schema/a.txt", "two");
    assert!(
        !same_key(&before, &collect(&made)),
        "what the build reads is an input"
    );

    // A file that Git tracks is a source, whatever a build does to it.
    let root = &fixture.project.root;
    git(root, &["add", "-f", "--", "schema/made/out.txt"]);
    let tracked = collect(&made);
    write("schema/made/out.txt", "four");
    assert!(
        !same_key(&tracked, &collect(&made)),
        "a tracked output is an input"
    );
}
