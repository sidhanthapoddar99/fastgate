//! Sends strace output through a private anonymous pipe and keeps only parsed observations.

mod bounded;
mod classification;
mod version;

use crate::{Evidence, Policy, Presence, RunIdentity, Unkeyable, probe, trace};
use classification::Classifier;
use std::{
    collections::BTreeMap,
    fs::File,
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    path::PathBuf,
    time::{Duration, Instant},
};

/// Whether the tracer that records a run's inputs is installed at the version fastgate reads.
/// Without it, no run's result can be reused from the cache.
pub fn tracer_supported() -> io::Result<bool> {
    version::supported(STRACE, probe::deadline(None))
}

/// The tracer's path, for a message that says what to install.
pub const TRACER: &str = STRACE;

const FINALIZATION_BUDGET: Duration = Duration::from_secs(2);
const STRACE: &str = "/usr/bin/strace";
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

pub struct Recorder {
    classifier: Classifier,
    evidence: Evidence,
    started: usize,
    finished: usize,
    passed: usize,
    scratch: Option<PathBuf>,
    working_dir: Option<PathBuf>,
    payload: Option<(PathBuf, PathBuf)>,
    ordinary: bool,
    ordinary_inputs: BTreeMap<(PathBuf, crate::InputKind), crate::ordinary::InputStamp>,
}

impl Recorder {
    pub fn new(policy: Policy, identity: RunIdentity) -> Self {
        Self {
            classifier: Classifier::new(policy),
            started: 0,
            finished: 0,
            passed: 0,
            scratch: None,
            working_dir: None,
            payload: None,
            ordinary: false,
            ordinary_inputs: BTreeMap::new(),
            evidence: Evidence::new(identity),
        }
    }

    pub fn ordinary(&mut self) {
        self.ordinary = true;
    }

    pub fn scratch(&mut self, root: PathBuf) {
        self.scratch = Some(root);
    }

    pub fn working_dir(&mut self, cwd: PathBuf) {
        self.working_dir = Some(cwd);
    }

    /// The launcher must authenticate the helper before allowing it to exec the workload.
    pub fn protected_payload(&mut self, helper: PathBuf, payload: PathBuf) {
        self.payload = Some((helper, payload));
    }

    pub fn cargo_workspace(&mut self, root: PathBuf) {
        self.classifier.cargo_workspace = Some(root);
    }

    pub fn refuse(&mut self, reason: Unkeyable) {
        self.evidence.unkeyable.insert(reason);
    }

    pub fn environment(&mut self, names: impl IntoIterator<Item = String>) {
        self.evidence.record_environment(names);
    }

    /// A missing tracer can leave the normal workload runnable, but the result cannot get a key.
    pub fn begin(&mut self, deadline: Option<Instant>) -> io::Result<Option<Trace>> {
        if self
            .evidence
            .unkeyable
            .contains(&Unkeyable::FinalizationTimedOut)
        {
            return Ok(None);
        }
        match version::supported(STRACE, probe::deadline(deadline)) {
            Ok(true) => {}
            Err(why) if why.kind() == io::ErrorKind::TimedOut => {
                self.refuse(Unkeyable::AuditProbeTimedOut);
                return Err(why);
            }
            _ => {
                self.refuse(Unkeyable::TracerUnavailable);
                return Ok(None);
            }
        }
        let cwd = self
            .working_dir
            .as_ref()
            .unwrap_or(&self.classifier.policy.root);
        match Trace::start(
            cwd.clone(),
            self.scratch.clone(),
            self.payload.clone(),
            None,
            self.ordinary
                .then(|| crate::ordinary::Observing::new(self.classifier.policy.root.clone())),
        ) {
            Ok(trace) => {
                self.started += 1;
                Ok(Some(trace))
            }
            Err(_) => {
                self.refuse(Unkeyable::IncompleteTrace);
                Ok(None)
            }
        }
    }

    /// Called with the exit of the traced command after it and all output drained. True only when
    /// the trace proves the command's own program never started, so its exit is no check result.
    pub fn ended(&mut self, trace: Trace, exit: Option<i32>, killed: bool) -> bool {
        self.ended_before(trace, exit, killed, Instant::now() + FINALIZATION_BUDGET)
    }

    pub fn ended_before(
        &mut self,
        trace: Trace,
        exit: Option<i32>,
        killed: bool,
        until: Instant,
    ) -> bool {
        let parsed = match trace.finish(until) {
            Ok(parsed) => parsed,
            Err(why) => {
                self.finalization_failed(why);
                return false;
            }
        };
        let never_executed = !killed && exit.is_some() && parsed.never_executed();
        if killed || !parsed.matches_exit(exit) {
            self.refuse(Unkeyable::IncompleteTrace);
        }
        self.finished += 1;
        if exit == Some(0) && !killed {
            self.passed += 1;
        }
        if let Some(gap) = &parsed.ordinary_gap {
            self.evidence.ordinary_gap = Some(Unkeyable::UnsupportedOperation(gap.clone()));
        }
        self.evidence.unkeyable.extend(parsed.faults);
        if let Some(ordinary) = parsed.ordinary {
            match probe::within(until, move || ordinary.finish(until)) {
                Ok(Ok(inputs)) => self.collect_ordinary(inputs),
                Ok(Err(why)) => self.refuse(why),
                Err(why) => self.finalization_failed(why),
            }
            return never_executed;
        }
        if let Some(mask) = parsed.affinity {
            self.affinity(mask);
        }
        let classifier = self.classifier.clone();
        let evidence = Evidence::new(self.evidence.identity.clone());
        self.collect(until, move || {
            classifier.run(evidence, parsed.accesses, until)
        });
        never_executed
    }

    /// Every traced command of one run must see the same CPU set.
    fn affinity(&mut self, mask: Vec<u32>) {
        if self
            .evidence
            .affinity
            .as_ref()
            .is_some_and(|known| known != &mask)
        {
            self.refuse(Unkeyable::UnsupportedOperation(
                "changing cpu affinity".into(),
            ));
        }
        self.evidence.affinity = Some(mask);
    }

    fn collect_ordinary(&mut self, inputs: Vec<crate::ordinary::InputStamp>) {
        for input in inputs {
            let key = input.identity();
            if self
                .ordinary_inputs
                .get(&key)
                .is_some_and(|before| before != &input)
            {
                self.refuse(crate::ordinary::refusal(
                    "a traced input changed between commands",
                ));
            }
            self.ordinary_inputs.insert(key, input);
        }
    }

    fn collect(
        &mut self,
        until: Instant,
        work: impl FnOnce() -> io::Result<(Classifier, Evidence)> + Send + 'static,
    ) {
        let result = bounded::spawn("fastgate trace inventory", work)
            .and_then(|worker| bounded::wait(&worker, until))
            .and_then(|classified| classified);
        match result {
            Ok((classifier, mut evidence)) => {
                self.classifier = classifier;
                self.evidence.inputs.append(&mut evidence.inputs);
                self.evidence.unkeyable.append(&mut evidence.unkeyable);
                self.evidence.environment.append(&mut evidence.environment);
                self.evidence.reads_git |= evidence.reads_git;
            }
            Err(why) => self.finalization_failed(why),
        }
    }

    fn finalization_failed(&mut self, why: io::Error) {
        self.refuse(if why.kind() == io::ErrorKind::TimedOut {
            Unkeyable::FinalizationTimedOut
        } else {
            Unkeyable::IncompleteTrace
        });
    }

    pub fn finish(self) -> Evidence {
        self.finish_before(probe::deadline(None))
    }

    pub fn finish_before(mut self, deadline: Instant) -> Evidence {
        if self.finished != self.started || self.finished == 0 && self.evidence.unkeyable.is_empty()
        {
            self.refuse(Unkeyable::IncompleteTrace);
        }
        if contradictory_presence(&self.evidence) {
            self.refuse(Unkeyable::ContradictoryPresence);
        }
        self.evidence.producers_passed = self.started != 0 && self.started == self.passed;
        if let Some(root) = self.classifier.policy.protected.clone() {
            let identity = root.identity();
            match probe::within(deadline, move || root.recheck()) {
                Ok(Ok(())) => self.evidence.protected_root = Some(identity),
                Ok(Err(_)) => self.refuse(Unkeyable::UnboundPath),
                Err(why) => self.finalization_failed(why),
            }
        }
        if self.ordinary {
            self.evidence.ordinary = Some(self.ordinary_inputs.into_values().collect());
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

/// Additional descriptor mutations are needed only for a prepare write audit.
const WRITE_SYSCALLS: &str = concat!(
    "fchdir,fchmod,fchown,fsetxattr,fremovexattr,ftruncate,fallocate,",
    "write,writev,pwrite64,pwritev,pwritev2,mount,move_mount"
);

pub struct WriteTraceDiagnostics {
    pub complete: bool,
    pub read_only_denials: usize,
}

pub struct Trace {
    record_writes: bool,
    ordinary: bool,
    writer: OwnedFd,
    reader: bounded::TraceReader,
}

impl Trace {
    fn start(
        root: PathBuf,
        scratch: Option<PathBuf>,
        payload: Option<(PathBuf, PathBuf)>,
        raw: Option<File>,
        ordinary: Option<crate::ordinary::Observing>,
    ) -> io::Result<Self> {
        let record_writes = raw.is_some();
        let is_ordinary = ordinary.is_some();
        let (writer, reader) = bounded::TraceReader::start(root, scratch, payload, raw, ordinary)?;
        Ok(Self {
            writer,
            reader,
            record_writes,
            ordinary: is_ordinary,
        })
    }

    pub fn ordinary(root: PathBuf, cwd: PathBuf, scratch: Option<PathBuf>) -> io::Result<Self> {
        if !tracer_supported()? {
            return Err(io::Error::other(
                "the supported strace recorder is unavailable",
            ));
        }
        Self::start(
            cwd,
            scratch,
            None,
            None,
            Some(crate::ordinary::Observing::new(root)),
        )
    }

    pub fn finish_ordinary(
        self,
        exit: Option<i32>,
        deadline: Instant,
    ) -> Result<Vec<crate::ordinary::InputStamp>, Unkeyable> {
        let parsed = self
            .finish(deadline)
            .map_err(|_| Unkeyable::IncompleteTrace)?;
        if let Some(gap) = parsed.ordinary_gap {
            return Err(Unkeyable::UnsupportedOperation(gap));
        }
        if !parsed.matches_exit(exit) {
            return Err(Unkeyable::IncompleteTrace);
        }
        if let Some(why) = parsed.faults.into_iter().next() {
            return Err(why);
        }
        let observation = parsed.ordinary.ok_or(Unkeyable::IncompleteTrace)?;
        probe::within(deadline, move || observation.finish(deadline))
            .map_err(|_| Unkeyable::FinalizationTimedOut)?
    }

    pub fn writes(cwd: PathBuf, deadline: Option<Instant>, raw: File) -> io::Result<Self> {
        if !version::supported(STRACE, probe::deadline(deadline))? {
            return Err(io::Error::other(
                "the prepare audit requires the supported strace recorder",
            ));
        }
        Self::start(cwd, None, None, Some(raw), None)
    }

    pub fn finish_write_diagnostics(self, exit: Option<i32>) -> io::Result<WriteTraceDiagnostics> {
        let parsed = self.finish(Instant::now() + FINALIZATION_BUDGET)?;
        Ok(WriteTraceDiagnostics {
            complete: parsed.writes.is_some()
                && !parsed.faults.contains(&Unkeyable::IncompleteTrace)
                && parsed.matches_exit(exit),
            read_only_denials: parsed.read_only_denials,
        })
    }

    pub fn prefix(&self) -> Vec<String> {
        self.prefix_to(
            &format!(
                "/proc/{}/fd/{}",
                std::process::id(),
                self.writer.as_raw_fd()
            ),
            false,
        )
    }

    /// The protected supervisor attaches this exact writer to strace's inherited stderr.
    pub fn inherited_output(&self, sample_exec: bool) -> (BorrowedFd<'_>, Vec<String>) {
        let mut argv = self.prefix_to("/proc/self/fd/2", true);
        if sample_exec {
            // Retain the actual image through the first exit entry for the procfd sample.
            argv.insert(
                argv.len() - 1,
                "--inject=exit,exit_group:delay_enter=20ms".into(),
            );
        }
        (self.writer.as_fd(), argv)
    }

    fn prefix_to(&self, output: &str, protected: bool) -> Vec<String> {
        let mut filter = if protected {
            format!("trace={SYSCALLS},{PROTECTED_SYSCALLS},exit,exit_group")
        } else {
            format!("trace={SYSCALLS}")
        };
        if self.record_writes {
            filter.push(',');
            filter.push_str(WRITE_SYSCALLS);
        }
        // A seccomp ERRNO rejection takes precedence over strace's seccomp event.
        // The protected producer must see those rejected calls as well.
        let mut prefix = vec![STRACE, "-f"];
        if !protected {
            // The command keeps strace's process and strace runs as its grandchild, so the
            // launcher waits on the command itself, as it does with no tracer. A traced process
            // left running after the command ends then meets the same grace and kill, instead of
            // keeping the producer alive until it ends.
            prefix.extend(["-D", "--seccomp-bpf"]);
        }
        if self.ordinary {
            prefix.extend(["-e", "abbrev=!pipe,pipe2"]);
        }
        prefix.extend([
            "--kill-on-exit",
            "-q",
            "-s",
            "0",
            "-yy",
            "-e",
            &filter,
            "-o",
            output,
            "--",
        ]);
        prefix.into_iter().map(str::to_owned).collect()
    }

    fn finish(self, until: Instant) -> io::Result<trace::Parsed> {
        let Self { writer, reader, .. } = self;
        drop(writer);
        reader.finish(until)
    }
}

#[cfg(test)]
mod tests;
