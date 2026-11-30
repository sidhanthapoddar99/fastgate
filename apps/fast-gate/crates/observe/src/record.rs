//! Sends strace output through a private anonymous pipe and keeps only parsed observations.

use crate::{Evidence, InputKind, Policy, Presence, RunIdentity, Unkeyable, dep_info, trace};
use nix::{fcntl::OFlag, unistd::pipe2};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{self, BufReader},
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    thread::{self, JoinHandle},
};

const STRACE: &str = "/usr/bin/strace";
const SYSCALLS: &str = concat!(
    "%file,%process,mmap,mmap2,getdents,getdents64,pipe,pipe2,read,readv,pread64,preadv,preadv2,",
    "%network,%ipc,mq_open,mq_unlink,mq_timedsend,mq_timedreceive,mq_notify,mq_getsetattr,",
    "sendfile,splice,copy_file_range,io_uring_setup,io_uring_enter,io_uring_register,",
    "open_by_handle_at,pidfd_getfd,unshare,setns,seccomp,prctl,fstat,ioctl,",
    "ptrace,process_vm_readv,process_vm_writev,fanotify_init,inotify_add_watch,io_setup,io_submit,bpf"
);

pub struct Recorder {
    policy: Policy,
    evidence: Evidence,
    started: usize,
    finished: usize,
    cargo_workspace: Option<PathBuf>,
    scratch: Option<PathBuf>,
    cargo_reported: BTreeSet<PathBuf>,
}

impl Recorder {
    pub fn new(policy: Policy, identity: RunIdentity) -> Self {
        Self {
            policy,
            started: 0,
            finished: 0,
            cargo_workspace: None,
            scratch: None,
            cargo_reported: BTreeSet::new(),
            evidence: Evidence {
                identity,
                inputs: BTreeSet::new(),
                unkeyable: BTreeSet::new(),
                reads_git: false,
                environment: BTreeSet::new(),
            },
        }
    }

    pub fn scratch(&mut self, root: PathBuf) {
        self.scratch = Some(root);
    }

    pub fn cargo_workspace(&mut self, root: PathBuf) {
        self.cargo_workspace = Some(root);
    }

    pub fn refuse(&mut self, reason: Unkeyable) {
        self.evidence.unkeyable.insert(reason);
    }

    pub fn environment(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            if crate::valid_environment_name(&name) {
                self.evidence.environment.insert(name);
            } else {
                self.refuse(Unkeyable::InvalidEnvironmentName);
            }
        }
    }

    /// A missing tracer can leave the normal workload runnable, but the result cannot get a key.
    pub fn begin(&mut self) -> Option<Trace> {
        if !supported() {
            self.refuse(Unkeyable::TracerUnavailable);
            return None;
        }
        match Trace::start(self.policy.root.to_owned(), self.scratch.clone()) {
            Ok(trace) => {
                self.started += 1;
                Some(trace)
            }
            Err(_) => {
                self.refuse(Unkeyable::IncompleteTrace);
                None
            }
        }
    }

    /// Called with the exit of the strace producer after its command and all output drained.
    pub fn ended(&mut self, trace: Trace, exit: Option<i32>, killed: bool) {
        let Ok(parsed) = trace.finish() else {
            self.refuse(Unkeyable::IncompleteTrace);
            return;
        };
        if killed || !parsed.matches_exit(exit) {
            self.refuse(Unkeyable::IncompleteTrace);
        }
        self.finished += 1;
        self.evidence.unkeyable.extend(parsed.faults);
        for access in parsed.accesses {
            if access.kind == InputKind::Executable {
                self.cargo_inputs(&access.path);
            }
            self.policy.record(&mut self.evidence, access);
        }
    }

    fn cargo_inputs(&mut self, executable: &Path) {
        let Some(workspace) = self.cargo_workspace.as_ref() else {
            return;
        };
        let Some(dep_file) = dep_info::for_artifact(executable) else {
            return;
        };
        if !self.cargo_reported.insert(dep_file.clone()) {
            return;
        }
        let inputs = match dep_info::read(&dep_file, workspace) {
            Ok(inputs) => inputs,
            Err(reason) => return self.refuse(reason),
        };
        self.environment(inputs.names);
        for path in inputs.paths.into_iter().chain([dep_file]) {
            let kind =
                if !crate::forbidden(&path) && path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    InputKind::DirectoryListing
                } else {
                    InputKind::Content
                };
            self.policy.record(
                &mut self.evidence,
                trace::Access {
                    kind,
                    path,
                    resolved: None,
                    presence: Presence::Unknown,
                },
            );
        }
    }

    pub fn finish(mut self) -> Evidence {
        if self.finished != self.started || self.finished == 0 && self.evidence.unkeyable.is_empty()
        {
            self.refuse(Unkeyable::IncompleteTrace);
        }
        if contradictory_presence(&self.evidence) {
            self.refuse(Unkeyable::ContradictoryPresence);
        }
        self.evidence
    }
}

fn contradictory_presence(evidence: &Evidence) -> bool {
    let mut known = BTreeMap::new();
    evidence.inputs.iter().any(|input| {
        input.presence != Presence::Unknown
            && known
                .insert((&input.source, &input.path), input.presence)
                .is_some_and(|before| before != input.presence)
    })
}

pub struct Trace {
    writer: OwnedFd,
    reader: JoinHandle<trace::Parsed>,
}

impl Trace {
    fn start(root: PathBuf, scratch: Option<PathBuf>) -> io::Result<Self> {
        let (reader, writer) = pipe2(OFlag::O_CLOEXEC)?;
        let reader = thread::Builder::new()
            .name("fast-gate trace".into())
            .spawn(move || trace::read(BufReader::new(File::from(reader)), &root, scratch))?;
        Ok(Self { writer, reader })
    }

    pub fn prefix(&self) -> Vec<String> {
        let output = format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            self.writer.as_raw_fd()
        );
        [
            STRACE,
            "-f",
            "--seccomp-bpf",
            "--kill-on-exit",
            "-q",
            "-s",
            "0",
            "-yy",
            "-e",
            &format!("trace={SYSCALLS}"),
            "-o",
            &output,
            "--",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    fn finish(self) -> thread::Result<trace::Parsed> {
        let Self { writer, reader } = self;
        drop(writer);
        reader.join()
    }
}

fn supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        Path::new(STRACE).is_file()
            && Command::new(STRACE)
                .env_clear()
                .arg("--version")
                .output()
                .is_ok_and(|out| {
                    out.status.success() && out.stdout.starts_with(b"strace -- version 7.0\n")
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorder_keeps_environment_names_only() {
        let mut recorder = Recorder::new(
            Policy::project("/fixture".into()),
            RunIdentity {
                run_id: "run".into(),
                target: "target".into(),
                lane: "whole".into(),
            },
        );
        recorder.environment(["_VALID2", "OTHER", "OTHER=fixture-secret", ""].map(str::to_owned));
        let evidence = recorder.finish();
        assert_eq!(
            evidence.declared_environment(),
            &BTreeSet::from(["_VALID2".into(), "OTHER".into()])
        );
        assert!(
            evidence
                .unkeyable()
                .contains(&Unkeyable::InvalidEnvironmentName)
        );
    }

    #[test]
    fn contradictory_or_unknown_presence_cannot_supply_a_key() {
        let mut recorder = Recorder::new(
            Policy::project("/fixture".into()),
            RunIdentity {
                run_id: "run".into(),
                target: "target".into(),
                lane: "whole".into(),
            },
        );
        for presence in [Presence::Present, Presence::Missing, Presence::Unknown] {
            recorder.policy.record(
                &mut recorder.evidence,
                trace::Access {
                    kind: InputKind::Metadata,
                    path: "/fixture/input".into(),
                    resolved: None,
                    presence,
                },
            );
        }
        let evidence = recorder.finish();
        assert_eq!(evidence.inputs().len(), 3);
        assert!(
            evidence
                .unkeyable()
                .contains(&Unkeyable::ContradictoryPresence)
        );
        assert!(evidence.unkeyable().contains(&Unkeyable::UnknownPresence));
    }

    #[test]
    fn the_pinned_tracer_refuses_system_v_shared_memory() {
        assert!(supported(), "the recorder requires strace 7.0");
        let root = std::env::current_dir().expect("fixture working directory");
        let trace = Trace::start(root, None).expect("trace pipe");
        let prefix = trace.prefix();
        let status = Command::new(&prefix[0])
            .args(&prefix[1..])
            .args([
                "/usr/bin/perl",
                "-e",
                r"use IPC::SysV qw(IPC_PRIVATE IPC_RMID);
                  my $id = shmget(IPC_PRIVATE, 4096, 0600);
                  defined($id) or die 'private shmget failed';
                  shmctl($id, IPC_RMID, 0) or die 'private shmctl IPC_RMID failed';",
            ])
            .status()
            .expect("trace the private shared-memory fixture");
        assert!(status.success(), "the shared-memory syscall must succeed");
        let observed = trace.finish().expect("trace reader");
        assert!(observed.matches_exit(Some(0)));
        assert!(
            observed
                .faults
                .contains(&Unkeyable::UnsupportedOperation("shmget".to_owned())),
            "{:?}",
            observed.faults
        );
    }
}
