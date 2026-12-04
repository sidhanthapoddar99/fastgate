use super::*;
use crate::{Act, CargoArtifactVersion};

impl Case {
    fn compiler(&self, tail: &str) -> String {
        let rustc = self.setup.program.with_file_name("clippy-driver");
        let out = self.destination.parent().unwrap();
        format!(
            "1 vfork() = 2\n2 execve(\"{}\", [\"clippy-driver\", \"--crate-name\", \"unit\", \"--emit=dep-info,metadata\", \"-C\", \"extra-filename=-deadbeef\", \"--out-dir\", \"{}\"{tail}], 0x0) = 0\n",
            rustc.display(),
            out.display()
        )
    }

    fn probe(&self) -> String {
        let path = self.destination.display();
        let old = sample(&self.destination);
        format!(
            "2 readlink(\"{path}\", 0x0, 64) = -1 EINVAL (Invalid argument)\n2 statx(AT_FDCWD</p>, \"{path}\", AT_STATX_SYNC_AS_STAT, STATX_ALL, {old}) = 0\n"
        )
    }

    fn sidecar(&self) -> String {
        let path = self.destination.display();
        fs::write(&self.destination, b"unit: input.rs\n").unwrap();
        format!(
            "2 openat(AT_FDCWD</p>, \"{path}\", O_CREAT|O_TRUNC|O_WRONLY|O_CLOEXEC, 0666) = 8<{path}>\n2 write(8<{path}>, \"\"..., 15) = 15\n2 close(8<{path}>) = 0\n"
        )
    }

    fn timestamp_by_fd(&self) -> String {
        let path = self.destination.display();
        format!(
            "1 openat(AT_FDCWD</p>, \"{path}\", O_RDONLY|O_CLOEXEC) = 9<{path}>\n1 utimensat(9<{path}>, NULL, NULL, 0) = 0\n1 close(9<{path}>) = 0\n"
        )
    }
}

#[test]
fn the_argv_declared_compilers_exact_sidecar_overwrite_is_witnessed() {
    let run = Case::named("unit-deadbeef.d");
    let events = format!(
        "{}{}{}{}",
        run.compiler(""),
        run.probe(),
        run.sidecar(),
        run.timestamp_by_fd()
    );
    let log = run.trusted_log(&events);
    let [proof] = log.cargo_compiler_overwrites() else {
        panic!("expected the overwritten dep-info witness");
    };
    assert_eq!(proof.path(), run.destination);
    assert_eq!(proof.compiler().program, CargoProgram::ClippyDriver);
    assert_eq!(proof.before(), run.before);
    let after = CargoArtifactVersion::read(&run.target, &run.destination).unwrap();
    assert!(proof.matches_retired(after));
    let calls: Vec<_> = log
        .questions()
        .iter()
        .filter(|question| proof.calls().contains(&(question.order, question.pid)))
        .map(|question| question.call)
        .collect();
    assert_eq!(
        calls,
        ["readlink", "statx", "openat", "openat", "utimensat"]
    );
}

#[test]
fn a_conflicting_or_truncated_compiler_argv_cannot_own_a_sidecar() {
    for tail in [
        ", ...",
        ", \"--out-dir=/other\"",
        ", \"-o\", \"/other\"",
        ", \"--emit=dep-info=/other\"",
    ] {
        let run = Case::named("unit-deadbeef.d");
        let events = format!("{}{}", run.compiler(tail), run.sidecar());
        assert!(run.log(&events).cargo_compiler_overwrites().is_empty());
    }
}

#[test]
fn old_content_or_a_stat_of_a_nonregular_sidecar_refuses() {
    let run = Case::named("unit-deadbeef.d");
    let old_open = open(&run.destination, &run.destination, "O_RDONLY|O_CLOEXEC");
    let writes = run.sidecar();
    let compiler = run.compiler("");
    let log = run.log(&format!("{old_open}{compiler}{writes}"));
    assert!(log.cargo_compiler_overwrites().is_empty());

    let before = run.probe().replace("S_IFREG", "S_IFDIR");
    assert!(
        run.log(&format!("{compiler}{before}{writes}"))
            .cargo_compiler_overwrites()
            .is_empty()
    );
}

#[test]
fn a_new_empty_metadata_inode_with_an_old_kind_probe_is_witnessed() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let events = format!(
        "{}{}{}{}",
        run.compiler(""),
        run.probe(),
        run.output_bytes(false, true, true, b""),
        run.timestamp_by_fd()
    );
    let log = run.trusted_log(&events);
    let [proof] = log.cargo_output_replacements() else {
        panic!("expected the empty compiler metadata witness");
    };
    assert!(proof.write().is_none());
    assert_ne!(proof.after(), run.before);
    let after = CargoArtifactVersion::read(&run.target, &run.destination).unwrap();
    assert!(proof.matches_retired_version(after));
    assert!(log.questions().iter().any(|question| {
        question.act == Act::ReadLink && proof.calls().contains(&(question.order, question.pid))
    }));
}

#[test]
fn an_empty_rename_without_argv_or_a_timestamp_by_name_refuses() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let events = format!(
        "{}{}",
        run.writer("clippy-driver"),
        run.output_bytes(false, true, true, b"")
    );
    assert!(
        run.trusted_log(&events)
            .cargo_output_replacements()
            .is_empty()
    );

    let run = Case::named("libunit-deadbeef.rmeta");
    let path = run.destination.display();
    let by_name = format!("1 utimensat(AT_FDCWD</p>, \"{path}\", NULL, 0) = 0\n");
    let events = format!(
        "{}{}{by_name}",
        run.compiler(""),
        run.output_bytes(false, true, true, b"")
    );
    assert!(
        run.trusted_log(&events)
            .cargo_output_replacements()
            .is_empty()
    );
}

#[test]
fn a_later_sidecar_write_cannot_relabel_the_bytes_already_opened_for_reading() {
    let run = Case::named("unit-deadbeef.d");
    let path = run.destination.display();
    let first = run.sidecar();
    let first = first.split_once("2 close").unwrap().0;
    let read = open(&run.destination, &run.destination, "O_RDONLY|O_CLOEXEC");
    let late = format!("2 write(8<{path}>, \"\"..., 1) = 1\n");
    let events = format!("{}{first}{read}{late}", run.compiler(""));
    assert!(run.log(&events).cargo_compiler_overwrites().is_empty());
}

#[test]
fn an_untraced_time_change_after_the_last_final_stat_refuses() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let replacement = run.output_bytes(false, true, true, b"");
    let current = sample(&run.destination);
    let path = run.destination.display();
    let stat = format!(
        "1 statx(AT_FDCWD</p>, \"{path}\", AT_STATX_SYNC_AS_STAT, STATX_ALL, {current}) = 0\n"
    );
    let events = format!(
        "{}{replacement}{}{stat}",
        run.compiler(""),
        run.timestamp_by_fd()
    );
    assert_eq!(
        run.trusted_log(&events).cargo_output_replacements().len(),
        1
    );

    fs::File::open(&run.destination)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
        .unwrap();
    assert!(
        run.trusted_log(&events)
            .cargo_output_replacements()
            .is_empty()
    );
}

#[test]
fn a_same_size_rewrite_cannot_hide_behind_cargos_fd_retime() {
    for sampled in [false, true] {
        let run = Case::named("libunit-deadbeef.rmeta");
        let replacement = run.output(true, true, true);
        let produced = CargoArtifactVersion::read(&run.target, &run.destination).unwrap();

        // The later retime overwrites the changed mtime and ctime, as in the Cargo trace.
        fs::write(&run.destination, b"bad bytes").unwrap();
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(42);
        fs::File::open(&run.destination)
            .unwrap()
            .set_times(fs::FileTimes::new().set_accessed(time).set_modified(time))
            .unwrap();
        assert_eq!(fs::metadata(&run.destination).unwrap().len(), 9);
        let after = CargoFingerprintIdentity::read(&run.target, &run.destination).unwrap();
        assert_eq!(after, produced.identity());

        let retime = run.timestamp_by_fd().replace(
            ", NULL, NULL, 0)",
            ", NULL, [{tv_sec=42, tv_nsec=0}, {tv_sec=42, tv_nsec=0}], 0)",
        );
        let mut events = format!("{}{replacement}{retime}", run.compiler(""));
        if sampled {
            let path = run.destination.display();
            let current = sample(&run.destination);
            events.push_str(&format!(
                "1 statx(AT_FDCWD</p>, \"{path}\", AT_STATX_SYNC_AS_STAT, STATX_ALL, {current}) = 0\n"
            ));
        }
        assert!(run.log(&events).cargo_output_replacements().is_empty());
    }
}

#[test]
fn an_untrusted_empty_retimed_output_has_no_witness() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let events = format!(
        "{}{}{}",
        run.compiler(""),
        run.output_bytes(false, true, true, b""),
        run.timestamp_by_fd()
    );
    assert!(run.log(&events).cargo_output_replacements().is_empty());
}

#[test]
fn a_nonempty_retimed_output_requires_the_authenticated_target() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let replacement = run.output(true, true, true);
    let events = format!("{}{replacement}{}", run.compiler(""), run.timestamp_by_fd());
    assert!(run.log(&events).cargo_output_replacements().is_empty());
    let log = run.trusted_log(&events);
    let [proof] = log.cargo_output_replacements() else {
        panic!("authenticated target should prove the retimed compiler output");
    };
    assert!(proof.write().is_some());
    let after = CargoArtifactVersion::read(&run.target, &run.destination).unwrap();
    assert!(proof.matches_retired_version(after));
}

#[test]
fn a_positive_read_of_an_empty_retimed_output_refuses_even_in_the_authenticated_target() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let replacement = run.output_bytes(false, true, true, b"");
    let path = run.destination.display();
    let timestamp = run.timestamp_by_fd();
    let timestamp = timestamp
        .strip_suffix(&format!("1 close(9<{path}>) = 0\n"))
        .unwrap();
    let events = format!(
        "{}{replacement}{timestamp}1 read(9<{path}>, \"\"..., 1) = 1\n",
        run.compiler("")
    );
    assert!(
        run.trusted_log(&events)
            .cargo_output_replacements()
            .is_empty()
    );
}

#[test]
fn a_successful_readlink_of_the_old_output_refuses_the_replacement() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let path = run.destination.display();
    let probe = format!("2 readlink(\"{path}\", \"other\", 32) = 5\n");
    let events = format!(
        "{}{probe}{}{}",
        run.compiler(""),
        run.output(true, true, true),
        run.timestamp_by_fd()
    );
    let log = run.trusted_log(&events);
    assert!(
        log.questions()
            .iter()
            .any(|question| question.act == Act::ReadLink && question.outcome.is_ok())
    );
    assert!(log.cargo_output_replacements().is_empty());
}

#[test]
fn a_foreign_compiler_cannot_retime_the_output_through_its_own_descriptor() {
    let run = Case::named("libunit-deadbeef.rmeta");
    let replacement = run.output(true, true, true);
    let timestamp = run
        .timestamp_by_fd()
        .lines()
        .map(|call| call.replacen("1 ", "2 ", 1))
        .collect::<Vec<_>>()
        .join("\n");
    let events = format!("{}{replacement}{timestamp}\n", run.compiler(""));
    let log = run.trusted_log(&events);
    assert!(
        log.questions()
            .iter()
            .any(|question| question.call == "utimensat" && question.pid == 2)
    );
    assert!(log.cargo_output_replacements().is_empty());
}
