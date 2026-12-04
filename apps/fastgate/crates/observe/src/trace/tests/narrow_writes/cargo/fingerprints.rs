use super::*;
use crate::{
    CargoArtifactVersion, CargoFingerprintIdentity, CargoFingerprintReplacement, CargoProgram,
};
use std::collections::BTreeMap;

mod invoked_timestamp;
mod overwrite;

struct Case {
    setup: Setup,
    target: PathBuf,
    path: PathBuf,
    before: CargoFingerprintIdentity,
    created: ColdCargoMount,
}

impl Case {
    fn new() -> Self {
        Self::named("dep-lib-a")
    }

    fn named(name: &str) -> Self {
        Self::named_in(name, "debug/build/a/0123456789abcdef/fingerprint")
    }

    fn named_in(name: &str, relative: &str) -> Self {
        let mut setup = Setup::new();
        setup.program = setup.home.parent().unwrap().join("cargo");
        for image in [
            "cargo",
            "cargo-clippy",
            "clippy-driver",
            "rustc",
            "build-script",
        ] {
            fs::write(setup.program.with_file_name(image), b"\x7fELF").unwrap();
        }
        let created = make_target(&setup);
        let target = created.target().to_owned();
        let dir = target.join(relative);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, b"old bytes").unwrap();
        let before = CargoFingerprintIdentity::read(&target, &path).unwrap();
        Self {
            setup,
            target,
            path,
            before,
            created,
        }
    }

    fn read(&self, actor: u32) -> String {
        open(&self.path, &self.path, "O_RDONLY|O_CLOEXEC").replacen('1', &actor.to_string(), 1)
    }

    fn replace(&self) -> String {
        open(
            &self.path,
            &self.path,
            "O_WRONLY|O_CREAT|O_TRUNC|O_CLOEXEC, 0666",
        )
        .replace(" = 4<", " = 5<")
    }

    fn write(&self) -> String {
        write(1, 5, &self.path)
    }

    fn log(&self, calls: &str) -> QuestionLog {
        self.record(calls, false)
    }

    fn trusted_log(&self, calls: &str) -> QuestionLog {
        self.record(calls, true)
    }

    fn record(&self, calls: &str, trusted: bool) -> QuestionLog {
        let mut proof = self
            .setup
            .capture()
            .with_filesystem_paths(None, std::slice::from_ref(&self.target))
            .with_fingerprint_before(BTreeMap::from([(self.path.clone(), self.before)]));
        if trusted {
            proof = proof
                .with_trusted_cargo_target(self.target.clone(), self.created.creation_identity());
        }
        let trace = format!(
            "{}{calls}1 +++ exited with 0 +++\n",
            self.setup.initial_exec()
        );
        decode_narrow(
            Cursor::new(trace),
            Path::new("/p"),
            "/p".into(),
            vec![self.target.clone()],
            None,
            Some(proof),
        )
        .into_questions(Some(0))
        .unwrap()
    }
}

fn write(actor: u32, fd: i32, path: &Path) -> String {
    format!("{actor} write({fd}<{}>, \"\"..., 3) = 3\n", path.display())
}

const SHARED: &str = "1 clone(child_stack=NULL, flags=CLONE_FILES|CLONE_THREAD|CLONE_VM) = 2\n";
const EXIT: &str = "2 +++ exited with 0 +++\n";

#[test]
fn a_fingerprint_read_and_truncate_write_keeps_the_original_open_questions() {
    let run = Case::new();
    let log = run.log(&format!("{}{}{}", run.read(1), run.replace(), run.write()));
    assert_eq!(
        log.questions()
            .iter()
            .filter(|q| q.act == Act::Open)
            .count(),
        2
    );
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected verified fingerprint replacement");
    };
    assert_eq!(proof.path(), run.path);
    assert_eq!(proof.old_reads(), &[(log.questions()[1].order, 1)]);
    assert_eq!(
        proof.replacement(),
        CargoFingerprintReplacement::Truncate {
            open: (log.questions()[2].order, 1),
        }
    );
}

#[test]
fn an_in_place_rewrite_after_observation_refuses_the_retired_version() {
    let run = Case::new();
    fs::write(&run.path, b"new bytes").unwrap();
    let log = run.log(&format!("{}{}{}", run.read(1), run.replace(), run.write()));
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected the retired fingerprint witness");
    };

    let retired = CargoArtifactVersion::read(&run.target, &run.path).unwrap();
    assert!(proof.matches_retired(retired));
    fs::write(&run.path, b"bad bytes").unwrap();
    fs::File::open(&run.path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
        .unwrap();
    let current = CargoArtifactVersion::read(&run.target, &run.path).unwrap();
    assert_eq!(
        current.identity(),
        retired.identity(),
        "the replacement kept its inode"
    );
    assert!(
        !proof.matches_retired(current),
        "do not accept the later version"
    );
}

#[test]
fn cargo_can_timestamp_the_reopened_replacement() {
    let run = Case::new();
    let path = run.path.display();
    let timestamp = format!("1 utimensat(4<{path}>, NULL, NULL, 0) = 0\n");
    let read = run.read(1);
    let truncate = run.replace();
    let write = run.write();
    let log = run.trusted_log(&format!("{read}{truncate}{write}{read}{timestamp}"));
    assert_eq!(log.cargo_fingerprints().len(), 1);
    let early = run.trusted_log(&format!("{read}{timestamp}{truncate}{write}"));
    assert!(early.cargo_fingerprints().is_empty());
    let by_name = format!("1 utimensat(AT_FDCWD</p>, \"{path}\", NULL, 0) = 0\n");
    let changed = run.trusted_log(&format!("{read}{truncate}{write}{read}{by_name}"));
    assert!(changed.cargo_fingerprints().is_empty());
}

#[test]
fn a_truncate_without_a_positive_write_cannot_prove_replacement() {
    let run = Case::new();
    let log = run.log(&format!("{}{}", run.read(1), run.replace()));
    assert!(log.cargo_fingerprints().is_empty());
}

#[test]
fn only_the_exact_cargo_program_may_read_the_old_fingerprint() {
    let run = Case::new();
    for (image, role) in [
        ("rustc", Some(CargoProgram::Rustc)),
        ("clippy-driver", Some(CargoProgram::ClippyDriver)),
        ("cargo-clippy", Some(CargoProgram::CargoClippy)),
        ("build-script", None),
    ] {
        let program = run.setup.program.with_file_name(image);
        let spawn = format!(
            "1 vfork() = 2\n2 execve(\"{}\", [\"{image}\"], 0x0) = 0\n",
            program.display(),
        );
        let log = run.log(&format!(
            "{spawn}{}{EXIT}{}{}{}",
            run.read(2),
            run.read(1),
            run.replace(),
            run.write(),
        ));
        assert!(log.cargo_fingerprints().is_empty(), "{image}");
        let call = log.cargo_program_calls().iter().find(|call| {
            log.questions()
                .iter()
                .any(|q| q.order == call.order && q.pid == 2 && q.act == Act::Open)
        });
        assert_eq!(call.map(|call| call.program), role);
        if let Some(call) = call {
            assert_eq!(call.exec_pid, 2);
            assert!(call.exec_order < call.order);
        }
    }
}

#[test]
fn a_successful_exec_of_the_old_fingerprint_refuses_the_rewrite() {
    use std::os::unix::fs::PermissionsExt;

    let run = Case::new();
    fs::write(&run.path, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&run.path, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = run.target.join("alternate");
    symlink(run.path.parent().unwrap(), &alias).unwrap();
    let same_name = alias.join(run.path.file_name().unwrap());
    for executable in [&run.path, &same_name] {
        let child = format!(
            "1 vfork() = 2\n2 execve(\"{}\", [\"old\"], 0x0) = 0\n{EXIT}",
            executable.display()
        );
        let log = run.log(&format!(
            "{child}{}{}{}",
            run.read(1),
            run.replace(),
            run.write(),
        ));
        assert!(
            log.questions()
                .iter()
                .any(|question| { question.act == Act::Exec && question.pid == 2 })
        );
        assert!(log.cargo_fingerprints().is_empty(), "{executable:?}");
    }
}

#[test]
fn own_opens_on_shared_tables_survive_but_inherited_writes_do_not() {
    let run = Case::new();
    let replace = run.replace().replacen('1', "2", 1);
    let write = write(2, 5, &run.path);
    let log = run.log(&format!("{}{SHARED}{replace}{write}{EXIT}", run.read(1)));
    assert_eq!(log.cargo_fingerprints().len(), 1);
    let inherited = log
        .cargo_program_calls()
        .iter()
        .find(|call| call.pid == 2)
        .unwrap();
    assert_eq!(inherited.program, CargoProgram::Cargo);
    assert_eq!(inherited.exec_pid, 1);

    let log = run.log(&format!(
        "{}{}{SHARED}{write}{EXIT}",
        run.read(1),
        run.replace(),
    ));
    assert!(log.cargo_fingerprints().is_empty());
}

#[test]
fn an_alias_and_a_racing_descriptor_replacement_refuse_the_rewrite() {
    let run = Case::new();
    let alias = open(Path::new("/p/alias"), &run.path, "O_RDONLY|O_CLOEXEC");
    assert!(
        run.log(&format!(
            "{}{alias}{}{}",
            run.read(1),
            run.replace(),
            run.write(),
        ))
        .cargo_fingerprints()
        .is_empty()
    );

    let path = run.path.display();
    let race = format!(
        "1 write(5<{path}>, \"\"..., 3 <unfinished ...>\n2 dup2(6</p/another>, 5<{path}>) = 5</p/another>\n1 <... write resumed>) = 3\n"
    );
    let log = run.log(&format!(
        "{}{SHARED}{}{race}{EXIT}",
        run.read(1),
        run.replace()
    ));
    assert!(log.cargo_fingerprints().is_empty());
}

#[test]
fn a_rename_must_use_the_exact_regular_file_cargo_created_and_wrote() {
    let run = Case::new();
    let source = run.path.with_file_name("new-dep");
    fs::write(&source, b"new bytes").unwrap();
    fs::rename(&source, &run.path).unwrap();
    let create =
        open(&source, &source, "O_WRONLY|O_CLOEXEC|O_CREAT|O_EXCL, 0666").replace(" = 4<", " = 5<");
    let write = write(1, 5, &source);
    let rename = format!(
        "1 rename(\"{}\", \"{}\") = 0\n",
        source.display(),
        run.path.display()
    );
    let first = run.read(1);
    let log = run.log(&format!("{first}{create}{write}{rename}{}", run.read(1)));
    let [proof] = log.cargo_fingerprints() else {
        panic!("expected a verified rename");
    };
    assert!(matches!(
        proof.replacement(),
        CargoFingerprintReplacement::Rename { .. }
    ));
    assert_ne!(proof.before(), proof.after());
    assert_eq!(proof.old_reads().len(), 1);
    assert_eq!(proof.new_reads().len(), 1);
    let without_write = run.log(&format!("{first}{create}{rename}"));
    assert!(without_write.cargo_fingerprints().is_empty());
    let unknown_source = run.log(&format!("{first}{rename}"));
    assert!(unknown_source.cargo_fingerprints().is_empty());
}

#[test]
fn two_truncates_require_a_positive_write_in_the_final_epoch() {
    let run = Case::new();
    let read = run.read(1);
    let truncate = run.replace();
    let write = run.write();
    let no_final_write = run.log(&format!("{read}{truncate}{write}{truncate}"));
    assert!(no_final_write.cargo_fingerprints().is_empty());
    let log = run.log(&format!("{read}{truncate}{write}{truncate}{write}"));
    assert_eq!(log.cargo_fingerprints()[0].truncating_opens().len(), 2);
}

#[test]
fn a_source_write_still_in_flight_during_a_rename_refuses() {
    let run = Case::new();
    let source = run.path.with_file_name("new-dep");
    fs::write(&source, b"new bytes").unwrap();
    fs::rename(&source, &run.path).unwrap();
    let create =
        open(&source, &source, "O_WRONLY|O_CLOEXEC|O_CREAT|O_EXCL, 0666").replace(" = 4<", " = 5<");
    let first_write = write(1, 5, &source);
    let source = source.display();
    let destination = run.path.display();
    let calls = format!(
        "{}{SHARED}{create}{first_write}1 write(5<{source}>, \"\"..., 3 <unfinished ...>\n2 rename(\"{source}\", \"{destination}\") = 0\n1 <... write resumed>) = 3\n{EXIT}",
        run.read(1),
    );
    assert!(run.log(&calls).cargo_fingerprints().is_empty());
}

#[test]
fn a_hard_link_of_an_unverified_symlink_target_refuses_old_input_attribution() {
    let run = Case::new();
    let alias = run.setup.home.parent().unwrap().join("alias");
    let backup = alias.with_file_name("backup");
    let add_alias = format!(
        "1 symlink(\"{}\", \"{}\") = 0\n1 linkat(AT_FDCWD</p>, \"{}\", AT_FDCWD</p>, \"{}\", AT_SYMLINK_FOLLOW) = 0\n",
        run.path.display(),
        alias.display(),
        alias.display(),
        backup.display(),
    );
    let remove = format!("1 unlink(\"{}\") = 0\n", backup.display());
    let other = "1 vfork() = 2\n2 execve(\"/bin/sh\", [\"sh\"], 0x0) = 0\n";
    let read = open(&backup, &backup, "O_RDONLY|O_CLOEXEC").replacen('1', "2", 1);
    let calls = format!(
        "{}{add_alias}{other}{read}{EXIT}{remove}{}{}",
        run.read(1),
        run.replace(),
        run.write(),
    );
    assert!(run.log(&calls).cargo_fingerprints().is_empty());
}

#[test]
fn an_untrusted_retimed_dependency_fingerprint_has_no_witness() {
    let run = Case::new();
    let path = run.path.display();
    let read = run.read(1);
    let events = format!(
        "{read}{}{read}1 utimensat(4<{path}>, NULL, NULL, 0) = 0\n",
        format_args!("{}{}", run.replace(), run.write())
    );
    assert!(run.log(&events).cargo_fingerprints().is_empty());
}
