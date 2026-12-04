//! What one trace records: strace's filter and flags for each mode, and what its reader keeps.

use crate::ordinary::Observing;
use std::{fs::File, path::PathBuf};

const SYSCALLS: &str = concat!(
    "%file,%process,mmap,mmap2,getdents,getdents64,pipe,pipe2,read,readv,pread64,preadv,preadv2,",
    "%network,%ipc,mq_open,mq_unlink,mq_timedsend,mq_timedreceive,mq_notify,mq_getsetattr,",
    "sendfile,splice,copy_file_range,io_uring_setup,io_uring_enter,io_uring_register,",
    "open_by_handle_at,pidfd_getfd,unshare,setns,seccomp,prctl,fstat,ioctl,",
    "ptrace,process_vm_readv,process_vm_writev,fanotify_init,inotify_add_watch,io_setup,io_submit,bpf,",
    "sched_getaffinity,sched_setaffinity"
);
const PROTECTED_SYSCALLS: &str = concat!(
    "perf_event_open,keyctl,add_key,request_key,mount,umount2,",
    "open_tree,move_mount,fsopen,fsconfig,fsmount,mount_setattr,",
    "%creds,getgroups,getgroups32,getpid,getppid,gettid,getpgrp,getpgid,getsid,",
    "uname,sethostname,setdomainname,sysinfo,personality,",
    "capget,capset,umask,getrlimit,ugetrlimit,setrlimit,prlimit64,",
    "rt_sigaction,rt_sigprocmask,rt_sigpending,sigaltstack,statfs,fstatfs,",
    "write,writev,fcntl,fcntl64"
);
/// Additional descriptor mutations are needed only for a prepare write audit.
const WRITE_SYSCALLS: &str = concat!(
    "fchdir,fchmod,fchown,fsetxattr,fremovexattr,ftruncate,fallocate,",
    "write,writev,pwrite64,pwritev,pwritev2,mount,move_mount"
);
const CARGO_DESCRIPTOR_SYSCALLS: &str = concat!(
    "?fcntl,?fcntl64,write,writev,pwrite64,pwritev,pwritev2,",
    "sendfile,?sendfile64,splice,copy_file_range,mmap,mmap2"
);
const FINGERPRINT_DESCRIPTOR_SYSCALLS: &str =
    "read,readv,pread64,preadv,preadv2,close,close_range,dup,dup2,dup3,?lseek,?_llseek";
/// Every path call and its outcome, process birth and exit, the calls that move the working
/// directory or list a directory, the write-class calls on a descriptor, and every call that
/// makes a run unkeyable. It leaves out `read`, the `pread` and `readv` families, `mmap`,
/// `sendfile`, `splice` and `copy_file_range`: they act only on a descriptor, and a closed
/// launch's tree holds no descriptor that it did not open with a call this filter keeps.
/// Descriptor metadata reads such as `fstat`, locks and working-directory changes keep
/// directory anchor proof from hiding a stronger use.
/// Descriptor calls that change metadata stay too. A peer may observe new permissions,
/// ownership or attributes even when no process opened the file for writing.
/// `fchdir` is listed by name because strace's `%file` and `%process` classes leave it out.
/// `ioctl` stays so a clone of another file's extents is seen.
const NARROW_SYSCALLS: &str = concat!(
    "%file,%process,%network,%ipc,%creds,fchdir,getdents,getdents64,pipe,pipe2,",
    "mq_open,mq_unlink,mq_timedsend,mq_timedreceive,mq_notify,mq_getsetattr,",
    "io_uring_setup,io_uring_enter,io_uring_register,io_setup,io_submit,",
    "open_by_handle_at,pidfd_getfd,unshare,setns,seccomp,prctl,",
    "ptrace,process_vm_readv,process_vm_writev,fanotify_init,bpf,ioctl,",
    "ftruncate,?ftruncate64,fallocate,fchmod,fchown,?fchown32,fsetxattr,fremovexattr,",
    "umask,personality,capget,capset,getrlimit,setrlimit,prlimit64,rt_sigaction,rt_sigprocmask,",
    "?arch_prctl,?fstat,?fstat64,?fstatfs,?fstatfs64,?fgetxattr,?flistxattr,?flock,",
    "?landlock_restrict_self"
);

/// What a trace records. Each mode has its own strace filter and its own reading of the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Every input access of an audited run, classified once it ends.
    Audit,
    /// The result cache's inputs, sampled while the command runs.
    Ordinary,
    /// The question log of a closed launch: every path call with its exact outcome, and no reads.
    Narrow,
    /// A narrow Cargo launch also records advisory locks and descriptor writes.
    CargoNarrow,
    /// The closed Cargo check has a pre-launch snapshot of candidate fingerprints.
    CargoFingerprints { outputs: bool },
    /// The private stream also measures the full build-script exec environment.
    CargoScripts,
    /// A sandboxed payload behind its helper, with the sandbox's own calls.
    Protected,
    /// A prepare audit's mutations, with the raw stream kept.
    Writes,
}

impl Mode {
    pub(super) fn narrow(self) -> bool {
        matches!(
            self,
            Self::Narrow | Self::CargoNarrow | Self::CargoFingerprints { .. } | Self::CargoScripts
        )
    }

    fn filter(self) -> String {
        match self {
            Self::Audit | Self::Ordinary => format!("trace={SYSCALLS}"),
            Self::Narrow => format!("trace={NARROW_SYSCALLS}"),
            Self::CargoNarrow => format!("trace={NARROW_SYSCALLS},{CARGO_DESCRIPTOR_SYSCALLS}"),
            Self::CargoFingerprints { .. } | Self::CargoScripts => format!(
                "trace={NARROW_SYSCALLS},{CARGO_DESCRIPTOR_SYSCALLS},{FINGERPRINT_DESCRIPTOR_SYSCALLS}"
            ),
            Self::Protected => format!("trace={SYSCALLS},{PROTECTED_SYSCALLS},exit,exit_group"),
            Self::Writes => format!("trace={SYSCALLS},{WRITE_SYSCALLS}"),
        }
    }

    /// The tracer's words before the command, writing its stream to `output`.
    pub(super) fn argv(self, tracer: &str, output: &str) -> Vec<String> {
        let filter = self.filter();
        let mut argv = vec![tracer, "-f"];
        if matches!(self, Self::Audit | Self::Ordinary | Self::Writes) {
            // With a detached tracer, the launcher waits on the command itself. Any
            // descendants still running when it exits reach the usual drain and kill.
            argv.push("-D");
        }
        // A seccomp ERRNO rejection takes precedence over strace's seccomp event.
        // The protected producer must see those rejected calls as well.
        if self != Self::Protected {
            argv.push("--seccomp-bpf");
        }
        // pipe and pipe2 are printed unabbreviated, so each end of a pair is named.
        if self == Self::Ordinary || self.narrow() {
            let abbreviate = match self {
                Self::CargoScripts => "abbrev=!pipe,pipe2,statx,execve,execveat",
                Self::CargoFingerprints { outputs: true } => "abbrev=!pipe,pipe2,statx",
                _ => "abbrev=!pipe,pipe2",
            };
            argv.extend(["-e", abbreviate]);
        }
        // For Cargo outputs, decode the exact compiler arguments. The script mode additionally
        // decodes the environment in this private pipe. Only its digest can leave the decoder.
        let strings = if matches!(
            self,
            Self::CargoFingerprints { outputs: true } | Self::CargoScripts
        ) {
            "1024"
        } else {
            "0"
        };
        argv.extend([
            "--kill-on-exit",
            "-q",
            "-s",
            strings,
            "-yy",
            "-e",
            &filter,
            "-o",
            output,
            "--",
        ]);
        argv.into_iter().map(str::to_owned).collect()
    }
}

/// A mode with what its reader needs.
pub(super) enum Setup {
    Audit,
    Ordinary(Observing),
    /// `root` is the checkout the question log is for, and `scratch` the real paths of the
    /// directories where the run may rewrite what an earlier run left.
    Narrow {
        root: PathBuf,
        scratch: Vec<PathBuf>,
        private_scratch: Option<crate::trace::PrivateScratch>,
        cargo: Option<Box<crate::CargoBookkeeping>>,
    },
    Case {
        root: PathBuf,
        helper: PathBuf,
        program: PathBuf,
    },
    /// The launcher authenticates `helper` before it lets it exec `payload`.
    Protected {
        helper: PathBuf,
        payload: PathBuf,
    },
    /// The raw stream is kept in this file.
    Writes(File),
}

impl Setup {
    pub(super) fn mode(&self) -> Mode {
        match self {
            Self::Audit => Mode::Audit,
            Self::Ordinary(_) => Mode::Ordinary,
            Self::Narrow {
                cargo: Some(cargo), ..
            } if cargo.script_target.is_some() => Mode::CargoScripts,
            Self::Narrow {
                cargo: Some(cargo), ..
            } if !cargo.fingerprints.is_empty() => Mode::CargoFingerprints {
                outputs: cargo
                    .fingerprints
                    .keys()
                    .any(|path| crate::cargo::is_compiler_output(path)),
            },
            Self::Narrow { cargo: Some(_), .. } => Mode::CargoNarrow,
            Self::Narrow { .. } | Self::Case { .. } => Mode::Narrow,
            Self::Protected { .. } => Mode::Protected,
            Self::Writes(_) => Mode::Writes,
        }
    }
}
