//! A portable verdict uses one immutable selector per input state.

use super::steady_names::steady_name;
use super::{PassCounts, Results, checkout_id, feed, recipe};
use crate::Unkeyable;
use crate::declared::Whole;
use crate::graph::Role;
use crate::input::{InputKind, InputStamp};
use crate::maintenance::{LockMode, with_ordinary};
use fastgate_base::hex;
use fastgate_store::{CaseKeys, Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

// Only this protocol uses this format. Changing what a pass proves requires a new format,
// regardless of the product version on disk.
const FORMAT: &str = "declared-verdict-v10";
/// The part of a key that names the filter of a run. It says what the run asks of the target, and
/// nothing of the target.
pub(super) const CHOSEN: &str = "chosen cases";
/// Where a system and its package managers keep headers and libraries, under one path for every
/// checkout of the machine.
const SYSTEM: [&str; 10] = [
    "/usr",
    "/lib",
    "/lib64",
    "/opt",
    "/nix/store",
    "/Library",
    "/System",
    "/Applications",
    r"C:\Program Files",
    r"C:\Program Files (x86)",
];

#[derive(Clone, Deserialize, Serialize)]
pub struct VerdictKey {
    /// The target that the key is for.
    pub(super) target: String,
    pub selector: String,
    pub parts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
    /// Per-recipe digests and non-recipe toolchain digest, carried beside `parts` so recipe
    /// changes name the recipe without altering pass keys. Empty when no recipe fact is present.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub facts: BTreeMap<String, String>,
}

impl VerdictKey {
    /// The target that the key is for.
    pub fn target(&self) -> &str {
        &self.target
    }

    /// Feeds all that the key holds, and no mark of a failure or a start, which stand in the
    /// selector alone.
    pub(crate) fn feed_whole(&self, hash: &mut Sha256) {
        feed(hash, b"format", FORMAT.as_bytes());
        feed(hash, b"target", self.target.as_bytes());
        for (name, value) in &self.parts {
            feed(hash, name.as_bytes(), value.as_bytes());
        }
    }
}

/// Which cases a pass proved, as digests that a later run compares with its own.
#[derive(Clone, Deserialize, Serialize)]
pub struct Cases {
    pub exact: String,
    /// The same without what moves in a name by itself. `None` when no name can move, and in a pass
    /// that an older version stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) steady: Option<String>,
}

impl Cases {
    /// The cases of a pass that names them another way, such as a check that covers files.
    pub fn named(exact: String) -> Self {
        Self {
            exact,
            steady: None,
        }
    }

    /// Whether both are the same cases, but for what moves in a name by itself.
    pub fn same(&self, other: &Self) -> bool {
        self.exact == other.exact || (self.steady.is_some() && self.steady == other.steady)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct VerdictPass {
    pub origin: String,
    pub counts: PassCounts,
    pub cases: Cases,
    /// What finds the names of the cases, for a pass of all of them. `None` when they cannot tell
    /// which cases a filter takes.
    #[serde(deserialize_with = "Option::deserialize")]
    pub names: Option<String>,
    /// For a pass of some cases, the places of the filter's texts that took none, in the filter's
    /// own order.
    pub left_over: Vec<usize>,
}

impl VerdictPass {
    pub fn new(origin: impl Into<String>, counts: PassCounts, cases: Cases) -> Self {
        Self {
            origin: origin.into(),
            counts,
            cases,
            names: None,
            left_over: Vec::new(),
        }
    }
}

/// What one run of a target is keyed by, besides its scope and name.
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Default))]
pub struct KeyedRun<'a> {
    pub action: &'a [OsString],
    /// Canonical encoding of the target's effective settings, hashed as its own `settings` part.
    pub settings: &'a [u8],
    pub environment: &'a [(OsString, OsString)],
    pub configs: &'a [PathBuf],
    pub inputs: &'a [InputStamp],
    /// The files of the checkout that the target counts.
    pub whole: Option<&'a Whole>,
    /// Named values no file holds, in a stable order.
    pub facts: &'a [(String, String)],
}

/// What every key of one target at one moment is keyed by alike: all of a [`KeyedRun`] but its
/// action and settings, which differ between the target's builds.
#[derive(Clone, Copy)]
pub struct SharedParts<'a> {
    pub environment: &'a [(OsString, OsString)],
    pub configs: &'a [PathBuf],
    pub inputs: &'a [InputStamp],
    /// The files of the checkout that the target counts.
    pub whole: Option<&'a Whole>,
    /// Named values no file holds, in a stable order.
    pub facts: &'a [(String, String)],
}

/// The parts of [`SharedParts`], each hashed once, from which every build of the target gets its
/// key by adding its own action and settings.
pub struct KeyedInputs<'a> {
    keys: &'a CaseKeys,
    root: &'a Path,
    parts: BTreeMap<String, String>,
    /// The hash of each variable by itself, which a note compares.
    environment: BTreeMap<String, String>,
    /// Per-recipe and plain-toolchain hashes carried beside `parts` for note diffs.
    facts: BTreeMap<String, String>,
}

#[derive(Clone, Copy)]
pub struct VerdictScope<'a> {
    pub root: &'a Path,
    pub common_git_dir: &'a Path,
    pub project_prefix: &'a str,
}

impl Results {
    pub fn open_verdict(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        Self::open_writable(home, project)
    }

    /// Only the first writer for this physical checkout reports the advisory.
    /// The empty marker holds no input text and never participates in a pass.
    pub fn claim_input_warning(&self, root: &Path) -> bool {
        let Ok(root) = fastgate_base::path::canonical(root) else {
            return false;
        };
        let marker = self
            .folder
            .join(format!("input-warning-{}", checkout_id(&root)));
        with_ordinary(&marker, LockMode::Shared, |path| {
            fs::File::create_new(path).is_ok()
        })
        .unwrap_or(false)
    }

    /// What a pass keeps of `cases`, each with how it ended.
    pub fn verdict_cases<'a>(&self, cases: impl IntoIterator<Item = &'a str>) -> Cases {
        let cases: Vec<_> = cases.into_iter().collect();
        let steady: Vec<_> = cases.iter().map(|case| steady_name(case)).collect();
        let moves = steady.iter().any(|name| matches!(name, Cow::Owned(_)));
        Cases {
            steady: moves.then(|| self.digest_of(steady.iter().map(|name| &**name))),
            exact: self.digest_of(cases.into_iter()),
        }
    }

    fn digest_of<'a>(&self, cases: impl Iterator<Item = &'a str>) -> String {
        let mut cases: Vec<_> = cases.collect();
        cases.sort_unstable();
        let mut hash = Sha256::new();
        for case in cases {
            feed(&mut hash, b"case", case.as_bytes());
        }
        hex::encode(self.keys.for_result(&hash.finalize().into()))
    }

    /// The key of a run whose language also named facts no file holds, such as the compiler's
    /// own version report. Facts join the key as their own part, with checkout paths in them
    /// written relative to the checkout, so the same toolchain keys alike in every worktree.
    pub fn verdict_key(
        &self,
        scope: VerdictScope<'_>,
        target: &str,
        run: KeyedRun<'_>,
    ) -> VerdictKey {
        let KeyedRun {
            action,
            settings,
            environment,
            configs,
            inputs,
            whole,
            facts,
        } = run;
        let shared = SharedParts {
            environment,
            configs,
            inputs,
            whole,
            facts,
        };
        let hashed = self.keyed_inputs(scope, shared);
        hashed.key(target, action, settings, &[])
    }

    /// Hashes once what every key of one target at one moment holds alike, so that each of its
    /// builds hashes only its own action and settings.
    pub fn keyed_inputs<'a>(
        &'a self,
        scope: VerdictScope<'a>,
        shared: SharedParts<'_>,
    ) -> KeyedInputs<'a> {
        let SharedParts {
            environment,
            configs,
            inputs,
            whole,
            facts,
        } = shared;
        let (keys, root) = (&self.keys, scope.root);
        let (environment_part, environment) = environment_parts(keys, environment, root);
        let mut parts: BTreeMap<String, String> = BTreeMap::new();
        parts.insert("repository scope".into(), repository_part(keys, scope));
        parts.insert("environment".into(), environment_part);
        parts.extend(input_parts(keys, root, inputs, configs));
        // A target that declares its inputs has none of these parts, so its pass never answers for
        // one that sees the whole checkout.
        for (name, digest) in whole.iter().flat_map(|whole| whole.parts()) {
            let digest = Sha256::new_with_prefix(digest);
            parts.insert(name.into(), part_hex(keys, digest));
        }
        let mut named_facts = BTreeMap::new();
        if !facts.is_empty() {
            named_facts = fact_parts(&mut parts, keys, facts, root);
        }
        let mut platform = Sha256::new();
        let triple = env!("FASTGATE_CACHE_TARGET").as_bytes();
        feed(&mut platform, b"target triple", triple);
        parts.insert("platform".into(), part_hex(keys, platform));
        KeyedInputs {
            keys,
            root,
            parts,
            environment,
            facts: named_facts,
        }
    }
}

impl KeyedInputs<'_> {
    /// The key of the build of `target` that runs `action`, with `settings`, the canonical
    /// encoding of its effective settings, as its own `settings` part when there are any. So is
    /// `chosen`, the encoding of the filter that the run keeps to, when it has one.
    pub fn key(
        &self,
        target: &str,
        action: &[OsString],
        settings: &[u8],
        chosen: &[u8],
    ) -> VerdictKey {
        // No part that every build shares has one of these names, so they add to them and replace
        // none.
        let mut parts = self.parts.clone();
        let mut arguments = Sha256::new();
        for word in action {
            recipe::value(&mut arguments, b"argument", word, self.root);
        }
        parts.insert("action".into(), part_hex(self.keys, arguments));
        if !settings.is_empty() {
            let mut settings_hash = Sha256::new();
            feed(&mut settings_hash, b"settings", settings);
            parts.insert("settings".into(), part_hex(self.keys, settings_hash));
        }
        if !chosen.is_empty() {
            let mut chosen_hash = Sha256::new();
            feed(&mut chosen_hash, b"chosen cases", chosen);
            parts.insert(CHOSEN.into(), part_hex(self.keys, chosen_hash));
        }
        let mut key = VerdictKey {
            target: target.to_owned(),
            selector: String::new(),
            parts,
            environment: self.environment.clone(),
            facts: self.facts.clone(),
        };
        let mut selector = Sha256::new();
        key.feed_whole(&mut selector);
        key.selector = part_hex(self.keys, selector);
        key
    }
}

/// `hash` under the home's case key, as a key holds each of its parts and its selector.
fn part_hex(keys: &CaseKeys, hash: Sha256) -> String {
    hex::encode(keys.for_result(&hash.finalize().into()))
}

/// The part that names the repository's shared Git directory and the project's place in it.
fn repository_part(keys: &CaseKeys, scope: VerdictScope<'_>) -> String {
    let mut repository = Sha256::new();
    let git_dir = scope.common_git_dir.as_os_str().as_encoded_bytes();
    feed(&mut repository, b"Git directory", git_dir);
    feed(
        &mut repository,
        b"project prefix",
        scope.project_prefix.as_bytes(),
    );
    part_hex(keys, repository)
}

/// The `environment` part, and the hash of each variable by itself.
fn environment_parts(
    keys: &CaseKeys,
    environment: &[(OsString, OsString)],
    root: &Path,
) -> (String, BTreeMap<String, String>) {
    let mut all = Sha256::new();
    let mut each = BTreeMap::new();
    for (name, value) in environment {
        feed(&mut all, b"name", name.as_encoded_bytes());
        recipe::value(&mut all, b"value", value, root);
        let mut item = Sha256::new();
        feed(&mut item, b"name", name.as_encoded_bytes());
        recipe::value(&mut item, b"value", value, root);
        each.insert(name.to_string_lossy().into_owned(), part_hex(keys, item));
    }
    (part_hex(keys, all), each)
}

/// One part for each [`Role::part`] that holds any of `inputs`.
fn input_parts(
    keys: &CaseKeys,
    root: &Path,
    inputs: &[InputStamp],
    configs: &[PathBuf],
) -> Vec<(String, String)> {
    // Each config's path as an input names it, worked out once for every input. A project can have
    // a hundred of them, and each target counts them all.
    let configs: HashSet<&Path> = configs
        .iter()
        .map(|config| config.strip_prefix(root).unwrap_or(config))
        .collect();
    let mut stamps = BTreeMap::<_, Sha256>::new();
    for input in inputs {
        let (path, kind) = input.key();
        let part = input_role(path, kind, &configs).part();
        let hash = stamps.entry(part).or_default();
        feed(hash, b"path", path.as_os_str().as_encoded_bytes());
        feed(hash, b"kind", kind.name().as_bytes());
        feed(hash, b"digest", input.digest());
    }
    stamps
        .into_iter()
        .map(|(name, hash)| (String::from(name), part_hex(keys, hash)))
        .collect()
}

impl Results {
    /// The hash of one recipe's `value`, as `fact_parts` keeps it beside the key.
    pub fn fact_part_hex(&self, value: &str) -> String {
        part_hex(&self.keys, Sha256::new_with_prefix(value))
    }
}

/// Keep service changes visible by name without changing other targets' key bytes.
/// When any recipe fact is present, also returns per-recipe hashes plus the non-recipe
/// toolchain hash beside `parts` so diffs name each recipe without moving pass keys.
fn fact_parts(
    parts: &mut BTreeMap<String, String>,
    keys: &CaseKeys,
    facts: &[(String, String)],
    root: &Path,
) -> BTreeMap<String, String> {
    let mut tools = Sha256::new();
    let mut any = false;
    let has_recipe = facts.iter().any(|(name, _)| name.starts_with("recipe "));
    let mut plain_tools = Sha256::new();
    let mut any_plain = false;
    let mut named = BTreeMap::new();
    for (name, value) in facts {
        if name.starts_with("resource ") {
            parts.insert(name.clone(), part_hex(keys, Sha256::new_with_prefix(value)));
        } else {
            any = true;
            feed(&mut tools, b"fact", name.as_bytes());
            recipe::value(&mut tools, b"value", std::ffi::OsStr::new(value), root);
            if has_recipe {
                if name.starts_with("recipe ") {
                    named.insert(name.clone(), part_hex(keys, Sha256::new_with_prefix(value)));
                } else {
                    any_plain = true;
                    feed(&mut plain_tools, b"fact", name.as_bytes());
                    recipe::value(
                        &mut plain_tools,
                        b"value",
                        std::ffi::OsStr::new(value),
                        root,
                    );
                }
            }
        }
    }
    if any {
        parts.insert("toolchain".into(), part_hex(keys, tools));
    }
    if has_recipe && any_plain {
        named.insert("toolchain".into(), part_hex(keys, plain_tools));
    }
    named
}

/// What an input of `kind` at `path` is to its target, where `configs` are the config files' paths as
/// an input names them. It says which part of the key the input joins.
pub(crate) fn input_role(path: &Path, kind: InputKind, configs: &HashSet<&Path>) -> Role {
    if configs.contains(path) {
        Role::Config
    } else if kind == InputKind::Named {
        Role::Named
    } else if matches!(kind, InputKind::Executable | InputKind::NativeContent) {
        Role::Tool
    } else if path.ends_with("node_modules/.package-lock.json") {
        Role::InstallMarker
    } else if crate::declared::settings(path) {
        Role::ToolSettings
    } else {
        Role::Declared
    }
}

/// Whether a build in any other checkout finds `path` in the same place. Near the checkout it may
/// have been found by the way from there, which leads elsewhere from another one.
pub fn of_the_system(path: &Path, checkout: &Path) -> bool {
    let mut folders = SYSTEM.iter().map(Path::new);
    folders.any(|folder| path.starts_with(folder) && !checkout.starts_with(folder))
}

#[test]
fn only_a_systems_own_folders_are_the_same_for_every_checkout() {
    let system = |path, checkout| of_the_system(Path::new(path), Path::new(checkout));
    assert!(system("/usr/include/stdio.h", "/home/me/one"));
    assert!(!system("/home/me/shared/x.h", "/home/me/one"));
    assert!(
        !system("/opt/shared/x.h", "/opt/one"),
        "beside the checkout"
    );
    assert!(system("/usr/include/stdio.h", "/opt/one"));
    assert!(!system("/usrlocal/x.h", "/home/me/one"));
}
