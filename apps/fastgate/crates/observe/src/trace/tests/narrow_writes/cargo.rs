use super::*;
use crate::cargo::NAMES;
use crate::{CargoBookkeeping, ColdCargoMount};
use std::fs;
use std::os::unix::fs::symlink;

mod advisory;
mod build_lock;
mod compiler_outputs;
mod filesystem;
mod fingerprints;
mod home_witness;
mod lifecycle;
mod lineage;
mod scripts;

struct Setup {
    _directory: tempfile::TempDir,
    home: PathBuf,
    program: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join(".cargo");
        fs::create_dir(&home).unwrap();
        for name in NAMES {
            fs::write(home.join(name), "bookkeeping").unwrap();
        }
        Self {
            _directory: directory,
            home,
            program: std::env::current_exe().unwrap(),
        }
    }

    fn capture(&self) -> CargoBookkeeping {
        CargoBookkeeping::capture(self.home.clone(), self.program.clone()).unwrap()
    }

    fn initial_exec(&self) -> String {
        format!(
            "1 execve(\"{}\", [\"cargo\"], 0x0) = 0\n",
            self.program.display()
        )
    }

    fn finish(
        &self,
        events: &str,
        proof: Option<CargoBookkeeping>,
    ) -> Result<QuestionLog, Unkeyable> {
        let stream = format!("{}{events}1 +++ exited with 0 +++\n", self.initial_exec());
        decode_narrow(
            Cursor::new(stream),
            Path::new("/p"),
            "/p".into(),
            vec![],
            None,
            proof,
        )
        .into_questions(Some(0))
    }
}

fn make_target(setup: &Setup) -> ColdCargoMount {
    use std::os::unix::fs::DirBuilderExt;

    let lint = setup.home.parent().unwrap().join("lint");
    fs::DirBuilder::new().mode(0o700).create(&lint).unwrap();
    ColdCargoMount::create(&lint.join("target"), "debug").unwrap()
}

fn open(path: &Path, kernel: &Path, flags: &str) -> String {
    format!(
        "1 openat(AT_FDCWD</p>, \"{}\", {flags}) = 4<{}>\n",
        path.display(),
        kernel.display(),
    )
}

#[test]
fn only_the_six_direct_cargo_bookkeeping_files_are_projected() {
    let setup = Setup::new();
    let proof = setup.capture();
    for name in NAMES {
        let path = setup.home.join(name);
        let events = [
            open(&path, &path, "O_RDWR|O_CREAT|O_CLOEXEC, 0644"),
            open(&path, &path, "O_RDONLY|O_CLOEXEC"),
            format!(
                "1 stat(\"{}\", {{st_mode=S_IFREG|0644}}) = 0\n",
                path.display()
            ),
        ]
        .concat();
        assert_eq!(setup.finish(&events, None), Err(unsupported(REWRITE)));
        let log = setup.finish(&events, Some(proof.clone())).unwrap();
        assert_eq!(log.questions().len(), 1, "{name}");
        assert!(log.outputs().is_empty(), "{name}");
    }
    for path in [
        setup.home.parent().unwrap().join(".package-cache"),
        setup.home.join("registry/.package-cache"),
        setup.home.join("registry/source"),
        setup.home.join(".global-cache-copy"),
    ] {
        let events = open(&path, &path, "O_RDWR|O_CREAT|O_CLOEXEC, 0644");
        assert_eq!(
            setup.finish(&events, Some(proof.clone())),
            Err(unsupported(REWRITE))
        );
    }
}

#[test]
fn cargo_package_flocks_keep_only_verified_lock_bookkeeping() {
    let setup = Setup::new();
    for (name, projected) in [
        (".package-cache", true),
        (".package-cache-mutate", true),
        (".global-cache", false),
    ] {
        let path = setup.home.join(name);
        let read = open(&path, &path, "O_RDONLY|O_CLOEXEC");
        let lock = format!("1 flock(4<{}>, LOCK_SH) = 0\n", path.display());
        let events = format!("{read}{lock}");
        let log = setup.finish(&events, Some(setup.capture())).unwrap();
        assert_eq!(
            log.questions().iter().all(|q| q.call != "flock"),
            projected,
            "{name}"
        );
    }
    let path = setup.home.join(".package-cache");
    let other = Path::new("/usr/bin/sh");
    let events = format!(
        "1 execve(\"{}\", [\"sh\"], 0x0) = 0\n1 flock(4<{}>, LOCK_SH) = 0\n",
        other.display(),
        path.display()
    );
    let log = setup.finish(&events, Some(setup.capture())).unwrap();
    assert!(log.questions().iter().any(|q| q.call == "flock"));
}

#[test]
fn cargo_fcntl_locks_stay_as_authenticated_descriptor_questions() {
    let setup = Setup::new();
    let path = setup.home.parent().unwrap().join("Cargo.lock");
    let events = format!(
        "1 fcntl(4<{path}>, F_SETLKW, {{l_type=F_RDLCK, l_whence=SEEK_SET, l_start=0, l_len=0}}) = 0\n",
        path = path.display()
    );
    let log = setup.finish(&events, Some(setup.capture())).unwrap();
    let call = &log.questions()[1];
    assert_eq!(call.base.directory(), path);
    assert!(call.is_advisory_lock());
    assert!(log.verified_cargo_call(call.order, call.pid));
}

#[test]
fn cargo_threads_share_the_rule_but_a_child_exec_does_not() {
    let setup = Setup::new();
    let path = setup.home.join(".package-cache");
    let lock = open(&path, &path, "O_RDWR|O_CLOEXEC").replacen('1', "2", 1);
    let thread = "1 clone(child_stack=NULL, flags=CLONE_THREAD|CLONE_VM|CLONE_SIGHAND) = 2\n";
    let exit = "2 +++ exited with 0 +++\n";
    assert!(
        setup
            .finish(&format!("{thread}{lock}{exit}"), Some(setup.capture()))
            .is_ok()
    );
    let other = "2 execve(\"/usr/bin/sh\", [\"sh\"], 0x0) = 0\n";
    assert_eq!(
        setup.finish(
            &format!("{thread}{other}{lock}{exit}"),
            Some(setup.capture())
        ),
        Err(unsupported(REWRITE))
    );
    let back = format!(
        "2 execve(\"{}\", [\"cargo\"], 0x0) = 0\n",
        setup.program.display()
    );
    assert_eq!(
        setup.finish(
            &format!("{thread}{other}{back}{lock}{exit}"),
            Some(setup.capture())
        ),
        Err(unsupported(REWRITE)),
    );
}

#[test]
fn the_pinned_clippy_dispatch_can_start_cargo_again() {
    let mut setup = Setup::new();
    setup.program = setup.home.parent().unwrap().join("cargo");
    let clippy = setup.program.with_file_name("cargo-clippy");
    for path in [&setup.program, &clippy] {
        fs::write(path, b"\x7fELF").unwrap();
    }
    let lock = setup.home.join(".package-cache");
    let open = open(&lock, &lock, "O_RDWR|O_CLOEXEC").replacen('1', "2", 1);
    let events = format!(
        "1 execve(\"{}\", [\"cargo-clippy\"], 0x0) = 0\n\
         1 vfork() = 2\n\
         2 execve(\"{}\", [\"cargo\", \"check\"], 0x0) = 0\n\
         {open}2 +++ exited with 0 +++\n",
        clippy.display(),
        setup.program.display(),
    );
    assert!(setup.finish(&events, Some(setup.capture())).is_ok());
}

#[test]
fn cargo_home_and_its_files_must_stay_direct_regular_names() {
    let setup = Setup::new();
    let proof = setup.capture();
    let lock = setup.home.join(".package-cache");
    let elsewhere = setup.home.parent().unwrap().join("outside");
    fs::write(&elsewhere, "input").unwrap();
    let aliased = open(&lock, &elsewhere, "O_RDWR|O_CLOEXEC");
    assert_eq!(
        setup.finish(&aliased, Some(proof.clone())),
        Err(unsupported(REWRITE))
    );
    fs::remove_file(&lock).unwrap();
    fs::hard_link(&elsewhere, &lock).unwrap();
    assert!(CargoBookkeeping::capture(setup.home.clone(), setup.program.clone()).is_err());
    assert_bookkeeping_refusal(
        setup.finish(&open(&lock, &lock, "O_RDWR|O_CLOEXEC"), Some(proof)),
        &[
            &format!("Cargo-home file {}", lock.display()),
            "expected a regular file with one link",
            "last observed openat at trace byte",
        ],
    );
    let link = setup.home.parent().unwrap().join("link");
    symlink(setup.home.parent().unwrap(), &link).unwrap();
    assert!(CargoBookkeeping::capture(link.join(".cargo"), setup.program).is_err());
}

fn assert_bookkeeping_refusal(result: Result<QuestionLog, Unkeyable>, expected: &[&str]) {
    let Err(Unkeyable::UnsupportedOperation(why)) = result else {
        panic!("expected a Cargo bookkeeping refusal, got {result:?}");
    };
    assert!(why.starts_with("Cargo bookkeeping identity could not be verified:"));
    for text in expected {
        assert!(why.contains(text), "{why:?} is missing {text:?}");
    }
}

#[test]
fn cargo_home_sidecar_refusal_names_its_retired_kind_and_create_flags() {
    let setup = Setup::new();
    let file = setup.home.join(".global-cache-wal");
    fs::remove_file(&file).unwrap();
    let proof = setup.capture();
    rustix::fs::mkfifoat(rustix::fs::CWD, &file, rustix::fs::Mode::RUSR).unwrap();
    let create = open(&file, &file, "O_RDWR|O_CREAT|O_CLOEXEC, 0666");
    let events = format!("{create}{}", open(&file, &file, "O_RDONLY"));
    let at_create = setup.initial_exec().len() + create.len();
    let at_read = setup.initial_exec().len() + events.len();
    assert_bookkeeping_refusal(
        setup.finish(&events, Some(proof)),
        &[
            &format!("Cargo-home file {}", file.display()),
            "could not inspect it at retirement: expected a regular file with one link",
            &format!("last observed openat at trace byte {at_read} (pid 1, O_RDONLY)"),
            &format!(
                "last observed mutation openat at trace byte {at_create} (pid 1, O_RDWR|O_CREAT|O_CLOEXEC)"
            ),
        ],
    );
}
