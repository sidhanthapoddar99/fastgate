//! A portable verdict uses one immutable selector per input state.

use super::{
    Attempt, BoundLookup, Lookup, PassCounts, Receipt, Results, SampleRate, VerdictEvidence,
    checkout_id, feed, lookup, publish, recipe, unavailable,
};
use crate::Unkeyable;
use crate::declared::{Stamps, Whole};
use crate::input::{InputKind, InputStamp};
use crate::maintenance::{LockMode, with_ordinary};
use fastgate_base::hex;
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

// Only this protocol uses this format. Changing what a pass proves requires a new format,
// regardless of the product version on disk.
const FORMAT: &str = "declared-verdict-v8";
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
    pub selector: String,
    pub parts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
}

pub struct VerdictPass {
    pub origin: String,
    pub counts: PassCounts,
    pub cases: String,
}

/// What one run of a target is keyed by, besides its scope and name.
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Default))]
pub struct KeyedRun<'a> {
    pub action: &'a [OsString],
    /// Canonical encoding of the target's effective settings, hashed as its own `settings` part.
    pub settings: &'a [u8],
    pub environment: &'a [(OsString, OsString)],
    pub configs: &'a [std::path::PathBuf],
    pub inputs: &'a [InputStamp],
    /// The whole checkout, for a target that declares no inputs.
    pub whole: Option<&'a Whole>,
    /// Named values no file holds, in a stable order.
    pub facts: &'a [(String, String)],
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
                cases: row.verdict.cases,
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
                return Err(Unkeyable("the target's results cache is disabled".into()));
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
                        cases: pass.cases,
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

    /// Whether a run stored the pass that `key` finds at or after the time `when`.
    pub fn stored_since(&self, key: &VerdictKey, when: SystemTime) -> bool {
        let pass = self.receipt(&key.selector);
        pass.is_some_and(|row| row.saved >= when)
    }

    pub fn verdict_cases<'a>(&self, cases: impl IntoIterator<Item = &'a str>) -> String {
        let mut cases: Vec<_> = cases.into_iter().collect();
        cases.sort_unstable();
        let mut hash = Sha256::new();
        for case in cases {
            feed(&mut hash, b"case", case.as_bytes());
        }
        hex::encode(self.keys.for_result(&hash.finalize().into()))
    }

    pub fn confirm_verdict(&self, attempt: &Attempt) -> bool {
        attempt.check_store(self).is_ok()
            && with_ordinary(&attempt.marker, LockMode::TryShared, |marker| {
                !lookup::disabled(marker)
            })
            .unwrap_or(false)
    }

    /// Confirms that the target is still enabled and that each compiled input the pass recorded
    /// is the same on the second look, whose stamps `stamps` holds.
    pub fn confirm_verdict_at(
        &self,
        root: &Path,
        key: &VerdictKey,
        attempt: &Attempt,
        stamps: &Stamps,
    ) -> Result<(), String> {
        let receipt = self
            .confirm_verdict(attempt)
            .then(|| self.receipt(&key.selector))
            .flatten()
            .ok_or("the cache generation changed during lookup")?;
        let mut artifacts = receipt.artifacts;
        artifacts.retain(|stamp| stamp.key().1.is_compiled());
        lookup::verify_artifacts(root, stamps, artifacts)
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
        let root = scope.root;
        let hash = |h: Sha256| hex::encode(self.keys.for_result(&h.finalize().into()));
        let mut parts: BTreeMap<String, String> = BTreeMap::new();
        let mut repository = Sha256::new();
        feed(
            &mut repository,
            b"Git directory",
            scope.common_git_dir.as_os_str().as_encoded_bytes(),
        );
        feed(
            &mut repository,
            b"project prefix",
            scope.project_prefix.as_bytes(),
        );
        parts.insert("repository scope".into(), hash(repository));
        let mut arguments = Sha256::new();
        for word in action {
            recipe::value(&mut arguments, b"argument", word, root);
        }
        parts.insert("action".into(), hash(arguments));
        if !settings.is_empty() {
            let mut settings_hash = Sha256::new();
            feed(&mut settings_hash, b"settings", settings);
            parts.insert("settings".into(), hash(settings_hash));
        }
        let mut env = Sha256::new();
        let mut environment_hashes = BTreeMap::new();
        for (name, value) in environment {
            feed(&mut env, b"name", name.as_encoded_bytes());
            recipe::value(&mut env, b"value", value, root);
            let mut item = Sha256::new();
            feed(&mut item, b"name", name.as_encoded_bytes());
            recipe::value(&mut item, b"value", value, root);
            environment_hashes.insert(name.to_string_lossy().into_owned(), hash(item));
        }
        parts.insert("environment".into(), hash(env));
        let mut stamps = BTreeMap::<_, Sha256>::new();
        for input in inputs {
            let (path, kind) = input.key();
            let category = category(root, path, kind, configs);
            let hash = stamps.entry(category).or_default();
            feed(hash, b"path", path.as_os_str().as_encoded_bytes());
            feed(hash, b"kind", format!("{kind:?}").as_bytes());
            feed(hash, b"digest", input.digest());
        }
        parts.extend(
            stamps
                .into_iter()
                .map(|(name, digest)| (name.into(), hash(digest))),
        );
        // A target that declares its inputs has none of these parts, so its pass never answers for
        // one that sees the whole checkout.
        for (name, digest) in whole.iter().flat_map(|whole| whole.parts()) {
            parts.insert(name.into(), hash(Sha256::new_with_prefix(digest)));
        }
        if !facts.is_empty() {
            let mut toolchain = Sha256::new();
            for (name, value) in facts {
                feed(&mut toolchain, b"fact", name.as_bytes());
                recipe::value(&mut toolchain, b"value", std::ffi::OsStr::new(value), root);
            }
            parts.insert("toolchain".into(), hash(toolchain));
        }
        let mut platform = Sha256::new();
        feed(
            &mut platform,
            b"target triple",
            env!("FASTGATE_CACHE_TARGET").as_bytes(),
        );
        parts.insert("platform".into(), hash(platform));
        let mut selector = Sha256::new();
        feed(&mut selector, b"format", FORMAT.as_bytes());
        feed(&mut selector, b"target", target.as_bytes());
        for (name, value) in &parts {
            feed(&mut selector, name.as_bytes(), value.as_bytes());
        }
        VerdictKey {
            selector: hash(selector),
            parts,
            environment: environment_hashes,
        }
    }
}

/// Deletes every stored pass of `target`, also those of its test files. The caller holds the folder's lock.
pub(super) fn purge(folder: &Path, target: &str) -> io::Result<()> {
    match fs::remove_file(super::opened::opened_path(folder, target)) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(why),
        _ => {}
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(hash) = name
            .to_str()
            .and_then(|name| name.strip_prefix("pass-"))
            .and_then(|name| name.strip_suffix(".json"))
        else {
            continue;
        };
        if hash.len() == 64
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            && super::read::<Receipt>(&entry.path()).is_some_and(|row| row.verdict.target == target)
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn category(
    root: &Path,
    path: &Path,
    kind: InputKind,
    configs: &[std::path::PathBuf],
) -> &'static str {
    if configs
        .iter()
        .any(|config| config.strip_prefix(root).unwrap_or(config) == path)
    {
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
