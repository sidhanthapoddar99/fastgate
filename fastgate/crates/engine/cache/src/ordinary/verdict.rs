//! A portable verdict uses one immutable selector per input state.

use super::steady_names::steady_name;
use super::{
    Attempt, BoundLookup, Lookup, PassCounts, Receipt, Results, SampleRate, VerdictEvidence,
    checkout_id, feed, ignored, lookup, publish, recipe, unavailable,
};
use crate::Unkeyable;
use crate::declared::{Stamps, Whole};
use crate::input::{InputKind, InputStamp};
use crate::maintenance::{LockMode, with_ordinary};
use fastgate_base::hex;
use fastgate_store::{CaseKeys, Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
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
}

/// Which cases a pass proved, as digests that a later run compares with its own.
#[derive(Clone, Deserialize, Serialize)]
pub struct Cases {
    pub exact: String,
    /// The same without what moves in a name by itself. `None` when no name can move, and in a pass
    /// that an older version stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steady: Option<String>,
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

    pub fn lookup_verdict(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        stamps: &Stamps,
        sample: SampleRate,
    ) -> BoundLookup<VerdictPass> {
        let saved = self
            .receipt(&key.selector)
            .filter(|row| row.verdict.target == target);
        // The selector was made from the inputs, so a record under it is a pass over the same ones.
        let candidate = lookup::verified_receipt(saved, root, stamps);
        self.bind_lookup(target, candidate, |row| {
            let evidence = VerdictPass {
                origin: row.run_id,
                counts: row.counts,
                cases: Cases {
                    exact: row.verdict.cases,
                    steady: row.verdict.steady,
                },
                names: row.verdict.names,
                left_over: row.verdict.left_over,
            };
            if sample.choose() {
                Lookup::Sample(evidence)
            } else {
                Lookup::Hit(evidence)
            }
        })
    }

    /// Stores the pass `pass` proves for `key`, with the `artifacts` beside its inputs that must
    /// still match before it is reused.
    pub fn remember_verdict(
        &self,
        root: &Path,
        attempt: &Attempt,
        key: &VerdictKey,
        pass: VerdictPass,
        artifacts: Vec<InputStamp>,
    ) -> Result<(), Unkeyable> {
        attempt.check_store(self)?;
        let physical = fastgate_base::path::canonical(root).map_err(unavailable)?;
        let artifacts: Vec<_> = artifacts
            .into_iter()
            .map(|input| input.relative_to(root).relative_to(&physical))
            .collect();
        let artifact_checkout = artifacts
            .iter()
            .any(|stamp| {
                let (path, kind) = stamp.key();
                kind.is_compiled() && path.is_absolute() && !of_the_system(path, &physical)
            })
            .then(|| checkout_id(&physical));
        with_ordinary(&self.entry(&key.selector), LockMode::Shared, |path| {
            let marker =
                path.with_file_name(attempt.marker.file_name().expect("target marker name"));
            if lookup::disabled(&marker) {
                return Err(Unkeyable::new(
                    "the target's results cache is disabled".into(),
                ));
            }
            publish(
                path,
                Receipt {
                    selector: key.selector.clone(),
                    run_id: pass.origin,
                    saved: SystemTime::now().max(UNIX_EPOCH),
                    artifacts,
                    counts: pass.counts,
                    checkout: checkout_id(&physical),
                    artifact_checkout,
                    verdict: VerdictEvidence {
                        target: attempt.target.clone(),
                        cases: pass.cases.exact,
                        steady: pass.cases.steady,
                        names: pass.names,
                        left_over: pass.left_over,
                    },
                },
            )
        })
        .map_err(unavailable)?
    }

    /// Whether the checkout at `root` made the pass that `key` finds.
    pub fn made_in(&self, root: &Path, key: &VerdictKey) -> bool {
        let made = self.receipt(&key.selector).map(|row| row.checkout);
        made.zip(fastgate_base::path::canonical(root).ok())
            .is_some_and(|(made, root)| made == checkout_id(&root))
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

    /// When the pass that `key` finds was stored.
    pub fn saved(&self, key: &VerdictKey) -> Option<SystemTime> {
        self.receipt(&key.selector).map(|row| row.saved)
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

    pub fn confirm_verdict(&self, attempt: &Attempt) -> bool {
        attempt.check_store(self).is_ok()
            && with_ordinary(&attempt.marker, LockMode::Shared, |marker| {
                !lookup::disabled(marker)
            })
            .unwrap_or(false)
    }

    /// Confirms that the target is still enabled and that each compiled input the pass recorded
    /// is the same on the second look, whose stamps `stamps` holds. Returns those inputs.
    pub fn confirm_verdict_at(
        &self,
        root: &Path,
        key: &VerdictKey,
        attempt: &Attempt,
        stamps: &Stamps,
        require_local: bool,
    ) -> Result<Vec<InputStamp>, String> {
        let receipt = self
            .confirm_verdict(attempt)
            .then(|| self.receipt(&key.selector))
            .flatten()
            .ok_or(
                "the pass was deleted during the lookup, or the target's reuse was turned off",
            )?;
        if require_local
            && fastgate_base::path::canonical(root)
                .ok()
                .is_none_or(|root| checkout_id(&root) != receipt.checkout)
        {
            return Err("the pass belongs to a different checkout".into());
        }
        let mut artifacts = receipt.artifacts;
        artifacts.retain(|stamp| stamp.key().1.is_compiled());
        lookup::verify_artifacts(root, stamps, artifacts.clone()).map_err(|refusal| refusal.why)?;
        Ok(artifacts)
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
        self.keyed_inputs_with_global(scope, shared, None)
    }

    /// The caller may key a machine file by its common settings when it keys
    /// the remaining settings per consumer. Still watch the complete file.
    pub fn keyed_inputs_with_global<'a>(
        &'a self,
        scope: VerdictScope<'a>,
        shared: SharedParts<'_>,
        global: Option<&(PathBuf, [u8; 32])>,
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
        parts.extend(input_parts(keys, root, inputs, configs, global));
        // A target that declares its inputs has none of these parts, so its pass never answers for
        // one that sees the whole checkout.
        for (name, digest) in whole.iter().flat_map(|whole| whole.parts()) {
            let digest = Sha256::new_with_prefix(digest);
            parts.insert(name.into(), part_hex(keys, digest));
        }
        if !facts.is_empty() {
            fact_parts(&mut parts, keys, facts, root);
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
        let mut selector = Sha256::new();
        feed(&mut selector, b"format", FORMAT.as_bytes());
        feed(&mut selector, b"target", target.as_bytes());
        for (name, value) in &parts {
            feed(&mut selector, name.as_bytes(), value.as_bytes());
        }
        VerdictKey {
            target: target.to_owned(),
            selector: part_hex(self.keys, selector),
            parts,
            environment: self.environment.clone(),
        }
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

/// One part for each [`category`] that holds any of `inputs`.
fn input_parts(
    keys: &CaseKeys,
    root: &Path,
    inputs: &[InputStamp],
    configs: &[PathBuf],
    global: Option<&(PathBuf, [u8; 32])>,
) -> Vec<(String, String)> {
    // Each config's path as an input names it, worked out once for every input.
    let configs: Vec<&Path> = configs
        .iter()
        .map(|config| config.strip_prefix(root).unwrap_or(config))
        .collect();
    let mut stamps = BTreeMap::<_, Sha256>::new();
    for input in inputs {
        let (path, kind) = input.key();
        let hash = stamps.entry(category(path, kind, &configs)).or_default();
        feed(hash, b"path", path.as_os_str().as_encoded_bytes());
        feed(hash, b"kind", kind.name().as_bytes());
        let digest = global
            .filter(|(file, _)| file == path)
            .map_or_else(|| input.digest(), |(_, digest)| digest);
        feed(hash, b"digest", digest);
    }
    stamps
        .into_iter()
        .map(|(name, hash)| (String::from(name), part_hex(keys, hash)))
        .collect()
}

/// Keep service changes visible by name without changing other targets' key bytes.
fn fact_parts(
    parts: &mut BTreeMap<String, String>,
    keys: &CaseKeys,
    facts: &[(String, String)],
    root: &Path,
) {
    let mut tools = Sha256::new();
    let mut any = false;
    for (name, value) in facts {
        if name.starts_with("resource ") || name == ignored::STEPS {
            parts.insert(name.clone(), part_hex(keys, Sha256::new_with_prefix(value)));
        } else {
            any = true;
            feed(&mut tools, b"fact", name.as_bytes());
            recipe::value(&mut tools, b"value", std::ffi::OsStr::new(value), root);
        }
    }
    if any {
        parts.insert("toolchain".into(), part_hex(keys, tools));
    }
}

/// For the name of each stored pass that was read, whether it is one of a given target. No two
/// targets have a pass of one name.
pub(super) type Owned = HashMap<OsString, bool>;

/// Reads each pass in `folder` that `known` does not name, to tell whether it is one of `target`.
pub(super) fn owned(folder: &Path, target: &str, known: &Owned) -> io::Result<Owned> {
    let mut found = Owned::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        let pass = name
            .to_str()
            .is_some_and(crate::maintenance::automatic::pass);
        if pass
            && !known.contains_key(&name)
            && let Some(row) = super::read::<Receipt>(&folder.join(&name)).hint()
        {
            found.insert(name, row.verdict.target == target);
        }
    }
    Ok(found)
}

/// Deletes every stored pass of `target`. The caller holds the folder's lock, and read what
/// `known` holds before it took it, because thousands of passes take long to read.
pub(super) fn purge(folder: &Path, target: &str, known: &Owned) -> io::Result<()> {
    let since = owned(folder, target, known)?;
    for (name, _) in known.iter().chain(&since).filter(|(_, own)| **own) {
        let path = folder.join(name);
        let len = match fs::symlink_metadata(&path) {
            Ok(entry) => entry.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        fs::remove_file(path)?;
        crate::maintenance::automatic::removed(folder, len);
    }
    Ok(())
}

/// The part an input of `kind` at `path` joins, where `configs` are the config files' paths as an
/// input names them.
fn category(path: &Path, kind: InputKind, configs: &[&Path]) -> &'static str {
    if configs.contains(&path) {
        "configuration"
    } else if matches!(kind, InputKind::Executable | InputKind::NativeContent) {
        "tools"
    } else if path.ends_with("node_modules/.package-lock.json") {
        "install marker"
    } else if crate::declared::settings(path) {
        "lockfiles and tool settings"
    } else {
        "declared inputs"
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
