//! Graph-backed per-program pass lookup, start/red recording, and green row staging.
//!
//! Language-neutral so any runner that produces per-program [`Facts`] (CMake today, Rust single
//! binaries later) can keep per-program passes on the existing run graph with no second store.

mod sample;

use fastgate_cache::declared::{RunInputs, Stamps};
use fastgate_cache::graph::{
    Asked, Beside, Builds, Built, End, Files, Origin, Purpose, Question, ReadFiles, Row, Things,
    Verdict, Work,
};
use fastgate_cache::input::InputStamp;
use fastgate_cache::ordinary::{PassCounts, Results, SampleRate};
use fastgate_reuse::program::{DataReads, Facts, Hash, Key, Look, Mode};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// Opaque handle to one test program's work on the run graph.
#[derive(Clone)]
pub struct ProgramWork(Work);

/// Opener for a lazy run-graph handle used when `--no-reuse` runs need to record a red test.
pub type LazyGraphOpener = Box<dyn Fn() -> Option<(Beside, Results)> + Send + Sync>;

/// Records red program outcomes on the run graph, even in runs that reuse nothing (`--no-reuse`,
/// filtered runs, or sampled runs).
pub struct ProgramReds {
    target: String,
    inner: RedsInner,
}

enum RedsInner {
    Open(Beside, Results),
    Lazy {
        cell: Arc<OnceLock<Option<(Beside, Results)>>>,
        open: LazyGraphOpener,
    },
}

impl ProgramReds {
    /// Uses the run's already-open graph handle.
    pub fn open(beside: Beside, store: Results, target: String) -> Self {
        Self {
            target,
            inner: RedsInner::Open(beside, store),
        }
    }

    /// Defers opening the graph until the first red test actually occurs.
    pub fn lazy(open: LazyGraphOpener, target: String) -> Self {
        Self {
            target,
            inner: RedsInner::Lazy {
                cell: Arc::new(OnceLock::new()),
                open,
            },
        }
    }

    fn handle(&self) -> Option<(&Beside, &Results)> {
        match &self.inner {
            RedsInner::Open(beside, store) => Some((beside, store)),
            RedsInner::Lazy { cell, open } => cell
                .get_or_init(open)
                .as_ref()
                .map(|(beside, store)| (beside, store)),
        }
    }

    /// Marks one test program red on the run graph immediately (fsynced on return).
    pub fn red(&self, case_id: &str) {
        if let Some((beside, store)) = self.handle() {
            beside.red(&store.graph_program_scope(&self.target, case_id));
        }
    }

    /// Marks many test programs red in one write to the run graph.
    pub fn reds(&self, case_ids: &[String]) {
        if case_ids.is_empty() {
            return;
        }
        if let Some((beside, store)) = self.handle() {
            let scopes: Vec<_> = case_ids
                .iter()
                .map(|id| store.graph_program_scope(&self.target, id))
                .collect();
            beside.reds(&scopes);
        }
    }
}

/// Graph connection and target context for looking up and storing per-program passes.
pub struct ProgramGraph {
    pub beside: Beside,
    pub store: Results,
    pub read: Arc<ReadFiles>,
    pub stamps: Arc<Stamps>,
    pub root: PathBuf,
    pub target: String,
    pub run_id: String,
    pub max_age: Option<Duration>,
}

impl ProgramGraph {
    pub fn work(&self, case_id: &str, key: &Key) -> Work {
        self.store
            .graph_program_work(&self.target, case_id, key.digest())
    }

    fn question(&self, work: Work) -> Question {
        Question {
            work,
            asked: vec![Asked::All],
            builds: Builds {
                sure: vec![Built::OneWay],
                if_held: Vec::new(),
            },
            files: Files::new(&self.root, Arc::clone(&self.stamps)),
            max_age: self.max_age,
            purpose: Purpose::Decides,
            here_only: false,
        }
    }

    /// Looks up all `(case_id, key)` pairs in one batched graph read, returning each entry's
    /// decision, graph work, and any checked observed stamps on a matching pass.
    fn look_many(
        &self,
        mode: Mode,
        entries: &[(&str, &Key)],
    ) -> Vec<(Look, Work, Vec<InputStamp>)> {
        let works: Vec<Work> = entries
            .iter()
            .map(|(case_id, key)| self.work(case_id, key))
            .collect();
        if mode == Mode::Off || works.is_empty() {
            return works
                .into_iter()
                .map(|work| (Look::Run, work, Vec::new()))
                .collect();
        }
        let questions: Vec<_> = works.iter().cloned().map(|w| self.question(w)).collect();
        let answers = self.beside.answers(questions, (&self.store, &*self.read));
        works
            .into_iter()
            .zip(answers)
            .map(|(work, answer)| match answer {
                Ok(answer) => (Look::Kept, work, answer.artifacts),
                Err(_) => (Look::Run, work, Vec::new()),
            })
            .collect()
    }

    /// Records the start of every program that is about to run in one batched graph write.
    pub fn starts(&self, works: &[Work]) {
        self.beside.starts(works);
    }

    /// Builds a green `Kind::Program` graph row ready for `verdict_cache` to attach observed files
    /// and write in `Beside::finish`.
    pub fn row(&self, work: Work, facts: &Facts) -> Row {
        let mut parts = BTreeMap::new();
        parts.insert("program".into(), fastgate_base::hex::encode(facts.program));
        parts.insert("folder".into(), fastgate_base::hex::encode(facts.folder));
        parts.insert("reads".into(), fastgate_base::hex::encode(facts.reads));
        let origin = Origin {
            run: self.run_id.clone(),
            work: None,
            evidence: None,
            checkout: None,
        };
        let verdict = Verdict {
            built_with: Vec::new(),
            counts: PassCounts {
                passed: NonZeroUsize::MIN,
                skipped: 0,
            },
            cases: None,
            left_over: Vec::new(),
        };
        Row::from_parts(
            (work, parts),
            End::Green,
            (Asked::All, Built::OneWay),
            (Things::default(), Things::default(), true),
            origin,
        )
        .with_verdict(verdict)
    }
}

/// What a run lets a runner do with a test program's own pass.
pub struct Programs {
    pub mode: Mode,
    /// The digest of the part of the target's key that no file holds: its action, settings,
    /// environment, installed packages, and watched non-noise entry names.
    pub settled: String,
    /// All files counted by this target's group (project-relative slash path -> digest), `None`
    /// when the target was not keyed or could not supply a complete counted file map.
    pub counted: Option<Arc<BTreeMap<String, Hash>>>,
    /// Pre-build `RunInputs` so `confirm_kept` can verify counted files did not move during linking.
    before_inputs: Option<Arc<RunInputs>>,
    graph: Option<ProgramGraph>,
    reds: ProgramReds,
    sample: (SampleRate, Option<fastgate_schedule::run_table::Allowance>),
    data_reads: Mutex<Option<DataReads>>,
    kept_observed: Mutex<Vec<InputStamp>>,
    rows: Mutex<Vec<Row>>,
    told: Mutex<Vec<String>>,
}

impl Programs {
    pub(crate) fn new(
        mode: Mode,
        settled: String,
        counted: Option<Arc<BTreeMap<String, Hash>>>,
        before_inputs: Option<Arc<RunInputs>>,
        graph: Option<ProgramGraph>,
        reds: ProgramReds,
        sample: (SampleRate, Option<fastgate_schedule::run_table::Allowance>),
    ) -> Self {
        Self {
            mode,
            settled,
            counted,
            before_inputs,
            graph,
            reds,
            sample,
            data_reads: Mutex::default(),
            kept_observed: Mutex::default(),
            rows: Mutex::default(),
            told: Mutex::default(),
        }
    }

    /// For runs with `--no-reuse` that reuse and store nothing, but still invalidate red programs.
    pub(crate) fn reds_only(reds: ProgramReds) -> Self {
        Self::new(
            Mode::Off,
            String::new(),
            None,
            None,
            None,
            reds,
            (SampleRate::NEVER, None),
        )
    }

    /// Looks up all `(case_id, key)` pairs in one batched graph read and stages checked observed
    /// stamps of kept passes so the group row inherits them.
    pub fn look_many(
        &self,
        entries: &[(&str, &Key)],
        history: &[super::CasePriority],
        width: u32,
        independent: impl Fn(usize) -> bool,
    ) -> Vec<(Look, Option<ProgramWork>)> {
        let Some(graph) = &self.graph else {
            return entries.iter().map(|_| (Look::Run, None)).collect();
        };
        let (rate, memory) = self.sample;
        let mut looked = graph.look_many(self.mode, entries);
        if rate != SampleRate::NEVER {
            let hits = entries
                .iter()
                .enumerate()
                .filter(|(i, _)| looked[*i].0 == Look::Kept)
                .map(|(i, (name, _))| (i, *name));
            let checks = sample::checks(hits, history, width, memory, independent, || {
                rate.sample().unwrap_or(true)
            });
            for index in checks {
                looked[index].0 = Look::Check;
            }
        }
        let mut observed = self
            .kept_observed
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::with_capacity(looked.len());
        for (look, work, stamps) in looked {
            if look == Look::Kept {
                for stamp in stamps {
                    if !observed
                        .iter()
                        .any(|existing| existing.key() == stamp.key())
                    {
                        observed.push(stamp);
                    }
                }
            }
            out.push((look, Some(ProgramWork(work))));
        }
        out
    }

    /// Verifies once right before any kept program row answers that no counted file held by
    /// `DataReads` (and no new/deleted counted file) changed while the build ran. On change,
    /// discards staged `kept_observed` stamps and returns `Err(reason)` so no program is reused.
    pub fn confirm_kept(&self) -> Result<(), String> {
        let reject = |why: String| {
            self.kept_observed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            Err(why)
        };
        let (Some(before_inputs), Some(before_files)) = (&self.before_inputs, &self.counted) else {
            return reject("pre-build counted files are unavailable".to_owned());
        };
        let refreshed =
            match before_inputs.refresh_counted(Instant::now() + Duration::from_secs(10)) {
                Ok(refreshed) => refreshed,
                Err(why) => return reject(why.0),
            };
        let Some((now_files, moved)) = refreshed else {
            return Ok(());
        };
        let reads = self
            .data_reads
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(reads) = reads.as_ref() {
            if let Some(path) = reads.first_change(before_files, &now_files, &moved) {
                return reject(format!("`{path}` changed while the build ran"));
            }
        } else if **before_files != now_files || !moved.is_empty() {
            return reject("counted files changed while the build ran".to_owned());
        }
        Ok(())
    }

    /// Records the start of every program about to run in one batched graph write.
    pub fn starts(&self, works: &[ProgramWork]) {
        if let Some(graph) = &self.graph {
            let raw: Vec<Work> = works.iter().map(|work| work.0.clone()).collect();
            graph.starts(&raw);
        }
    }

    /// Records the partitioned non-built data files that programs counted before tests ran, so
    /// `verdict_cache` can verify after the run that none of them changed meanwhile.
    pub fn set_data_reads(&self, reads: DataReads) {
        *self
            .data_reads
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(reads);
    }

    /// Marks one test program red immediately on the run graph.
    pub fn red(&self, case_id: &str) {
        self.reds.red(case_id);
    }

    /// Marks many test programs red in one batched write on the run graph.
    pub fn reds(&self, case_ids: &[String]) {
        self.reds.reds(case_ids);
    }

    /// Builds a green graph row for a passing program.
    pub fn make_row(&self, work: ProgramWork, facts: &Facts) -> Option<Row> {
        self.graph.as_ref().map(|graph| graph.row(work.0, facts))
    }

    /// Stages green program rows for `verdict_cache::Run::finish` to attach watch stamps and write.
    pub fn leave(&self, rows: Vec<Row>) {
        if rows.is_empty() {
            return;
        }
        self.rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(rows);
    }

    /// Records lines for `fastgate why`.
    pub fn tell(&self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }
        self.told
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(lines);
    }

    pub(crate) fn take_data_reads(&self) -> Option<DataReads> {
        self.data_reads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub(crate) fn take_kept_observed(&self) -> Vec<InputStamp> {
        std::mem::take(
            &mut *self
                .kept_observed
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    pub(crate) fn take_rows(&self) -> Vec<Row> {
        std::mem::take(&mut *self.rows.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(crate) fn told(&self) -> Vec<String> {
        std::mem::take(&mut *self.told.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
