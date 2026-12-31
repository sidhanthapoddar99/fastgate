mod checkout;
mod days;

use super::*;
use fastgate_base::test_wait::until;
use std::collections::BTreeSet;
use std::os::unix::fs::symlink;
use std::process::Command;
use std::time::SystemTime;

const TAG_TEXT: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";
const HOUR: u64 = 60 * 60;
/// fastgate's default: two days, the eight newest of a crate stay.
const RULE: Rule = Rule {
    after_days: 2,
    keep: 8,
};

/// A checkout whose build folder holds versions of any age.
struct Fixture {
    root: tempfile::TempDir,
    /// Canonical path of `root` so macOS `/var` -> `/private/var` matches `of_workspace`.
    dir: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("a checkout");
        let dir = fastgate_base::path::canonical(root.path()).expect("canonical checkout");
        let fixture = Self { root, dir };
        fixture.write("Cargo.toml", "[package]\nname = 'fixture'\n");
        fixture.write("target/CACHEDIR.TAG", TAG_TEXT);
        fixture.profile("debug", &CARGO_LOCKS);
        fixture
    }

    fn path(&self, below: &str) -> PathBuf {
        self.dir.join(below)
    }

    fn write(&self, below: &str, text: &str) -> PathBuf {
        let path = self.path(below);
        fs::create_dir_all(path.parent().expect("a folder")).expect("folders");
        fs::write(&path, text).expect("a file");
        path
    }

    fn profile(&self, name: &str, locks: &[&str]) {
        fs::create_dir_all(self.path(&format!("target/{name}/incremental"))).expect("a profile");
        for lock in locks {
            self.write(&format!("target/{name}/{lock}"), "");
        }
    }

    /// The profile of a Clippy unit for another system, which builds in a folder of its own.
    fn own_folder_of_a_clippy_unit(&self) -> &'static str {
        self.write("target/for-aarch64-apple-darwin/CACHEDIR.TAG", TAG_TEXT);
        let profile = "for-aarch64-apple-darwin/aarch64-apple-darwin/debug";
        self.profile(profile, &CARGO_LOCKS);
        profile
    }

    /// A version of `krate` that a build last wrote `hours` ago.
    fn version(&self, profile: &str, krate: &str, number: usize, hours: u64) -> PathBuf {
        let version = format!("target/{profile}/incremental/{krate}-{number:013}");
        self.write(&format!("{version}/s-a-b-c/data.bin"), &"x".repeat(1000));
        self.write(&format!("{version}/s-a-b.lock"), "");
        for below in ["/s-a-b-c", "/s-a-b.lock", ""] {
            aged(&self.path(&format!("{version}{below}")), hours);
        }
        self.path(&version)
    }

    /// Versions 0, 1 and so on of `krate`, each `step` hours older than the one before.
    fn versions(&self, profile: &str, krate: &str, count: usize, step: u64) {
        for number in 0..count {
            self.version(profile, krate, number, number as u64 * step);
        }
    }

    fn folder(&self) -> Folder {
        let mut folders = around(self.root.path());
        assert_eq!(folders.len(), 1, "{folders:?}");
        folders.remove(0)
    }

    fn clean(&self) -> Cleaned {
        self.folder().clean(None, RULE)
    }

    /// The numbers of the versions of `krate` that are there.
    fn there(&self, profile: &str, krate: &str) -> BTreeSet<usize> {
        let dir = self.path(&format!("target/{profile}/incremental"));
        let names = fs::read_dir(dir).expect("versions").flatten();
        let names = names.filter_map(|entry| entry.file_name().into_string().ok());
        names
            .filter_map(|name| name.strip_prefix(krate)?.strip_prefix('-')?.parse().ok())
            .collect()
    }
}

fn aged(path: &Path, hours: u64) {
    let then = SystemTime::now() - Duration::from_secs(hours * HOUR);
    let file = File::open(path).expect("a path");
    file.set_modified(then).expect("a time");
}

#[test]
fn only_versions_that_no_build_wrote_for_two_days_go_and_the_newest_of_each_crate_stay() {
    let fixture = Fixture::new();
    let other = "x86_64-pc-windows-msvc/debug";
    fixture.profile(other, &CARGO_LOCKS);
    let own = fixture.own_folder_of_a_clippy_unit();
    // A day apart, so twelve days. The newest eight stay.
    fixture.versions("debug", "many", 12, 24);
    // Twenty in the last day stay, however many newer ones there are.
    fixture.versions("debug", "fresh", 20, 1);
    fixture.versions("debug", "few", 8, 24 * 30);
    // Another system counts for itself, also in a folder of its own.
    fixture.versions(other, "many", 9, 24);
    fixture.versions(own, "many", 10, 24);
    let size = fixture.folder().size(RULE);
    assert_eq!((size.versions, size.old_versions), (59, 7), "{size:?}");
    assert_eq!((size.bytes, size.old_bytes), (59_000, 7_000));
    let cleaned = fixture.clean();
    assert_eq!((cleaned.versions, cleaned.bytes), (7, 7_000), "{cleaned:?}");
    assert!(!cleaned.busy && !cleaned.unfinished);
    assert_eq!(fixture.there("debug", "many"), (0..8).collect());
    assert_eq!(fixture.there("debug", "fresh").len(), 20);
    assert_eq!(fixture.there("debug", "few").len(), 8);
    assert_eq!(fixture.there(other, "many"), (0..8).collect());
    assert_eq!(fixture.there(own, "many"), (0..8).collect());
    let size = fixture.folder().size(RULE);
    assert_eq!((size.versions, size.old_versions), (52, 0), "{size:?}");
}

#[test]
fn the_rule_sets_the_age_and_how_many_of_a_crate_stay() {
    let fixture = Fixture::new();
    // A day apart, so twelve days.
    fixture.versions("debug", "many", 12, 24);
    let old = |after_days, keep| {
        fixture
            .folder()
            .size(Rule { after_days, keep })
            .old_versions
    };
    assert_eq!(old(2, 8), 4);
    assert_eq!(old(2, 2), 10, "only the age keeps today's and yesterday's");
    assert_eq!(old(5, 2), 7, "five days keeps the five newest");
    assert_eq!(old(1, 1), 11);
    assert_eq!(old(30, 1), 0);
    assert_eq!(old(1, 32), 0);
}

#[test]
fn days_without_any_build_make_nothing_old() {
    let fixture = Fixture::new();
    // Built on one day, then not for a week, and now again.
    for number in 1..20 {
        fixture.version("debug", "app", number, 7 * 24);
    }
    fixture.version("debug", "app", 0, 0);
    assert_eq!(fixture.clean().versions, 0);
    // One more day of builds later they are.
    fixture.version("debug", "other", 0, 25);
    assert_eq!(fixture.clean().versions, 12);
}

#[test]
fn a_folder_that_a_build_holds_is_left_alone_and_comes_first_the_next_time() {
    // Cargo of today holds the first and shares the second, and an older one holds the second.
    for (there, held) in [
        (&CARGO_LOCKS[..], 0),
        (&CARGO_LOCKS[..], 1),
        (&CARGO_LOCKS[1..], 0),
    ] {
        let fixture = Fixture::new();
        for lock in CARGO_LOCKS {
            let _ = fs::remove_file(fixture.path(&format!("target/debug/{lock}")));
        }
        fixture.profile("debug", there);
        fixture.versions("debug", "app", 12, 24);
        let lock = File::open(fixture.path(&format!("target/debug/{}", there[held])));
        let lock = lock.expect("the lock");
        lock.lock_shared().expect("a build");
        let cleaned = fixture.clean();
        assert!(cleaned.busy, "{cleaned:?}");
        assert_eq!(
            (cleaned.versions, fixture.there("debug", "app").len()),
            (0, 12)
        );
        assert!(fixture.folder().due());
        lock.unlock().expect("the end of the build");
        assert_eq!(fixture.clean().versions, 4);
        assert!(!fixture.folder().due());
        aged(&fixture.path("target/.fastgate-old-builds/ended"), 25);
        assert!(fixture.folder().due());
    }
}

#[test]
fn a_folder_that_does_not_look_like_cargos_is_left_alone() {
    let changes: [fn(&Fixture); 5] = [
        |it| fs::remove_file(it.path("target/CACHEDIR.TAG")).expect("the tag"),
        |it| drop(it.write("target/CACHEDIR.TAG", &TAG_TEXT.replace("cargo", "other"))),
        |it| drop(it.write("target/CACHEDIR.TAG", "# created by cargo.\n")),
        |it| {
            for lock in CARGO_LOCKS {
                fs::remove_file(it.path(&format!("target/debug/{lock}"))).expect("a lock");
            }
        },
        |it| {
            let (here, real) = (it.path("target/debug/incremental"), it.path("elsewhere"));
            fs::rename(&here, &real).expect("a move");
            symlink(&real, &here).expect("a link");
        },
    ];
    for (number, change) in changes.iter().enumerate() {
        let fixture = Fixture::new();
        fixture.versions("debug", "app", 12, 24);
        change(&fixture);
        assert_eq!(fixture.clean().versions, 0, "{number}");
        assert_eq!(fixture.folder().size(RULE).old_versions, 0, "{number}");
        assert_eq!(fixture.there("debug", "app").len(), 12, "{number}");
    }
}

#[test]
fn a_folder_that_fastgate_made_for_cargo_needs_no_mark_of_cargos() {
    let fixture = Fixture::new();
    fixture.versions("debug", "app", 12, 24);
    fs::remove_file(fixture.path("target/CACHEDIR.TAG")).expect("the tag");
    assert_eq!(fixture.clean().versions, 0);
    fs::create_dir(fixture.path("target/.fastgate-build-guard")).expect("fastgate's records");
    assert_eq!(fixture.clean().versions, 4);
}

#[test]
fn a_clippy_unit_for_another_system_counts_where_nothing_else_was_built() {
    let fixture = Fixture::new();
    fs::remove_file(fixture.path("target/CACHEDIR.TAG")).expect("the tag");
    fixture.versions("debug", "app", 12, 24);
    let own = fixture.own_folder_of_a_clippy_unit();
    fixture.versions(own, "app", 12, 24);
    assert_eq!(fixture.clean().versions, 4);
    assert_eq!(fixture.there(own, "app"), (0..8).collect());
    assert_eq!(fixture.there("debug", "app").len(), 12, "nobody marked it");
}

#[test]
fn a_linked_target_folder_or_one_outside_the_checkout_is_none_of_ours() {
    let fixture = Fixture::new();
    let outside = tempfile::tempdir().expect("another disk");
    let real = outside.path().join("real");
    fs::rename(fixture.path("target"), &real).expect("a move");
    symlink(&real, fixture.path("target")).expect("a link");
    assert_eq!(around(fixture.root.path()), []);
    fs::remove_file(fixture.path("target")).expect("the link");
    let config = format!("[build]\ntarget-dir = {real:?}\n");
    fixture.write(".cargo/config.toml", &config);
    assert_eq!(around(fixture.root.path()), []);
}

#[test]
fn what_is_not_a_version_stays() {
    let fixture = Fixture::new();
    fixture.versions("debug", "app", 12, 24);
    let odd = ["app", "app-short", "a b-0000000000001", "app-000000000000A"];
    for name in odd {
        let file = format!("target/debug/incremental/{name}/s-a/file");
        fixture.write(&file, "");
        aged(
            &fixture.path(&format!("target/debug/incremental/{name}")),
            999,
        );
    }
    // One of the old versions holds something that no compiler made, and one is a link.
    let mixed = fixture.path("target/debug/incremental/app-0000000000011");
    fixture.write(
        "target/debug/incremental/app-0000000000011/notes.txt",
        "mine",
    );
    aged(&mixed, 999);
    let linked = fixture.path("target/debug/incremental/app-0000000000010");
    fs::rename(&linked, fixture.path("linked")).expect("a move");
    symlink(fixture.path("linked"), &linked).expect("a link");
    assert_eq!(fixture.clean().versions, 2);
    assert!(mixed.join("notes.txt").exists());
    assert!(fixture.path("linked/s-a-b-c/data.bin").exists());
    for name in odd {
        let file = format!("target/debug/incremental/{name}/s-a/file");
        assert!(fixture.path(&file).exists(), "{name}");
    }
}

#[test]
fn a_cleanup_that_runs_out_of_time_leaves_whole_versions_only_and_the_next_one_ends_it() {
    let fixture = Fixture::new();
    fixture.versions("debug", "app", 12, 24);
    // What a cleanup that was stopped had moved aside.
    fixture.write(
        "target/.fastgate-old-builds/1-0/gone-0000000000001/s-a/x",
        "12",
    );
    let size = fixture.folder().size(RULE);
    assert_eq!((size.old_versions, size.old_bytes), (5, 4_002));
    let late = fixture.folder().clean(Some(Instant::now()), RULE);
    assert!(late.unfinished && late.versions == 0, "{late:?}");
    assert!(fixture.folder().due());
    assert_eq!(fixture.there("debug", "app").len(), 12);
    let cleaned = fixture.clean();
    assert_eq!((cleaned.versions, cleaned.bytes), (5, 4_002));
    let left = fs::read_dir(fixture.path("target/.fastgate-old-builds")).expect("aside");
    assert_eq!(left.count(), 1, "only the time of the cleanup");
}

#[test]
fn a_link_in_the_place_of_the_folder_for_removals_is_not_followed() {
    let fixture = Fixture::new();
    fixture.versions("debug", "app", 12, 24);
    let mine = fixture.write("mine/batch/folder/file", "");
    let aside = fixture.path("target/.fastgate-old-builds");
    symlink(fixture.path("mine"), aside).expect("a link");
    assert_eq!(fixture.clean().versions, 0);
    assert!(mine.exists());
    assert_eq!(fixture.there("debug", "app").len(), 12);
}

/// The checkout layout and the incremental cache are part of this test's input.
fn incremental_build(fixture: &Fixture) -> Command {
    let mut cargo = Command::new(std::env::var_os("CARGO").unwrap_or("cargo".into()));
    cargo
        .current_dir(&fixture.dir)
        .args(["build", "--offline"])
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove("CARGO_BUILD_INCREMENTAL")
        .env_remove("CARGO_PROFILE_DEV_INCREMENTAL")
        .env_remove("RUSTC_WRAPPER")
        .env("CARGO_INCREMENTAL", "1");
    cargo
}

fn assert_first_version(fixture: &Fixture) {
    let first = incremental_build(fixture)
        .arg("-v")
        .output()
        .expect("cargo");
    let listing = || {
        ["target", "target/debug", "target/debug/incremental"].map(|name| {
            let files = fs::read_dir(fixture.path(name)).map(|entries| {
                entries
                    .map(|entry| entry.map(|e| e.file_name()))
                    .collect::<Vec<_>>()
            });
            (name, files)
        })
    };
    let folders = around(fixture.root.path());
    assert!(
        first.status.success() && folders.len() == 1,
        "{folders:?}, {first:?}, {:?}",
        listing()
    );
    let made = folders[0].size(RULE);
    assert_eq!(
        (made.versions, made.old_versions),
        (1, 0),
        "{made:?}, {first:?}, {:?}",
        listing()
    );
}

/// Cargo itself makes a folder that the cleanup knows, and a running Cargo keeps it out.
#[test]
fn a_running_cargo_keeps_its_versions_and_builds_nothing_again_after_a_cleanup() {
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.path("target")).expect("the made-up folder");
    fixture.write(
        "Cargo.toml",
        "package = { name = 'app', version = '0.1.0', edition = '2024' }\nworkspace = {}\n",
    );
    fixture.write("src/lib.rs", "pub fn one() -> u8 { 1 }\n");
    assert_first_version(&fixture);
    fixture.versions("debug", "app", 12, 24);

    // A build script that waits for a file keeps Cargo at its build.
    let script = "fn main() { println!(\"cargo::rerun-if-changed=build.rs\");\n\
        std::fs::write(\"started\", \"\").unwrap();\n\
        while !std::path::Path::new(\"go\").exists() { \
        std::thread::sleep(std::time::Duration::from_millis(10)) } }\n";
    fixture.write("build.rs", script);
    let mut build = incremental_build(&fixture).spawn().expect("cargo");
    until("Cargo to build", || fixture.path("started").exists());
    let cleaned = fixture.clean();
    fixture.write("go", "");
    assert!(build.wait().expect("the build").success());
    assert!(cleaned.busy && cleaned.versions == 0, "{cleaned:?}");
    assert!(fixture.clean().versions > 0);
    let again = incremental_build(&fixture)
        .arg("-v")
        .output()
        .expect("cargo");
    let said = String::from_utf8_lossy(&again.stderr);
    assert!(
        again.status.success() && !said.contains("Running"),
        "{said}"
    );
}
