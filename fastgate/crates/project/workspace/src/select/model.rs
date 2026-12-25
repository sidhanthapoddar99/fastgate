//! The selection model: ordered ownership rules, groups and targets, each with the place it was written.
//!
//! The config loader builds a [`Model`] and this crate validates it. A name in `owner`, `reaches`,
//! `selects` or `covered_by` must name a target or a group, or be [`DEFAULT_SET`]. Globs are
//! compiled with `/` as a literal separator: `*` stays inside one folder and `**` is a whole path
//! component.

use fastgate_diag::Location;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The name that stands for every target whose selection is [`SelectionKind::Default`].
pub const DEFAULT_SET: &str = "@default";

/// Everything selection needs from a project's config.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Model {
    pub fastignore: crate::config::FastIgnore,
    /// Ordered explicit rules followed by the independently matched boundaries.
    pub rules: Vec<Rule>,
    /// Owners that are not targets, by name.
    pub groups: BTreeMap<String, Group>,
    /// Targets, by name. A name is either a target or a group, never both.
    pub targets: BTreeMap<String, Target>,
    /// Each target that runs others in its place, with those, its parts.
    pub parts: BTreeMap<String, Vec<String>>,
    /// Untracked paths that never count as changed, such as installer output.
    pub ignore_untracked: Vec<Pattern>,
    /// The project paths each test database that a target names is built and served from, by the
    /// database's name.
    pub databases: BTreeMap<String, DatabasePaths>,
}

impl Model {
    /// The names a run of `target` can be asked by: its own, and each target it is a part of.
    pub fn run_as<'a>(&'a self, target: &'a str) -> impl Iterator<Item = &'a str> {
        let holds = move |parts: &Vec<String>| parts.iter().any(|part| part == target);
        let wholes = self.parts.iter().filter(move |(_, parts)| holds(parts));
        std::iter::once(target).chain(wholes.map(|(name, _)| name.as_str()))
    }
}

/// The project paths a test database is built and served from. A change to one selects every
/// target on the database, wherever the path lies and whoever owns it, also when the file was
/// added or deleted. The database's state holds their content in each target's pass key.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabasePaths {
    /// The database's `inputs`, matched as the broker matches them when it hashes the template's
    /// files: [`fastgate_base::glob::path`], `/` a literal separator.
    pub globs: Vec<Pattern>,
    /// The words of its build and hook commands that can name a project file, each as a path
    /// relative to the project root, matched whole and never as a glob.
    pub files: Vec<Pattern>,
}

/// One glob and where it was written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pattern {
    pub glob: String,
    pub source: Location,
}

impl DatabasePaths {
    /// All of them as globs from the project root.
    pub(super) fn patterns(&self) -> impl Iterator<Item = Pattern> {
        let files = self.files.iter().map(|file| Pattern {
            glob: exact(&file.glob),
            source: file.source.clone(),
        });
        self.globs.iter().cloned().chain(files)
    }
}

/// The glob that names the file `path` and no other.
pub fn exact(path: &str) -> String {
    let one = |char: char| match matches!(char, '*' | '?' | '[' | '{' | '\\') {
        true => format!("[{char}]"),
        false => char.to_string(),
    };
    path.chars().map(one).collect()
}

impl Pattern {
    pub fn in_file(glob: String, file: &std::path::Path) -> Self {
        Self {
            glob,
            source: Location::file(file),
        }
    }
}

/// A name in `reaches`, `selects`, `covered_by` or `follows`, and where it was written. Layers merge, so
/// the place of the list's owner may be in another file than the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    pub source: Location,
}

/// Every matching boundary contributes, even if another one also matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleOrigin {
    Explicit,
    Boundary {
        name: String,
        ignore: Vec<String>,
        include: Vec<String>,
        /// Whether documentation counts in this boundary.
        docs: crate::config::keys::boundaries::Docs,
    },
}

/// What a matched path does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleAction {
    /// The path belongs to this target or group.
    Owner(String),
    /// The path is read by no check, such as documentation. A target's `reads` still select it.
    Ignore,
}

/// One ownership rule. A path matches when one of `paths` matches it and none of `except` does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub paths: Vec<Pattern>,
    pub except: Vec<Pattern>,
    pub action: RuleAction,
    pub origin: RuleOrigin,
    /// Where the rule itself was written.
    pub source: Location,
}

/// An owner that is not a target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub edges: GroupEdges,
    pub description: Option<String>,
    pub source: Location,
}

/// A group either reaches names, which are followed until nothing new is added, or selects
/// targets directly, which are not followed further. Never both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEdges {
    Reaches(Vec<Name>),
    Selects(Vec<Name>),
}

/// The gate rung a target belongs to.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Deserialize, Serialize,
)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Rung {
    Lint,
    Format,
    Typecheck,
    #[default]
    Test,
    // A project's own check of the tree, such as a layout rule, run in the gate's check rung.
    Check,
}

impl Rung {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Format => "format",
            Self::Typecheck => "typecheck",
            Self::Test => "test",
            Self::Check => "check",
        }
    }

    /// When the gate comes to it. The gate ends the checks of one turn before it starts the next.
    pub const fn turn(self) -> u8 {
        match self {
            Self::Lint | Self::Format => 0,
            Self::Typecheck => 1,
            Self::Test => 2,
            Self::Check => 3,
        }
    }
}

/// Which runs include a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[cfg_attr(
    feature = "schema",
    derive(schemars::JsonSchema),
    schemars(rename = "Selection")
)]
#[serde(rename_all = "kebab-case")]
pub enum SelectionKind {
    /// In the full run, and selected by changes.
    #[default]
    Default,
    /// Selected by changes, but not part of the full run.
    Affected,
    /// Only by name: never selected by changes, never in the full run.
    OptIn,
}

/// The tier a target runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Tier {
    #[default]
    Fast,
    Heavy,
}

/// A target: one check fastgate can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub rung: Rung,
    pub selection: SelectionKind,
    pub tier: Tier,
    /// Names this target's own changes reach, followed until nothing new is added.
    pub reaches: Vec<Name>,
    /// Paths that select this target directly, whatever their owner, even when a rule ignores them.
    pub reads: Vec<Pattern>,
    /// Files or globs of files the target writes again during its run. Each is an input that
    /// selects it, as one of its `reads` does.
    pub rewrites: Vec<Pattern>,
    /// The test database the target's cases run on, a key of [`Model::databases`].
    pub database: Option<String>,
    /// Targets that run this one's work too. When one of them is selected, this one is not run,
    /// and the plan keeps it as covered, with its own reasons.
    pub covered_by: Vec<Name>,
    /// For a lint, format or typecheck target: the targets and groups whose selection selects it,
    /// such as the test target of the folder it lints. A check unit of another rung follows what
    /// the changes select, so the test plan stays as it is. Empty for a test target.
    pub follows: Vec<Name>,
    /// What the steps it needs and the resources it uses are made from, inside the checkout. A
    /// changed one selects it.
    pub made_from: Vec<Pattern>,
    pub description: Option<String>,
    /// Where the target's table was written.
    pub source: Location,
}

impl Target {
    /// What the target reads beside its boundary: its `reads` globs, then its `rewrites` globs.
    pub fn inputs(&self) -> impl Iterator<Item = &Pattern> {
        self.reads.iter().chain(&self.rewrites)
    }
}
