use super::*;
use crate::{Act, CargoFingerprintIdentity, CargoProgram};
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use std::collections::BTreeMap;

mod rule18d;

struct Case {
    setup: Setup,
    target: PathBuf,
    dir: PathBuf,
    source: PathBuf,
    destination: PathBuf,
    before: CargoFingerprintIdentity,
    created: ColdCargoMount,
}

impl Case {
    fn new() -> Self {
        Self::named("libunit.rmeta")
    }

    fn named(name: &str) -> Self {
        let mut setup = Setup::new();
        setup.program = setup.home.parent().unwrap().join("cargo");
        for image in ["cargo", "rustc", "clippy-driver"] {
            fs::write(setup.program.with_file_name(image), b"\x7fELF").unwrap();
        }
        let created = make_target(&setup);
        let target = created.target().to_owned();
        let dir = target.join("debug/out/rmetaprivate");
        let source = dir.join("full.rmeta");
        let destination = dir.parent().unwrap().join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(&destination, b"old").unwrap();
        let before = CargoFingerprintIdentity::read(&target, &destination).unwrap();
        Self {
            setup,
            target,
            dir,
            source,
            destination,
            before,
            created,
        }
    }

    fn writer(&self, image: &str) -> String {
        let program = self.setup.program.with_file_name(image);
        format!(
            "1 vfork() = 2\n2 execve(\"{}\", [\"{image}\"], 0x0) = 0\n",
            program.display()
        )
    }

    fn output(&self, sample_source: bool, unlink: bool, clean: bool) -> String {
        self.output_bytes(sample_source, unlink, clean, b"new bytes")
    }

    fn output_bytes(&self, sample_source: bool, unlink: bool, clean: bool, bytes: &[u8]) -> String {
        fs::write(&self.source, bytes).unwrap();
        let source_stat = sample(&self.source);
        fs::rename(&self.source, &self.destination).unwrap();
        if clean {
            fs::remove_dir(&self.dir).unwrap();
        }
        let dir = self.dir.display();
        let source = self.source.display();
        let destination = self.destination.display();
        let access = if sample_source { "O_RDWR" } else { "O_WRONLY" };
        let mut calls = format!(
            "2 mkdir(\"{dir}\", 0777) = 0\n2 openat(AT_FDCWD</p>, \"{source}\", {access}|O_CREAT|O_TRUNC|O_CLOEXEC, 0666) = 8<{source}>\n"
        );
        if !bytes.is_empty() {
            let n = bytes.len();
            calls.push_str(&format!("2 write(8<{source}>, \"\"..., {n}) = {n}\n"));
        }
        if sample_source {
            calls.push_str(&format!(
                "2 statx(8<{source}>, \"\", AT_EMPTY_PATH, STATX_ALL, {source_stat}) = 0\n"
            ));
        }
        calls.push_str(&format!("2 close(8<{source}>) = 0\n"));
        if unlink {
            calls.push_str(&format!("2 unlink(\"{destination}\") = 0\n"));
        }
        calls.push_str(&format!("2 rename(\"{source}\", \"{destination}\") = 0\n"));
        if !sample_source {
            let sample = sample(&self.destination);
            calls.push_str(&format!("2 statx(AT_FDCWD</p>, \"{destination}\", AT_STATX_SYNC_AS_STAT, STATX_ALL, {sample}) = 0\n"));
        }
        if clean {
            calls.push_str(&format!(
                "2 openat(AT_FDCWD</p>, \"{dir}\", O_RDONLY|O_NOFOLLOW|O_CLOEXEC|O_DIRECTORY) = 8<{dir}>\n2 getdents64(8<{dir}>, 0x0, 1024) = 0\n2 close(8<{dir}>) = 0\n2 unlinkat(AT_FDCWD</p>, \"{dir}\", AT_REMOVEDIR) = 0\n"
            ));
        }
        calls
    }

    fn log(&self, events: &str) -> QuestionLog {
        self.record(events, false)
    }

    fn trusted_log(&self, events: &str) -> QuestionLog {
        self.record(events, true)
    }

    fn record(&self, events: &str, trusted: bool) -> QuestionLog {
        let mut proof = self
            .setup
            .capture()
            .with_filesystem_paths(None, std::slice::from_ref(&self.target))
            .with_fingerprint_before(BTreeMap::from([(self.destination.clone(), self.before)]));
        if trusted {
            proof = proof
                .with_trusted_cargo_target(self.target.clone(), self.created.creation_identity());
        }
        let trace = format!(
            "{}{events}2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n",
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

fn sample(path: &Path) -> String {
    let stat = statx(
        CWD,
        path,
        AtFlags::empty(),
        StatxFlags::BASIC_STATS | StatxFlags::BTIME | StatxFlags::MNT_ID,
    )
    .unwrap();
    format!(
        "{{stx_mask=STATX_ALL|STATX_MNT_ID, stx_mode=S_IFREG|0600, stx_dev_major={}, stx_dev_minor={}, stx_ino={}, stx_nlink={}, stx_size={}, stx_btime={{tv_sec={}, tv_nsec={}}}, stx_mtime={{tv_sec={}, tv_nsec={}}}, stx_ctime={{tv_sec={}, tv_nsec={}}}, stx_mnt_id=0x{:x}}}",
        stat.stx_dev_major,
        stat.stx_dev_minor,
        stat.stx_ino,
        stat.stx_nlink,
        stat.stx_size,
        stat.stx_btime.tv_sec,
        stat.stx_btime.tv_nsec,
        stat.stx_mtime.tv_sec,
        stat.stx_mtime.tv_nsec,
        stat.stx_ctime.tv_sec,
        stat.stx_ctime.tv_nsec,
        stat.stx_mnt_id,
    )
}

#[test]
fn a_compiler_created_inode_replaces_the_old_output_and_retires_its_directory() {
    for (sample_source, unlink) in [(true, true), (false, false)] {
        let case = Case::new();
        let events = format!(
            "{}{}",
            case.writer("rustc"),
            case.output(sample_source, unlink, true)
        );
        let log = case.log(&events);
        let [proof] = log.cargo_output_replacements() else {
            panic!("missing compiler output evidence");
        };
        assert_eq!(proof.destination(), case.destination);
        assert_eq!(proof.source(), case.source);
        assert_eq!(proof.temporary_dir(), case.dir);
        assert_eq!(proof.compiler().program, CargoProgram::Rustc);
        assert_eq!(proof.unlink().is_some(), unlink);
        assert!(proof.mkdir().0 < proof.source_open().0);
        assert!(
            proof.source_open().0 < proof.write().unwrap().0
                && proof.write().unwrap().0 < proof.rename().0
        );
        assert!(proof.rename().0 < proof.rmdir().0);
        assert_ne!(proof.after(), case.before);
        assert!(log.questions().iter().any(|question| {
            question.act == Act::List
                && proof
                    .temporary_questions()
                    .contains(&(question.order, question.pid))
        }));
    }
}

#[test]
fn a_foreign_writer_and_an_old_content_open_leave_all_questions_ordinary() {
    let case = Case::new();
    let events = format!("{}{}", case.writer("cargo"), case.output(true, true, true));
    assert!(case.log(&events).cargo_output_replacements().is_empty());

    let case = Case::new();
    let old = open(&case.destination, &case.destination, "O_RDONLY|O_CLOEXEC");
    let events = format!(
        "{old}{}{}",
        case.writer("rustc"),
        case.output(true, true, true)
    );
    assert!(case.log(&events).cargo_output_replacements().is_empty());
}

#[test]
fn a_changed_final_inode_and_an_unretired_temp_directory_both_refuse() {
    let case = Case::new();
    let events = format!("{}{}", case.writer("rustc"), case.output(true, true, true));
    let foreign = case.destination.with_extension("foreign");
    fs::write(&foreign, "new bytes").unwrap();
    fs::rename(&foreign, &case.destination).unwrap();
    assert!(case.log(&events).cargo_output_replacements().is_empty());

    let case = Case::new();
    let events = format!("{}{}", case.writer("rustc"), case.output(true, true, false));
    assert!(case.log(&events).cargo_output_replacements().is_empty());
}

#[test]
fn an_old_mapping_or_exec_from_any_task_refuses() {
    for old in ["mmap", "exec"] {
        let case = Case::new();
        let path = case.destination.display();
        let old = if old == "mmap" {
            format!("1 mmap(NULL, 3, PROT_READ, MAP_PRIVATE, 4<{path}>, 0) = 0x1000\n")
        } else {
            format!("1 execve(\"{path}\", [\"old\"], 0x0) = -1 ENOEXEC (Exec format error)\n")
        };
        let events = format!(
            "{old}{}{}",
            case.writer("rustc"),
            case.output(true, true, true)
        );
        assert!(case.log(&events).cargo_output_replacements().is_empty());
    }
}

#[test]
fn a_changed_final_stamp_or_a_recreated_temp_dir_refuses() {
    let case = Case::new();
    let events = format!(
        "{}{}",
        case.writer("clippy-driver"),
        case.output(false, false, true)
    );
    let file = fs::OpenOptions::new()
        .write(true)
        .open(&case.destination)
        .unwrap();
    file.set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
        .unwrap();
    assert!(case.log(&events).cargo_output_replacements().is_empty());

    let case = Case::new();
    let events = format!("{}{}", case.writer("rustc"), case.output(true, true, true));
    fs::create_dir(&case.dir).unwrap();
    assert!(case.log(&events).cargo_output_replacements().is_empty());
}
