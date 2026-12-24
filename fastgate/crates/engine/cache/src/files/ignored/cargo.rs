//! The programs that Cargo leaves in a profile's folder for others to start, such as
//! `target/debug/app`, and the sources that rustc noted for each.

use super::walk::runs;
use crate::{Unkeyable, files::Files};
use fastgate_base::fs::file;
use fastgate_base::ignored::{cargo_builds_in, cargo_profile};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Whether the file at the absolute `path` is such a program.
pub fn cargo_left(path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str());
    path.parent().is_some_and(cargo_profile)
        && path
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && name.is_some_and(|name| runs(name, &meta)))
}

impl Files {
    /// Such programs in folders that Git ignores and `.fastignore` leaves out, absolute. No walk
    /// enters one of these folders.
    pub fn programs_left_out(&self, until: Instant) -> Result<Vec<PathBuf>, Unkeyable> {
        let ignored = self.ignored_entries(until)?;
        let folders = ignored.iter().filter(|(_, folder)| *folder);
        let builds = folders.map(|(path, _)| self.root.join(path));
        let builds = builds.filter(|folder| cargo_builds_in(folder));
        // `target/debug` lies in the first ones and `target/<platform>/debug` below them.
        let first: Vec<_> = builds.flat_map(|build| inside(&build)).collect();
        let second = first.iter().flat_map(|folder| inside(folder));
        let left_out = |folder: &PathBuf| {
            let own = folder.strip_prefix(&self.root).unwrap_or(folder);
            self.exclusions().skips(own, true) && cargo_profile(folder)
        };
        let profiles = second.chain(first.iter().cloned()).filter(left_out);
        let files = profiles.flat_map(|profile| inside(&profile));
        Ok(files.filter(|file| cargo_left(file)).collect())
    }
}

/// Whether `counts` holds for each source of the file that Cargo built at the absolute `path`, but
/// for what the build made itself. `None` when nothing says for sure what the sources are.
pub fn cargo_sources(path: &Path, counts: impl Fn(&Path) -> bool) -> Option<bool> {
    let build = path.ancestors().skip(1).find(|at| cargo_builds_in(at))?;
    let kind = path.extension().and_then(|kind| kind.to_str());
    let made = match path.parent().filter(|folder| cargo_profile(folder)) {
        Some(profile) if kind != Some("d") => made_as(path, profile)?,
        _ => path.to_owned(),
    };
    let name = made.file_name()?.to_str()?;
    // Only rustc opens these two, and its note on them goes by the crate's own name.
    let library = matches!(kind, Some("rlib" | "rmeta"));
    let name = name.strip_prefix("lib").filter(|_| library).unwrap_or(name);
    let note = made.with_file_name(name).with_extension("d");
    let note = fs::read_to_string(note).ok()?;
    // rustc names a source from the folder that Cargo started it in, which is the workspace's.
    let sources = fastgate_base::dep_info::parse(&note, build.parent()?)?;
    let known = sources.iter().all(|source| source.is_file());
    let mut sources = sources.iter().filter(|source| !source.starts_with(build));
    known.then(|| sources.all(|source| counts(source)))
}

/// The name under which rustc made the program at `path`, beside its note. Cargo links the program
/// into the folder of the `profile` from there. Its own note there may be missing or old, because
/// only `cargo build` writes one.
fn made_as(path: &Path, profile: &Path) -> Option<PathBuf> {
    let own = file::id_following(path).ok()?;
    let packages = inside(&profile.join("build"));
    let units = packages.iter().flat_map(|package| inside(package));
    // Before Cargo 1.100 every unit was built in one folder.
    let folders = units
        .map(|unit| unit.join("out"))
        .chain([profile.join("deps")]);
    let mut made = folders.flat_map(|folder| inside(&folder));
    made.find(|made| file::id_following(made).is_ok_and(|id| id == own))
}

/// The entries of `folder`, and none when it cannot be read.
fn inside(folder: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use fastgate_base::ignored::CARGO_MARKER;
    use fastgate_workspace::config::FastIgnore;
    use fastgate_workspace::git::Repo;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    /// A checkout with Cargo's folder `target`, whose profiles are `debug` and one of a platform.
    /// Each file of `files` has its text, and is a program when that is so.
    fn checkout(files: &[(&str, &str, bool)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let own = [
            (CARGO_MARKER, "{}", false),
            ("debug/.cargo-lock", "", false),
            ("wasm32-wasip1/release/.cargo-build-lock", "", false),
        ];
        for (name, text, runs) in files.iter().chain(&own) {
            let file = dir.path().join("target").join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, text).unwrap();
            let mode = if *runs { 0o755 } else { 0o644 };
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        }
        dir
    }

    #[test]
    fn cargo_leaves_programs_in_the_folder_of_a_profile_and_nowhere_else() {
        let files = [
            ("debug/app", true, true),
            ("wasm32-wasip1/release/app.wasm", false, true),
            ("debug/libapp.so", false, true),
            ("debug/app.d", false, false),
            ("debug/libapp.rlib", false, false),
            ("debug/build/app/1/out/app", true, false),
            ("debug/deps/app-1", true, false),
            ("tool", true, false),
        ];
        let dir = checkout(&files.map(|(name, runs, _)| (name, "", runs)));
        for (name, _, left) in files {
            let file = dir.path().join("target").join(name);
            assert_eq!(cargo_left(&file), left, "{name}");
        }
        for name in ["target/debug", "target/debug/gone"] {
            assert!(!cargo_left(&dir.path().join(name)), "{name}");
        }
    }

    #[test]
    fn only_programs_in_folders_that_the_rules_leave_out_are_listed_for_the_audit() {
        let programs = [
            ("debug/app", "", true),
            ("wasm32-wasip1/release/app.wasm", "", false),
            ("debug/notes.txt", "", false),
            ("debug/build/app/1/out/app", "", true),
        ];
        let dir = checkout(&programs);
        fastgate_base::test_git::git(dir.path(), &["init", "-q"]);
        fs::write(dir.path().join(".gitignore"), "/target/\n").unwrap();
        let listed = |rules: &str| {
            let rules = [(".fastignore".to_owned(), rules.to_owned())];
            let rules = FastIgnore::parse(rules.into()).unwrap();
            let repo = Repo::open(dir.path()).unwrap();
            let until = Instant::now() + Duration::from_secs(60);
            let index = dir.path().join(".git/index-of-files");
            let files = Files::look(&repo, &index, &rules, until).unwrap();
            let mut found = files.programs_left_out(until).unwrap();
            found.sort();
            let own = |path: PathBuf| path.strip_prefix(files.root()).unwrap().to_owned();
            found.into_iter().map(own).collect::<Vec<_>>()
        };
        let app = PathBuf::from("target/debug/app");
        let wasm = PathBuf::from("target/wasm32-wasip1/release/app.wasm");
        assert_eq!(listed(""), Vec::<PathBuf>::new());
        assert_eq!(listed("/target/\n"), [app.clone(), wasm]);
        assert_eq!(listed("/target/debug/\n"), [app]);
        // The audit enters the folder of a program that is left out alone.
        assert_eq!(listed("/target/debug/app\n"), Vec::<PathBuf>::new());
    }

    /// What `cargo_sources` says of `target/<name>` when the files `held` count.
    fn sources(dir: &Path, name: &str, held: &[&str]) -> Option<bool> {
        let held: Vec<_> = held.iter().map(|name| dir.join(name)).collect();
        cargo_sources(&dir.join("target").join(name), |source| {
            held.iter().any(|held| held == source)
        })
    }

    #[test]
    fn a_program_counts_by_the_sources_that_rustc_noted_where_it_made_it() {
        let note = "app.d: src/main.rs src/more.rs target/debug/build/gen/1/out/made.rs\n";
        for made in ["debug/build/my-app/1/out/my_app", "debug/deps/my_app-1"] {
            let dir = checkout(&[
                (made, "program", true),
                (&format!("{made}.d"), note, false),
                ("debug/build/gen/1/out/made.rs", "", false),
                // Of an earlier `cargo build`. Nobody reads it.
                ("debug/my-app.d", "my-app: src/gone.rs\n", false),
            ]);
            let at = |name: &str| dir.path().join(name);
            fs::hard_link(at("target").join(made), at("target/debug/my-app")).unwrap();
            fs::create_dir(at("src")).unwrap();
            fs::write(at("src/main.rs"), "").unwrap();
            // A source that is not there: the note is of another folder or of another time.
            let all = ["src/main.rs", "src/more.rs"];
            assert_eq!(sources(dir.path(), "debug/my-app", &all), None, "{made}");
            fs::write(at("src/more.rs"), "").unwrap();
            for program in ["debug/my-app", made] {
                assert_eq!(sources(dir.path(), program, &all), Some(true), "{program}");
                assert_eq!(
                    sources(dir.path(), program, &all[..1]),
                    Some(false),
                    "{program}"
                );
            }
        }
    }

    /// `cargo build` in a step opens these of a build that is done.
    #[test]
    fn a_library_for_rustc_and_a_note_count_by_the_same_sources() {
        let dir = checkout(&[
            ("debug/app.d", "app: src/lib.rs\n", false),
            ("debug/build/app/1/out/libapp-1.rlib", "", false),
            (
                "debug/build/app/1/out/app-1.d",
                "app-1.d: src/lib.rs\n",
                false,
            ),
            ("debug/build/app/1/out/libapp-1.so", "", true),
        ]);
        let at = |name: &str| dir.path().join(name);
        let made = "target/debug/build/app/1/out/libapp-1.rlib";
        fs::hard_link(at(made), at("target/debug/libapp.rlib")).unwrap();
        fs::create_dir(at("src")).unwrap();
        fs::write(at("src/lib.rs"), "").unwrap();
        for file in [
            "debug/libapp.rlib",
            "debug/build/app/1/out/libapp-1.rlib",
            "debug/app.d",
        ] {
            assert_eq!(
                sources(dir.path(), file, &["src/lib.rs"]),
                Some(true),
                "{file}"
            );
            assert_eq!(sources(dir.path(), file, &[]), Some(false), "{file}");
        }
        // A test can load this one, and the build of another package leaves an old one in place.
        let shared = "debug/build/app/1/out/libapp-1.so";
        assert_eq!(sources(dir.path(), shared, &["src/lib.rs"]), None);
    }

    #[test]
    fn nothing_is_said_of_a_program_without_a_note() {
        let dir = checkout(&[
            ("debug/copied", "", true),
            ("debug/copied.d", "copied: target/CACHEDIR.TAG\n", false),
            ("debug/deps/silent", "", true),
            ("debug/deps/silent.d", "", false),
        ]);
        fs::write(dir.path().join("target/CACHEDIR.TAG"), "").unwrap();
        for program in ["debug/copied", "debug/deps/silent", "debug/gone"] {
            assert_eq!(sources(dir.path(), program, &[]), None, "{program}");
        }
    }
}
