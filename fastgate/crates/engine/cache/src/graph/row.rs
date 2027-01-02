//! One judged work, and the bytes that stand for all that its result rests on.

mod facts;
pub(super) mod scripts;

pub use facts::{Facts, RunFact};

use super::held::Held;
use super::numbers::{Kind, Role};
use super::work::{Work, first_half, print_of};
use crate::files::Files;
use crate::input::InputStamp;
use crate::key::feed;
use crate::ordinary::{CaseNames, Cases, PassCounts, VerdictKey, input_role, of_the_system};
use fastgate_graph::{Print, State};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a run asked of a work. Whoever looks for a result says it anew, and never takes it from what
/// is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    All,
    /// Some packages, tests or cases, in the asker's own words.
    Some(Vec<u8>),
}

/// How the tests were really built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Built {
    /// Nothing was built, or there is one way only.
    OneWay,
    /// The target's own packages.
    Alone,
    /// With a group, whose members and features these bytes stand for.
    Group(Vec<u8>),
}

impl Built {
    /// The words that a detail holds for it, and none for the one way.
    pub(super) fn words(&self) -> Option<Vec<u8>> {
        match self {
            Self::OneWay => None,
            Self::Alone => Some(ALONE.to_vec()),
            Self::Group(group) => Some([GROUP, &group[..]].concat()),
        }
    }

    pub(super) fn read(words: &[u8]) -> Option<Self> {
        let group = || words.strip_prefix(GROUP);
        match words == ALONE {
            true => Some(Self::Alone),
            false => group().map(|group| Self::Group(group.to_vec())),
        }
    }
}

const ALONE: &[u8] = b"alone";
const GROUP: &[u8] = b"group ";

/// How a work ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Green,
    Red,
    /// Red, and green at a later try. The red counts.
    Flaky,
}

/// Names in the roles that they have for a work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Things(pub(super) BTreeSet<(Role, Kind, Vec<u8>)>);

impl Things {
    /// The files, groups and facts the work under `key` holds.
    pub fn held(key: &VerdictKey, inputs: &[InputStamp], facts: &Facts) -> Self {
        let files = inputs
            .iter()
            .filter(|input| !(input.nothing_found() && input.key().0.is_absolute()))
            .map(|input| {
                let (path, kind) = input.key();
                (input_role(path, kind), Kind::File, bytes(path))
            });
        let counted = |part: &&String| {
            matches!(
                part.as_str(),
                "files" | "installed packages" | "ignored files"
            )
        };
        let groups = key.parts.keys().filter(counted);
        let groups = groups.map(|part| (Role::Counted, Kind::Group, part.clone().into_bytes()));
        let facts = facts.0.keys();
        let facts = facts.map(|name| (Role::Fact, Kind::Fact, name.clone().into_bytes()));
        Self(files.chain(groups).chain(facts).collect())
    }

    /// The cases of a test that passed, and those that it left out.
    pub fn cases(names: &CaseNames) -> Self {
        let mut found = Self::default();
        found.add(Role::Passed, Kind::Case, &names.passed);
        found.add(Role::Skipped, Kind::Case, &names.skipped);
        found
    }

    /// These and the cases that `failed`.
    #[must_use]
    pub fn and_failed<'t>(mut self, failed: impl IntoIterator<Item = &'t String>) -> Self {
        self.add(Role::Failed, Kind::Case, failed);
        self
    }

    /// These and the test `programs` that ran, as far as the runner names them. A case that belongs
    /// to one begins with its name.
    #[must_use]
    pub fn and_programs<'t>(mut self, programs: impl IntoIterator<Item = &'t String>) -> Self {
        self.add(Role::Ran, Kind::Program, programs);
        self
    }

    /// Each file keeps its role so a reused pass credits only those the tool read.
    pub fn checked(files: &CheckFiles) -> Self {
        let mut found = Self::default();
        found.add(Role::Covered, Kind::File, &files.covered);
        found.add(Role::LeftOut, Kind::File, &files.left_out);
        found.add(Role::Unreported, Kind::File, &files.unknown);
        found
    }

    fn add<'t>(&mut self, role: Role, kind: Kind, texts: impl IntoIterator<Item = &'t String>) {
        let texts = texts.into_iter().map(|text| text.clone().into_bytes());
        self.0.extend(texts.map(|text| (role, kind, text)));
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The supplied files, split by what the check reported.
#[derive(Default, Serialize, Deserialize)]
pub struct CheckFiles {
    pub covered: BTreeSet<String>,
    pub left_out: BTreeSet<String>,
    pub unknown: BTreeSet<String>,
}

impl CheckFiles {
    /// A native pass accounts for every supplied file, even if the tool named none.
    pub fn supplied(&self) -> usize {
        self.covered.len() + self.left_out.len() + self.unknown.len()
    }
}

/// Where a result comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    /// The run, as a person knows it.
    pub run: String,
    /// The numbers under which the history knows the work and what the result rests on.
    pub work: Option<i64>,
    pub evidence: Option<i64>,
    /// The checkout where this run ran, for checkout-bound queries such as `plan --changed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<[u8; 16]>,
}

/// What a run tells of a green that answers it, beside the list of what that found.
#[derive(Clone, Serialize, Deserialize)]
pub struct Verdict {
    /// Checks that contributed other packages to the Rust build that made this pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub built_with: Vec<String>,
    pub counts: PassCounts,
    /// What a later run compares with its own cases. `None` for a check, which names the files that it
    /// covered in the list.
    pub cases: Option<Cases>,
    /// For a green of some cases, the places of the filter's texts that took none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_over: Vec<usize>,
}

impl std::fmt::Debug for Verdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let PassCounts { passed, skipped } = self.counts;
        write!(f, "{passed} passed and {skipped} skipped")
    }
}

/// A file that a result rests on and that the work does not hold.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Rest {
    pub(super) role: Role,
    /// From the checkout's root, or the full path outside.
    pub(super) path: Vec<u8>,
    pub(super) digest: [u8; 32],
}

/// The files of a checkout, as one look found them.
#[derive(Clone)]
pub struct Over {
    /// Stands for the checkout.
    pub(super) checkout: Print,
    pub(super) files: Arc<Files>,
    pub(super) compare: Option<super::changes::Compare>,
}

impl Over {
    /// The checkout is that of the project at `root`.
    pub fn new(root: &Path, files: &Arc<Files>) -> Self {
        let real = fastgate_base::path::canonical(root).ok();
        Self {
            checkout: checkout(real.as_deref().unwrap_or(root)),
            files: Arc::clone(files),
            compare: None,
        }
    }

    /// Stands for all that the look read.
    pub(super) fn look(&self) -> Print {
        first_half(&self.files.whole())
    }
}

impl std::fmt::Debug for Over {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the files of {:?}", self.checkout)
    }
}

/// One judged work with all that is known of it.
#[derive(Debug, Clone)]
pub struct Row {
    pub(super) work: Work,
    pub(super) end: End,
    pub(super) asked: Asked,
    pub(super) built: Built,
    /// The names that the work holds, which its key has hashed.
    pub(super) holds: Things,
    pub(super) rests: BTreeSet<Rest>,
    /// Everything that the run found, also what was left out.
    pub(super) found: Things,
    /// Whether that is known to be all.
    pub(super) complete: bool,
    /// The checkout, when the result holds only there.
    pub(super) tied: Print,
    /// The parts of the work's key.
    pub(super) parts: BTreeMap<String, String>,
    pub(super) origin: Origin,
    pub(super) facts: Facts,
    pub(super) tools: super::changes::Tools,
    pub(super) verdict: Option<Verdict>,
    pub(super) scripts: Option<[u8; 32]>,
    pub(super) held: Option<Held>,
    /// What the files were that it ran over.
    pub(super) over: Option<Over>,
    /// Whether another process says later that it counts.
    pub(super) waits: bool,
}

impl Row {
    /// The work `work`, whose key is `key` and which ended as `end`. It rests on nothing beside its
    /// key until [`Row::rests_on`] says so.
    pub fn new(
        (work, key): (Work, &VerdictKey),
        end: End,
        (asked, built): (Asked, Built),
        (holds, found, complete): (Things, Things, bool),
        origin: Origin,
    ) -> Self {
        Self::from_parts(
            (work, key.parts.clone()),
            end,
            (asked, built),
            (holds, found, complete),
            origin,
        )
    }

    /// As [`Row::new`], for a work whose key parts come from its own key, such as a test program.
    pub fn from_parts(
        (work, parts): (Work, BTreeMap<String, String>),
        end: End,
        (asked, built): (Asked, Built),
        (holds, found, complete): (Things, Things, bool),
        origin: Origin,
    ) -> Self {
        Self {
            work,
            end,
            asked,
            built,
            holds,
            rests: BTreeSet::new(),
            found,
            complete,
            tied: Print::ABSENT,
            parts,
            origin,
            facts: Facts::default(),
            tools: Default::default(),
            verdict: None,
            scripts: None,
            held: None,
            over: None,
            waits: false,
        }
    }

    /// The work holds these facts.
    #[must_use]
    pub fn with_facts(mut self, facts: Facts) -> Self {
        self.facts = facts;
        self
    }

    /// The run looked at these files before the work ran.
    #[must_use]
    pub fn over(mut self, over: Over) -> Self {
        self.origin.checkout = Some(over.checkout.0);
        self.over = Some(over);
        self
    }

    /// A green that counts only once the owner of a service that it shared says that the service
    /// ended well. [`Written::waiting`](super::Written::waiting) is for that one.
    #[must_use]
    pub fn waits(mut self) -> Self {
        self.waits = true;
        self
    }

    /// What answers a later run from this green.
    #[must_use]
    pub fn with_verdict(mut self, verdict: Verdict) -> Self {
        self.verdict = Some(verdict);
        self
    }

    /// The build folder of the checkout at `root` holds the build of the tests while each of the files
    /// `signs` has the content of its digest.
    #[must_use]
    pub fn held_by(mut self, root: &Path, signs: &[(PathBuf, [u8; 32])]) -> Self {
        let real = fastgate_base::path::canonical(root).ok();
        self.held = Held::new(real.as_deref().unwrap_or(root), signs);
        self
    }

    /// The result of a run in the checkout at `root` also rests on what `built` and `opened` stamp:
    /// what its build read, and what its tests opened. Where its build read a file that another
    /// checkout can find in another place, the result holds only here.
    #[must_use]
    pub fn rests_on<'s>(
        mut self,
        root: &Path,
        built: impl IntoIterator<Item = &'s InputStamp>,
        opened: impl IntoIterator<Item = &'s InputStamp>,
    ) -> Self {
        let real = fastgate_base::path::canonical(root).ok();
        let physical = real.as_deref().unwrap_or(root);
        let built = built.into_iter().map(|stamp| (stamp, true));
        let opened = opened.into_iter().map(|stamp| (stamp, false));
        for (stamp, is_built) in built.chain(opened) {
            let (path, kind) = stamp.key();
            let own = path.strip_prefix(root).or(path.strip_prefix(physical));
            let path = own.unwrap_or(path);
            if path.is_absolute() && !of_the_system(path, physical) {
                self.tied = checkout(physical);
            }
            self.rests.insert(Rest {
                role: Role::beside(kind, is_built),
                path: bytes(path),
                digest: *stamp.digest(),
            });
        }
        self
    }

    /// Adds a retained JUnit report in fastgate's home, which every worktree of the home shares.
    pub fn with_report(mut self, report: &InputStamp) -> Self {
        let (path, _) = report.key();
        self.rests.insert(Rest {
            role: Role::Report,
            path: bytes(path),
            digest: *report.digest(),
        });
        self
    }

    pub fn work(&self) -> &Work {
        &self.work
    }

    /// The name of its target or check.
    pub fn target(&self) -> &str {
        &self.work.scope.name
    }

    /// Whether this row belongs to a single test program rather than a whole target or check.
    pub fn is_program(&self) -> bool {
        self.work.scope.is_program()
    }

    pub(super) fn state(&self) -> State {
        match self.end {
            End::Green => State::Green,
            End::Red => State::Red,
            End::Flaky => State::Flaky,
        }
    }

    /// Stands for what was asked for.
    pub(super) fn question(&self) -> Print {
        self.asked.print()
    }

    /// Stands for the work together with all that is known only after it ran.
    pub(super) fn proof(&self) -> Print {
        let mut hash = Sha256::new();
        feed(&mut hash, b"work", &self.work.print.0);
        feed_question(&mut hash, &self.asked);
        match &self.built {
            Built::OneWay => feed(&mut hash, b"built one way", b""),
            Built::Alone => feed(&mut hash, b"built alone", b""),
            Built::Group(group) => feed(&mut hash, b"built with a group", group),
        }
        feed(&mut hash, b"rests on", &self.rests.len().to_le_bytes());
        for rest in &self.rests {
            feed(&mut hash, b"role", &[rest.role as u8]);
            feed(&mut hash, b"path", &rest.path);
            feed(&mut hash, b"content", &rest.digest);
        }
        feed(&mut hash, b"found", &self.found.len().to_le_bytes());
        for (role, kind, text) in &self.found.0 {
            feed(&mut hash, &[*role as u8, *kind as u8], text);
        }
        feed(&mut hash, b"complete", &[u8::from(self.complete)]);
        // No run tells what a test or a check makes yet, which is something else than nothing.
        feed(&mut hash, b"made", b"not told");
        if let Some(scripts) = self.scripts {
            feed(&mut hash, b"build script outputs", &scripts);
        }
        feed(&mut hash, b"tied to", &self.tied.0);
        print_of(hash)
    }
}

impl Asked {
    /// What a stored result is found by, among those of its work.
    pub(super) fn print(&self) -> Print {
        let mut hash = Sha256::new();
        feed_question(&mut hash, self);
        print_of(hash)
    }
}

fn feed_question(hash: &mut Sha256, asked: &Asked) {
    match asked {
        Asked::All => feed(hash, b"asked for all", b""),
        Asked::Some(words) => feed(hash, b"asked for some", words),
    }
}

/// Stands for the checkout at `root`.
pub(super) fn checkout(root: &Path) -> Print {
    let mut hash = Sha256::new();
    feed(&mut hash, b"checkout", &bytes(root));
    print_of(hash)
}

fn bytes(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}
