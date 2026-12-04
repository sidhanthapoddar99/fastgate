use super::*;
use rustix::fs::{CWD, Mode, mkfifoat};

const LOCK: &str = ".cargo-build-lock";
const PROFILE_LOCK: &str = ".cargo-lock";
const WRITE: &str = "O_RDWR|O_CREAT|O_CLOEXEC, 0666";

struct Target {
    setup: Setup,
    root: PathBuf,
}

impl Target {
    fn new() -> Self {
        let setup = Setup::new();
        let root = setup.home.parent().unwrap().join("target");
        fs::create_dir(&root).unwrap();
        Self { setup, root }
    }

    fn capture(&self, profile: &str) -> CargoBookkeeping {
        self.setup
            .capture()
            .with_filesystem_paths(None, std::slice::from_ref(&self.root))
            .with_build_lock_profile(Some(profile))
    }
}

fn mkdir(path: &Path) -> String {
    format!("1 mkdir(\"{}\", 0777) = 0\n", path.display())
}

#[test]
fn cargo_can_create_and_reopen_its_exact_build_lock() {
    let target = Target::new();
    let proof = target.capture("debug");
    let lock = target.root.join(LOCK);
    fs::write(&lock, "lock").unwrap();
    let events = [open(&lock, &lock, WRITE), open(&lock, &lock, "O_RDONLY")].concat();

    assert_eq!(
        target.setup.finish(&events, None),
        Err(unsupported(REWRITE))
    );
    let log = target.setup.finish(&events, Some(proof)).unwrap();
    assert_eq!(log.questions().len(), 1);
    assert!(log.outputs().is_empty());
}

#[test]
fn cargo_can_create_and_reopen_its_exact_profile_lock() {
    let target = Target::new();
    let profile = target.root.join("debug");
    fs::create_dir(&profile).unwrap();
    let proof = target.capture("debug");
    let lock = profile.join(PROFILE_LOCK);
    fs::write(&lock, "").unwrap();
    let events = [open(&lock, &lock, WRITE), open(&lock, &lock, "O_RDONLY")].concat();

    let log = target.setup.finish(&events, Some(proof)).unwrap();
    assert_eq!(log.questions().len(), 1);
    assert!(log.outputs().is_empty());

    let log = target
        .setup
        .finish(
            &open(&lock, &lock, "O_RDONLY"),
            Some(target.capture("debug")),
        )
        .unwrap();
    assert_eq!(log.questions().len(), 1);
}

#[test]
fn cargo_can_flock_its_exact_cold_build_lock_after_opening_it() {
    let target = Target::new();
    let profile = target.root.join("debug");
    fs::create_dir(&profile).unwrap();
    let proof = target.capture("debug");
    let lock = profile.join(PROFILE_LOCK);
    fs::write(&lock, "").unwrap();
    let recorded_open = open(&lock, &lock, WRITE);
    let recorded_lock = format!("1 flock(4<{}>, LOCK_EX) = 0\n", lock.display());
    let log = target
        .setup
        .finish(
            &format!("{recorded_open}{recorded_lock}"),
            Some(proof.clone()),
        )
        .unwrap();
    assert!(log.questions().iter().all(|call| call.call != "flock"));
    let outside_lineage =
        format!("{recorded_open}1 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n{recorded_lock}");
    assert!(target.setup.finish(&outside_lineage, Some(proof)).is_err());
}

#[test]
fn cargo_can_flock_its_exact_build_and_profile_locks() {
    let target = Target::new();
    let profile = target.root.join("debug");
    fs::create_dir(&profile).unwrap();
    for name in [LOCK, PROFILE_LOCK] {
        let lock = profile.join(name);
        let proof = target.capture("debug");
        fs::write(&lock, "").unwrap();
        let events = format!(
            "{}1 flock(4<{path}>, LOCK_EX|LOCK_NB) = 0\n1 flock(4<{path}>, LOCK_UN) = 0\n",
            open(&lock, &lock, WRITE),
            path = lock.display()
        );
        let log = target.setup.finish(&events, Some(proof)).unwrap();
        assert_eq!(log.questions().len(), 1, "{name}");
        assert!(log.outputs().is_empty(), "{name}");
    }
}

#[test]
fn a_foreign_flock_cannot_be_projected_as_build_lock_bookkeeping() {
    let target = Target::new();
    let lock = target.root.join(LOCK);
    fs::write(&lock, "").unwrap();
    let proof = target.capture("debug");
    let events = format!(
        "{}1 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n1 flock(4<{}>, LOCK_SH) = 0\n",
        open(&lock, &lock, "O_RDONLY"),
        lock.display()
    );
    assert_bookkeeping_refusal(
        target.setup.finish(&events, Some(proof)),
        &["flock at trace byte", "last projected openat at trace byte"],
    );
}

#[test]
fn cargo_can_take_an_fcntl_lock_on_its_exact_build_lock() {
    let target = Target::new();
    let lock = target.root.join(LOCK);
    let proof = target.capture("debug");
    fs::write(&lock, "").unwrap();
    let events = format!(
        "{}1 fcntl(4<{}>, F_SETLKW, {{l_type=F_WRLCK, l_whence=SEEK_SET, l_start=0, l_len=0}}) = 0\n",
        open(&lock, &lock, WRITE),
        lock.display()
    );
    let log = target.setup.finish(&events, Some(proof)).unwrap();
    assert_eq!(log.questions().len(), 1);
}

#[test]
fn cargo_can_create_the_profile_folder_before_opening_the_lock() {
    let target = Target::new();
    let proof = target.capture("verified-ci");
    let profile = target.root.join("verified-ci");
    fs::create_dir(&profile).unwrap();
    let lock = profile.join(LOCK);
    fs::write(&lock, "lock").unwrap();

    let events = [mkdir(&profile), open(&lock, &lock, WRITE)].concat();
    let log = target.setup.finish(&events, Some(proof)).unwrap();
    assert!(log.questions().iter().all(|call| call.path != lock));
}

#[test]
fn lookalike_or_nested_locks_stay_ordinary_questions() {
    let target = Target::new();
    let profile = target.root.join("debug");
    fs::create_dir_all(profile.join("build")).unwrap();
    fs::create_dir(target.root.join("lookalike")).unwrap();
    for path in [
        profile.join(".other-lock"),
        profile.join(".cargo-lock-copy"),
        target.root.join(PROFILE_LOCK),
        profile.join("build").join(PROFILE_LOCK),
        target.root.join("lookalike").join(PROFILE_LOCK),
        profile.join("build").join(LOCK),
        target.root.join("lookalike").join(LOCK),
        target.setup.home.join(LOCK),
    ] {
        fs::write(&path, "input").unwrap();
        let log = target
            .setup
            .finish(
                &open(&path, &path, "O_RDONLY"),
                Some(target.capture("debug")),
            )
            .unwrap();
        assert_eq!(log.questions()[1].path, path);
    }
}

#[test]
fn a_child_that_executes_another_program_cannot_project_a_build_lock() {
    let target = Target::new();
    let lock = target.root.join(LOCK);
    fs::write(&lock, "lock").unwrap();
    let read = open(&lock, &lock, "O_RDONLY").replacen('1', "2", 1);
    let events = format!(
        "1 vfork() = 2\n2 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n{read}2 +++ exited with 0 +++\n",
    );
    let log = target
        .setup
        .finish(&events, Some(target.capture("debug")))
        .unwrap();
    assert_eq!(log.questions().last().unwrap().path, lock);
}

#[test]
fn a_fifo_link_or_shared_inode_is_not_build_lock_bookkeeping() {
    let target = Target::new();
    let lock = target.root.join(LOCK);
    let input = target.setup.home.parent().unwrap().join("input");
    fs::write(&input, "input").unwrap();

    mkfifoat(CWD, &lock, Mode::RUSR | Mode::WUSR).unwrap();
    assert_ordinary(&target, &lock, &lock);
    fs::remove_file(&lock).unwrap();
    symlink(&input, &lock).unwrap();
    assert_ordinary(&target, &lock, &input);
    fs::remove_file(&lock).unwrap();
    fs::hard_link(&input, &lock).unwrap();
    assert_ordinary(&target, &lock, &lock);
}

fn assert_ordinary(target: &Target, path: &Path, kernel: &Path) {
    let log = target
        .setup
        .finish(
            &open(path, kernel, "O_RDONLY"),
            Some(target.capture("debug")),
        )
        .unwrap();
    assert_eq!(log.questions()[1].path, path);
}

#[test]
fn the_build_lock_inode_must_stay_the_one_observed_before_launch() {
    let target = Target::new();
    let lock = target.root.join(LOCK);
    fs::write(&lock, "lock").unwrap();
    let proof = target.capture("debug");
    fs::rename(&lock, target.root.join("old")).unwrap();
    fs::write(&lock, "replacement").unwrap();

    assert_bookkeeping_refusal(
        target
            .setup
            .finish(&open(&lock, &lock, "O_RDONLY"), Some(proof)),
        &[
            &format!("build lock {}", lock.display()),
            "file identity or presence changed without proof",
            "last projected openat at trace byte",
        ],
    );
}

#[test]
fn a_prior_projection_reports_an_alias_mutation_at_the_observed_call() {
    let target = Target::new();
    let profile = target.root.join("debug");
    let alias = target.root.join("alias");
    fs::create_dir(&profile).unwrap();
    symlink(&profile, &alias).unwrap();
    let lock = profile.join(PROFILE_LOCK);
    fs::write(&lock, "").unwrap();
    let proof = target.capture("debug");
    let alias_lock = alias.join(PROFILE_LOCK);
    let parked = alias.join("parked");
    let events = format!(
        "{}1 rename(\"{}\", \"{}\") = 0\n1 rename(\"{}\", \"{}\") = 0\n",
        open(&lock, &lock, "O_RDONLY"),
        alias_lock.display(),
        parked.display(),
        parked.display(),
        alias_lock.display(),
    );
    assert_bookkeeping_refusal(
        target.setup.finish(&events, Some(proof)),
        &[
            &format!("build lock {}", lock.display()),
            &format!(
                "recorded mutation of {} may have replaced it",
                alias_lock.display()
            ),
            "rename at trace byte",
            "last projected openat at trace byte",
        ],
    );
}

#[test]
fn a_temporary_build_lock_swap_through_an_alias_stays_in_the_log() {
    for (relative, name) in [
        ("alias", LOCK),
        ("debug/../debug", LOCK),
        ("alias", PROFILE_LOCK),
        ("debug/../debug", PROFILE_LOCK),
    ] {
        let target = Target::new();
        let profile = target.root.join("debug");
        fs::create_dir(&profile).unwrap();
        symlink(&profile, target.root.join("alias")).unwrap();
        let lock = profile.join(name);
        fs::write(&lock, "lock").unwrap();
        let proof = target.capture("debug");
        let events = temporary_fifo_swap(&target.root.join(relative), &lock);

        assert_eq!(
            target.setup.finish(&events, Some(proof)),
            Err(unsupported(REWRITE)),
            "{relative}/{name}"
        );
    }
}

fn temporary_fifo_swap(alias: &Path, lock: &Path) -> String {
    let alias_lock = alias.join(lock.file_name().unwrap());
    let parked = alias.join("saved-lock");
    fs::rename(&alias_lock, &parked).unwrap();
    mkfifoat(CWD, &alias_lock, Mode::RUSR | Mode::WUSR).unwrap();
    fs::remove_file(&alias_lock).unwrap();
    fs::rename(&parked, &alias_lock).unwrap();

    let alias = alias_lock.display();
    let parked = parked.display();
    let opened = open(lock, lock, WRITE);
    format!(
        "1 rename(\"{alias}\", \"{parked}\") = 0\n\
         1 mknod(\"{alias}\", S_IFIFO|0600) = 0\n\
         {opened}1 unlink(\"{alias}\") = 0\n\
         1 rename(\"{parked}\", \"{alias}\") = 0\n"
    )
}

#[test]
fn a_same_name_mutation_in_the_pinned_target_keeps_the_profile_lock_proof() {
    let target = Target::new();
    let profile = target.root.join("debug");
    fs::create_dir(&profile).unwrap();
    let profile_lock = profile.join(LOCK);
    let root_lock = target.root.join(LOCK);
    fs::write(&profile_lock, "profile lock").unwrap();
    fs::write(&root_lock, "root lock").unwrap();
    let proof = target.capture("debug");
    fs::remove_file(&root_lock).unwrap();

    let events = format!(
        "1 unlink(\"{}\") = 0\n{}",
        root_lock.display(),
        open(&profile_lock, &profile_lock, "O_RDONLY")
    );
    let log = target.setup.finish(&events, Some(proof)).unwrap();
    assert!(log.questions().iter().all(|call| call.path != profile_lock));
}

#[test]
fn a_profile_directory_swap_through_an_alias_stays_in_the_log() {
    let target = Target::new();
    let profile = target.root.join("debug");
    fs::create_dir(&profile).unwrap();
    let lock = profile.join(LOCK);
    fs::write(&lock, "lock").unwrap();
    let alias = target.root.join("alias");
    symlink(&target.root, &alias).unwrap();
    let proof = target.capture("debug");
    let spelling = alias.join("debug");
    let parked = alias.join("saved-profile");
    fs::rename(&spelling, &parked).unwrap();
    fs::create_dir(&spelling).unwrap();
    mkfifoat(CWD, &lock, Mode::RUSR | Mode::WUSR).unwrap();
    fs::remove_file(&lock).unwrap();
    fs::remove_dir(&spelling).unwrap();
    fs::rename(&parked, &spelling).unwrap();

    let spelling = spelling.display();
    let parked = parked.display();
    let opened = open(&lock, &lock, WRITE);
    let events = format!(
        "1 rename(\"{spelling}\", \"{parked}\") = 0\n\
         1 mkdir(\"{spelling}\", 0700) = 0\n\
         {opened}1 rmdir(\"{spelling}\") = 0\n\
         1 rename(\"{parked}\", \"{spelling}\") = 0\n"
    );
    assert_eq!(
        target.setup.finish(&events, Some(proof)),
        Err(unsupported(REWRITE))
    );
}
