//! Evidence that a retired native checker did not open a FIFO.

use fastgate_lint::{
    UnitRecord,
    inputs::receipt::{FifoProbe, FileReceipts},
};
use fastgate_observe::{Act, Kernel, Question, QuestionLog};
use fastgate_walk::{CargoGeneratedOpens, NativeEvidence, proves_terminal_open};
use rustix::fs::{
    CWD, FileType, Mode, OFlags, PROC_SUPER_MAGIC, ResolveFlags, fstat, fstatfs, openat2,
};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum FifoProof {
    Clear,
    Opened,
    #[default]
    Unproven,
}

impl FifoProof {
    pub(super) fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Opened, _) | (_, Self::Opened) => Self::Opened,
            (Self::Unproven, _) | (_, Self::Unproven) => Self::Unproven,
            (Self::Clear, Self::Clear) => Self::Clear,
        }
    }
}

pub(super) fn verify(
    capture: Option<&UnitRecord>,
    receipts: Option<&FileReceipts>,
    root: &Path,
    cargo_target: Option<&Path>,
    rewritten_opens: Option<&BTreeSet<(u64, u32)>>,
    outputs: NativeEvidence<'_>,
) -> (FifoProof, Option<String>) {
    let (Some(capture), Some(mut probe)) = (capture, receipts.and_then(FileReceipts::fifo_probe))
    else {
        return (FifoProof::Unproven, None);
    };
    let mut proof = FifoProof::Clear;
    let mut why = None;
    for (record, rewritten, outputs) in [
        (&capture.probe, None, None),
        (&capture.check, rewritten_opens, Some(&outputs)),
    ] {
        if let Some(log) = record.log.recorded() {
            proof = proof.and(logged(
                log,
                &mut probe,
                root,
                cargo_target,
                rewritten,
                outputs,
                &mut why,
            ));
        } else if record.cost.children != 0 {
            proof = proof.and(FifoProof::Unproven);
        }
        if proof == FifoProof::Opened {
            break;
        }
    }
    (proof, why)
}

fn logged(
    log: &QuestionLog,
    probe: &mut FifoProbe,
    root: &Path,
    cargo_target: Option<&Path>,
    rewritten_opens: Option<&BTreeSet<(u64, u32)>>,
    outputs: Option<&NativeEvidence<'_>>,
    why: &mut Option<String>,
) -> FifoProof {
    let generated = cargo_target.map(|root| match outputs {
        Some(outputs) => CargoGeneratedOpens::read_with_evidence(
            log,
            root,
            outputs.replacements,
            outputs.overwrites,
        ),
        None => CargoGeneratedOpens::read(log, root),
    });
    let regular = log
        .questions()
        .iter()
        .chain(log.outputs())
        .filter(|question| question.act == Act::Open)
        .filter(|question| {
            !rewritten_opens.is_some_and(|opens| opens.contains(&(question.order, question.pid)))
                && !generated
                    .as_ref()
                    .is_some_and(|proof| proof.proves(question))
        })
        .map(|question| open(log, probe, root, question, why));
    let verdict = regular.fold(FifoProof::Clear, FifoProof::and);
    log.projected_openings()
        .iter()
        .filter(|question| !scope_resource(question))
        .fold(verdict, |proof, question| {
            proof.and(open(log, probe, root, question, why))
        })
}

fn open(
    log: &QuestionLog,
    probe: &mut FifoProbe,
    root: &Path,
    question: &Question,
    why: &mut Option<String>,
) -> FifoProof {
    if let Some(errno) = question.outcome.errno() {
        return failed_open(log, probe, root, question, errno, why);
    }
    if opens_no_existing_object(question) {
        return FifoProof::Clear;
    }
    let cargo_home = log
        .cargo_home()
        .filter(|_| log.verified_cargo_call(question.order, question.pid));
    match &question.kernel {
        Some(Kernel::Path(path)) if path == &question.path && own_proc_file(path) => {
            FifoProof::Clear
        }
        Some(Kernel::Path(path)) => {
            match probe.is_fifo_opened(root, path, cargo_home, log.opened_device(path)) {
                Ok(true) => FifoProof::Opened,
                Ok(false) => FifoProof::Clear,
                Err(error) => {
                    why.get_or_insert_with(|| format!("{}: {error}", path.display()));
                    FifoProof::Unproven
                }
            }
        }
        _ => {
            let name = question.path.display();
            why.get_or_insert_with(|| format!("{name} has no verified descriptor path"));
            FifoProof::Unproven
        }
    }
}

/// A failed open. Opening a FIFO for writing without blocking fails with ENXIO while it has no
/// reader, so only that error needs the name checked.
fn failed_open(
    log: &QuestionLog,
    probe: &mut FifoProbe,
    root: &Path,
    question: &Question,
    errno: &str,
    why: &mut Option<String>,
) -> FifoProof {
    if errno != "ENXIO" {
        return FifoProof::Clear;
    }
    let name = question.base.directory().join(&question.path);
    match probe.is_fifo(root, &name) {
        Ok(true) => FifoProof::Opened,
        Ok(false) if matches!(proves_terminal_open(log, question), Ok(true)) => FifoProof::Clear,
        outcome => {
            why.get_or_insert_with(|| match outcome {
                Err(error) => format!("{} returned ENXIO: {error}", name.display()),
                Ok(_) => format!("{} returned ENXIO", name.display()),
            });
            FifoProof::Unproven
        }
    }
}

/// An open that makes a new object or requires a directory cannot open an existing FIFO. Linux
/// ignores O_CREAT and O_EXCL with O_PATH. O_DIRECTORY still requires a directory.
fn opens_no_existing_object(question: &Question) -> bool {
    question.flag("O_DIRECTORY")
        || !question.flag("O_PATH")
            && (question.flag("O_TMPFILE") || question.flag("O_CREAT") && question.flag("O_EXCL"))
}

fn scope_resource(question: &Question) -> bool {
    const CGROUP2: i64 = 0x6367_7270;
    const NO_LINKS: ResolveFlags = ResolveFlags::NO_SYMLINKS.union(ResolveFlags::NO_MAGICLINKS);
    let mount = Path::new("/sys/fs/cgroup");
    let Some(Kernel::Path(path)) = &question.kernel else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(mount) else {
        return false;
    };
    let Ok(root) = openat2(
        CWD,
        mount,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        NO_LINKS,
    ) else {
        return false;
    };
    if !fstatfs(&root).is_ok_and(|fs| fs.f_type == CGROUP2) {
        return false;
    }
    // These openings were independently matched to kernel controllers of the producer's
    // own scope. Its scope can be retired already. A cgroup2 lookup rules out mount crossings.
    match openat2(
        &root,
        relative,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        NO_LINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
    ) {
        Ok(fd) => regular_type(fd),
        Err(Errno::NOENT) => true,
        Err(_) => false,
    }
}

fn own_proc_file(path: &Path) -> bool {
    let Ok(name) = path.strip_prefix("/proc/self") else {
        return false;
    };
    if !matches!(
        name.to_str(),
        Some("mountinfo" | "status" | "limits" | "personality" | "timerslack_ns" | "cgroup")
    ) {
        return false;
    }
    // The recorder emits this identical spelling only after confirming the actual kernel
    // target was that endpoint of the producer's own proc directory. Its pid has retired.
    let live = Path::new("/proc")
        .join(std::process::id().to_string())
        .join(name);
    let open = openat2(
        CWD,
        live,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    );
    open.is_ok_and(|fd| {
        fstatfs(&fd).is_ok_and(|fs| fs.f_type == PROC_SUPER_MAGIC) && regular_type(fd)
    })
}

fn regular_type(fd: impl rustix::fd::AsFd) -> bool {
    fstat(fd).is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
}
