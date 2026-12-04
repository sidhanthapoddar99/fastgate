//! Sends strace output through a private anonymous pipe and keeps only parsed observations.

mod bounded;
mod classification;
mod isolated;
mod mode;
mod streaming;
mod tracer;
mod version;

pub use isolated::{
    CaseTraceEvidence, IsolatedTrace, RustCargoTraceSetup, TraceTraffic, TraceTrafficReceipt,
    dispatch_isolated_trace,
};
pub use tracer::{NarrowStart, Trace, WriteTraceDiagnostics};

use crate::{Evidence, Policy, Presence, QuestionLog, RunIdentity, Unkeyable, probe, trace};
use classification::Classifier;
use fastgate_process::ClosedLaunch;
use fastgate_process::process::capture::RecordedLaunchFacts;
use mode::{Mode, Setup};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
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

pub struct Recorder {
    classifier: Classifier,
    evidence: Evidence,
    started: usize,
    finished: usize,
    passed: usize,
    scratch: Vec<PathBuf>,
    working_dir: Option<PathBuf>,
    payload: Option<(PathBuf, PathBuf)>,
    mode: Mode,
    ordinary_inputs: BTreeMap<(PathBuf, crate::InputKind), crate::ordinary::InputStamp>,
    questions: Vec<QuestionLog>,
}

impl Recorder {
    pub fn new(policy: Policy, identity: RunIdentity) -> Self {
        Self {
            classifier: Classifier::new(policy),
            started: 0,
            finished: 0,
            passed: 0,
            scratch: Vec::new(),
            working_dir: None,
            payload: None,
            mode: Mode::Audit,
            ordinary_inputs: BTreeMap::new(),
            questions: Vec::new(),
            evidence: Evidence::new(identity),
        }
    }

    pub fn ordinary(&mut self) {
        self.choose(Mode::Ordinary);
    }

    /// Records each producer's question log: every path call with its exact outcome, and no
    /// reads. Each trace begins with [`Recorder::begin_closed`] and its launch's token. The logs
    /// are handed out by [`Recorder::finish_before`], which callers reach after retirement.
    pub fn narrow(&mut self) {
        self.choose(Mode::Narrow);
    }

    /// Declares a directory the run's tools keep their own work in. A narrow recorder takes
    /// several, each by its real path. The other modes read one, so a second refuses them.
    pub fn scratch(&mut self, root: PathBuf) {
        self.scratch.push(root);
    }

    pub fn working_dir(&mut self, cwd: PathBuf) {
        self.working_dir = Some(cwd);
    }

    /// The launcher must authenticate the helper before allowing it to exec the workload.
    pub fn protected_payload(&mut self, helper: PathBuf, payload: PathBuf) {
        self.payload = Some((helper, payload));
        self.choose(Mode::Protected);
    }

    /// One recorder reads every producer the same way, so a second mode refuses the evidence.
    fn choose(&mut self, mode: Mode) {
        if self.mode != Mode::Audit && self.mode != mode {
            self.refuse(Unkeyable::UnsupportedOperation(
                "a recorder asked for two recording modes".into(),
            ));
        }
        self.mode = mode;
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

    /// Remove the one private report whose launcher verified absence before startup and safe
    /// ownership after retirement. Any other access stays a question or a refusal.
    pub fn verified_report(&mut self, path: &Path) {
        let omitted = match self.questions.as_mut_slice() {
            [log] => log.omit_report(path),
            _ => false,
        };
        if !omitted {
            self.refuse(Unkeyable::UnsupportedOperation(
                "the assigned report was not proved to be an output".into(),
            ));
        }
    }

    /// A missing tracer can leave the normal workload runnable, but the result cannot get a key.
    pub fn begin(&mut self, deadline: Option<Instant>) -> io::Result<Option<Trace>> {
        self.start(deadline, None, None)
    }

    /// [`Recorder::begin`] for a producer that `launch` starts closed. A narrow recorder begins
    /// only this way.
    pub fn begin_closed(
        &mut self,
        deadline: Option<Instant>,
        launch: ClosedLaunch,
    ) -> io::Result<Option<Trace>> {
        self.begin_closed_in(deadline, launch, None)
    }

    /// Begin a closed producer with its own queue-proved empty TMPDIR, when one exists.
    pub fn begin_closed_in(
        &mut self,
        deadline: Option<Instant>,
        launch: ClosedLaunch,
        private_scratch: Option<PathBuf>,
    ) -> io::Result<Option<Trace>> {
        self.start(
            deadline,
            Some(launch),
            private_scratch.map(trace::PrivateScratch::Lease),
        )
    }

    /// Begin with the authenticated stable TMPDIR the launcher has proved empty and bound.
    pub fn begin_closed_in_stable(
        &mut self,
        deadline: Option<Instant>,
        launch: ClosedLaunch,
        private_scratch: PathBuf,
        identity: (u64, u64),
    ) -> io::Result<Option<Trace>> {
        self.start(
            deadline,
            Some(launch),
            Some(trace::PrivateScratch::Stable(private_scratch, identity)),
        )
    }

    fn start(
        &mut self,
        deadline: Option<Instant>,
        launch: Option<ClosedLaunch>,
        private_scratch: Option<trace::PrivateScratch>,
    ) -> io::Result<Option<Trace>> {
        if self
            .evidence
            .unkeyable
            .contains(&Unkeyable::FinalizationTimedOut)
        {
            return Ok(None);
        }
        if !self.probe(deadline)? {
            return Ok(None);
        }
        let (setup, scratch) = match self
            .setup(launch, private_scratch)
            .and_then(|setup| self.one_scratch(setup))
        {
            Ok(prepared) => prepared,
            Err(why) => {
                self.refuse(why);
                return Ok(None);
            }
        };
        let cwd = self
            .working_dir
            .as_ref()
            .unwrap_or(&self.classifier.policy.root);
        match Trace::start(cwd.clone(), scratch, setup) {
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

    /// Whether the pinned tracer answered in time. A slow probe is an error the caller sees.
    fn probe(&mut self, deadline: Option<Instant>) -> io::Result<bool> {
        match version::supported(STRACE, probe::deadline(deadline)) {
            Ok(true) => Ok(true),
            Err(why) if why.kind() == io::ErrorKind::TimedOut => {
                self.refuse(Unkeyable::AuditProbeTimedOut);
                Err(why)
            }
            _ => {
                self.refuse(Unkeyable::TracerUnavailable);
                Ok(false)
            }
        }
    }

    /// The one scratch directory a mode other than narrow reads, which carries its own list.
    fn one_scratch(&self, setup: Setup) -> Result<(Setup, Option<PathBuf>), Unkeyable> {
        match (&setup, self.scratch.as_slice()) {
            (Setup::Narrow { .. }, _) | (_, []) => Ok((setup, None)),
            (_, [root]) => Ok((setup, Some(root.clone()))),
            _ => Err(Unkeyable::UnsupportedOperation(
                "several scratch directories outside a narrow trace".into(),
            )),
        }
    }

    fn setup(
        &self,
        launch: Option<ClosedLaunch>,
        private_scratch: Option<trace::PrivateScratch>,
    ) -> Result<Setup, Unkeyable> {
        let root = &self.classifier.policy.root;
        match self.mode {
            Mode::Audit => Ok(Setup::Audit),
            Mode::Ordinary => Ok(Setup::Ordinary(crate::ordinary::Observing::new(
                root.clone(),
            ))),
            Mode::Narrow | Mode::CargoNarrow | Mode::CargoFingerprints { .. } => launch
                .map(|_| Setup::Narrow {
                    root: root.clone(),
                    scratch: self.scratch.clone(),
                    private_scratch,
                    cargo: None,
                })
                .ok_or_else(|| {
                    Unkeyable::UnsupportedOperation("a narrow trace without a closed launch".into())
                }),
            Mode::Protected => self
                .payload
                .clone()
                .map(|(helper, payload)| Setup::Protected { helper, payload })
                .ok_or(Unkeyable::IncompleteTrace),
            Mode::Writes => Err(Unkeyable::UnsupportedOperation(
                "a write audit through a recorder".into(),
            )),
        }
    }

    /// Called after the command and all its output drained. Returns whether the trace proves
    /// the audited or ordinary command's own program never started.
    pub fn ended(&mut self, trace: Trace, exit: Option<i32>, killed: bool) -> bool {
        self.ended_before(trace, exit, killed, Instant::now() + FINALIZATION_BUDGET)
    }

    /// Settles a narrow producer with the launch sample measured before sending it EOF.
    pub fn ended_sampled(
        &mut self,
        trace: Trace,
        exit: Option<i32>,
        killed: bool,
        facts: Option<&RecordedLaunchFacts>,
    ) {
        let index = self.questions.len();
        self.ended(trace, exit, killed);
        let bound = self
            .questions
            .get_mut(index)
            .zip(facts)
            .is_some_and(|(log, facts)| {
                if log.verify_access_context(Some(facts.identity())).is_err() {
                    return false;
                }
                log.bind_recorded_launch(facts.cgroup(), facts.digest(), Some(facts.helper_pid()));
                log.recorded_launches().is_some()
            });
        if !bound {
            self.refuse(Unkeyable::UnsupportedOperation(
                "the recorded producer's launch facts could not be verified".into(),
            ));
        }
    }

    pub fn ended_before(
        &mut self,
        trace: Trace,
        exit: Option<i32>,
        killed: bool,
        until: Instant,
    ) -> bool {
        let reports_start = matches!(trace.mode, Mode::Audit | Mode::Ordinary);
        let parsed = match trace.finish(until) {
            Ok(parsed) => parsed,
            Err(why) => {
                self.finalization_failed(why);
                return false;
            }
        };
        let never_executed = reports_start && !killed && parsed.never_executed(exit);
        self.collect_ended(parsed, exit, killed, until);
        never_executed
    }

    fn collect_ended(
        &mut self,
        mut parsed: trace::Parsed,
        exit: Option<i32>,
        killed: bool,
        until: Instant,
    ) {
        if killed || !parsed.matches_exit(exit) {
            self.refuse(Unkeyable::IncompleteTrace);
        }
        self.finished += 1;
        if exit == Some(0) && !killed {
            self.passed += 1;
        }
        if let Some(gap) = parsed.gap.take() {
            let why = Unkeyable::UnsupportedOperation(gap);
            if parsed.narrow() {
                self.refuse(why);
            } else {
                self.evidence.ordinary_gap = Some(why);
            }
        }
        self.evidence.unkeyable.append(&mut parsed.faults);
        if let Some(ordinary) = parsed.ordinary.take() {
            self.end_ordinary(ordinary, until);
        } else if let Some(log) = parsed.take_questions() {
            // The log is only read: the walk and the credit rule run after retirement.
            self.questions.push(log);
        } else {
            self.end_audit(parsed, until);
        }
    }

    fn end_ordinary(&mut self, ordinary: crate::ordinary::Observing, until: Instant) {
        match probe::within(until, move || ordinary.finish(until)) {
            Ok(Ok(inputs)) => self.collect_ordinary(inputs),
            Ok(Err(why)) => self.refuse(why),
            Err(why) => self.finalization_failed(why),
        }
    }

    fn end_audit(&mut self, mut parsed: trace::Parsed, until: Instant) {
        if let Some(mask) = parsed.affinity.take() {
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
        let classifier = self.classifier.clone();
        let evidence = Evidence::new(self.evidence.identity.clone());
        let accesses = std::mem::take(&mut parsed.accesses);
        self.collect(until, move || classifier.run(evidence, accesses, until));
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
        self.refuse(tracer::finalization_reason(&why));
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
        match self.mode {
            Mode::Ordinary => {
                self.evidence.ordinary = Some(self.ordinary_inputs.into_values().collect());
            }
            Mode::Narrow | Mode::CargoNarrow | Mode::CargoFingerprints { .. } => {
                self.evidence.questions = Some(self.questions)
            }
            Mode::Audit | Mode::Protected | Mode::Writes => {}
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

#[cfg(test)]
mod tests;
