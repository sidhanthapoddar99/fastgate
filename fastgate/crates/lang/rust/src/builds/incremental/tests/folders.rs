//! The build folders that a project names itself, as the run and its compilers see them.

use super::super::{namespace, redirect, unit};
use crate::builds::tests::{made, other_filesystem, runner};
use crate::builds::{free_choice, placement};
use fastgate_base::path::canonical;
use fastgate_base::ram_builds as said;
use fastgate_run::placement::Placement;
use fastgate_workspace::config::{Run, RunKind, RustBuild};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// A checkout whose Cargo workspace is not at its top, and a RAM cache.
struct Checkout {
    _tree: tempfile::TempDir,
    root: PathBuf,
    ram: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Self {
        let tree = tempfile::tempdir().expect("tree");
        let root = canonical(tree.path()).expect("a real path").join("here");
        let manifest = "[workspace]\nmembers = ['app']\n";
        fs::create_dir_all(root.join("code/app")).expect("workspace");
        fs::write(root.join("code/Cargo.toml"), manifest).expect("manifest");
        let ram = other_filesystem().expect("tmpfs");
        Self {
            _tree: tree,
            root,
            ram,
        }
    }

    /// A run of the workspace with these settings of its build.
    fn run(&self, set: impl FnOnce(&mut RustBuild)) -> Run {
        let mut run = runner();
        let RunKind::Rust(test) = &mut run.kind else {
            unreachable!()
        };
        test.build.manifest = "code/Cargo.toml".into();
        set(&mut test.build);
        // The settings in this account's Cargo home must not decide a test.
        let home = self.root.join("home").to_string_lossy().into_owned();
        run.env.insert("CARGO_HOME".into(), home);
        run
    }

    fn in_folder(&self, folder: &str) -> Run {
        self.run(|build| build.target_dir = Some(folder.into()))
    }

    /// Leaves what a build on the disk leaves in this profile's folder.
    fn built(&self, folder: &str) -> PathBuf {
        let notes = self.root.join(folder).join("incremental");
        fs::create_dir_all(notes.join("app-1/s-1-1-hash")).expect("a disk build");
        notes
    }

    fn placed(&self, run: &Run) -> Placement {
        let ram = Placement::Ram(self.ram.path().to_owned());
        placement(&self.root, run, &ram, &made)
    }

    /// The cache's folder for the run's files in `notes`.
    #[track_caller]
    fn in_ram(&self, run: &Run, notes: &Path) -> PathBuf {
        let Placement::Ram(dir) = self.placed(run) else {
            panic!("{:?}", self.placed(run))
        };
        assert!(namespace::is(&dir, &self.root.join("code"), notes));
        dir
    }

    #[track_caller]
    fn on_disk(&self, run: &Run, why: &str) {
        assert_eq!(self.placed(run), Placement::Disk(why.into()));
    }
}

#[test]
fn a_folder_in_the_checkout_can_use_ram_whoever_of_the_project_names_it() {
    let it = Checkout::new();
    let mut run = it.in_folder("code/target/native");
    // Values of a Cargo profile change what is compiled, and not where its files go.
    run.env
        .insert("CARGO_PROFILE_TEST_DEBUG".into(), "0".into());
    it.on_disk(&run, said::FIRST_BUILD);
    it.in_ram(&run, &it.built("code/target/native/debug"));
    let by_path = it.in_folder(it.root.join("whole").to_str().expect("UTF-8"));
    it.in_ram(&by_path, &it.built("whole/debug"));

    let mut by_variable = it.run(|_| {});
    let variable = ("CARGO_TARGET_DIR".into(), "by-variable".into());
    by_variable.env.extend([variable]);
    it.in_ram(&by_variable, &it.built("by-variable/debug"));

    fs::create_dir(it.root.join(".cargo")).expect("Cargo's settings");
    let settings = "build.target-dir = 'by-file'\n";
    fs::write(it.root.join(".cargo/config.toml"), settings).expect("settings");
    it.in_ram(&it.run(|_| {}), &it.built("by-file/debug"));
    // The option of the call wins over the file.
    it.in_ram(&run, &it.root.join("code/target/native/debug/incremental"));
}

#[test]
fn a_folder_that_lies_or_leads_outside_the_checkout_stays_on_disk() {
    let it = Checkout::new();
    let beside = it.root.with_file_name("beside");
    fs::create_dir_all(beside.join("debug/incremental/app-1")).expect("a folder beside");
    for outside in ["../beside", beside.to_str().expect("UTF-8"), "../none-yet"] {
        it.on_disk(&it.in_folder(outside), said::FOLDER_OUTSIDE);
    }
    symlink(&beside, it.root.join("link")).expect("a link that leaves");
    it.on_disk(&it.in_folder("link"), said::FOLDER_LINK);
    symlink(&beside, it.root.join("code/target")).expect("Cargo's own folder as a link");
    it.on_disk(&it.run(|_| {}), said::FOLDER_LINK);
}

#[test]
fn a_profile_has_its_own_folder_and_another_compiler_has_no_ram() {
    let it = Checkout::new();
    let of = |profile: &str| it.run(|build| build.profile = Some(profile.into()));
    let usual = it.built("code/target/debug");
    for name in ["dev", "test"] {
        it.in_ram(&of(name), &usual);
    }
    it.on_disk(&of("ci"), said::FIRST_BUILD);
    it.in_ram(&of("ci"), &it.built("code/target/ci"));
    it.in_ram(&of("bench"), &it.built("code/target/release"));

    for name in [
        "RUSTC",
        "RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    ] {
        let mut run = of("dev");
        run.env.insert(name.into(), "other".into());
        it.on_disk(&run, said::OWN_COMPILER);
    }
    for name in ["CARGO_BUILD_BUILD_DIR", "CARGO_BUILD_TARGET"] {
        let mut run = it.in_folder("code/target");
        run.env.insert(name.into(), "other".into());
        it.on_disk(&run, said::CARGO_CHOSE);
    }
}

#[test]
fn only_a_folder_that_nobody_names_can_be_a_lane() {
    let it = Checkout::new();
    let why = |run: &Run| free_choice(&it.root, run).map(|_| ()).err();
    // No build has made it yet, as in a new worktree.
    assert_eq!(why(&it.run(|_| {})), None);
    for (folder, said) in [
        ("code/target", said::NAMED_FOLDER),
        ("../beside", said::FOLDER_OUTSIDE),
    ] {
        assert_eq!(why(&it.in_folder(folder)).as_deref(), Some(said));
    }
}

/// The words of a compiler of the crate `app` that keeps its notes in `notes`.
fn words(notes: &Path) -> Vec<OsString> {
    let out = notes.with_file_name("build/app/0123456789abcdef/out");
    let notes = format!("incremental={}", notes.display());
    ["-C", &notes, "-C", "metadata=test"]
        .into_iter()
        .chain(["--crate-name", "app", "--crate-type", "lib"])
        .map(OsString::from)
        .chain(["--out-dir".into(), out.into()])
        .collect()
}

#[test]
fn a_compiler_takes_only_the_folder_that_was_made_for_its_workspace_and_files() {
    let it = Checkout::new();
    let notes = it.built("code/target/native/debug");
    let dir = it.in_ram(&it.in_folder("code/target/native"), &notes);
    unit::record(&dir, "rustc 1.100.1 (20ddd0171 2026-11-25)\n").expect("the version");
    made(&dir.join("app-05k9snb0e2kkw")).expect("the crate's folder");
    let source = |package: &str, notes: &Path| {
        let (package, compiler) = (it.root.join(package), Path::new("rustc"));
        redirect(&dir, &package, compiler, &words(notes), true).map(|session| session.source)
    };
    assert_eq!(source("code/app", &notes).as_ref(), Some(&notes));
    // Cargo gives the path as the project wrote it.
    symlink(it.root.join("code/target/native"), it.root.join("link")).expect("a link");
    let linked = it.root.join("link/debug/incremental");
    assert_eq!(source("code/app", &linked).as_ref(), Some(&notes));

    assert_eq!(source("other/app", &notes), None, "another workspace");
    let usual = it.built("code/target/debug");
    assert_eq!(source("code/app", &usual), None, "another build folder");
}
