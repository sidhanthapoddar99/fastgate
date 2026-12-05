//! A portable verdict uses one immutable selector per input state.

use super::{
    Attempt, BoundLookup, Lookup, PassCounts, PassEvidence, Receipt, Results, SampleRate,
    VerdictEvidence, feed, hex, lookup, recipe,
};
use crate::Unkeyable;
use crate::input::{InputKind, InputStamp};
use crate::maintenance::{LockMode, record_disable_locked, reset_generation, with_ordinary};
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, ffi::OsString, fs, io, path::Path};

const FORMAT: &str = "declared-verdict-v1";

pub(super) fn engine(_: &Home) -> io::Result<[u8; 32]> {
    Ok(Sha256::digest(FORMAT).into())
}

#[derive(Clone, Deserialize, Serialize)]
pub struct VerdictKey {
    pub selector: String,
    pub parts: BTreeMap<String, String>,
}

pub struct VerdictPass {
    pub origin: String,
    pub counts: PassCounts,
    pub cases: String,
}

#[derive(Clone, Copy)]
pub struct VerdictScope<'a> {
    pub root: &'a Path,
    pub common_git_dir: &'a Path,
    pub project_prefix: &'a str,
}

impl Results {
    pub fn open_verdict(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        // Only this protocol uses this engine ID. Changing what a pass proves
        // requires a new format, regardless of the product version on disk.
        Self::open_with(home, project, engine, true)
    }

    pub fn lookup_verdict(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        inputs: &[InputStamp],
        sample: SampleRate,
    ) -> BoundLookup<VerdictPass> {
        let saved = self.receipt(&key.selector).filter(|row| {
            row.counts.is_some() && row.verdict.as_ref().is_some_and(|v| v.target == target)
        });
        let candidate = lookup::verified_receipt(saved, root, |prior| {
            crate::input::compare_inputs(&prior, inputs)
        });
        self.bind_lookup(target, candidate, |row| {
            let evidence = VerdictPass {
                origin: row.run_id,
                counts: row.counts.expect("a verdict has counts"),
                cases: row.verdict.expect("a verdict has proof").cases,
            };
            if sample.for_declared().choose() {
                Lookup::Sample(evidence)
            } else {
                Lookup::Hit(evidence)
            }
        })
    }

    pub fn remember_verdict(
        &self,
        root: &Path,
        attempt: &Attempt,
        key: &VerdictKey,
        pass: VerdictPass,
        inputs: Vec<InputStamp>,
        report: InputStamp,
    ) -> Result<(), Unkeyable> {
        self.write_pass(
            root,
            attempt,
            &key.selector,
            &pass.origin,
            inputs,
            PassEvidence {
                artifacts: vec![report],
                counts: Some(pass.counts),
                verdict: Some(VerdictEvidence {
                    target: attempt.target.clone(),
                    cases: pass.cases,
                }),
                ..PassEvidence::default()
            },
        )
    }

    pub fn verdict_cases<'a>(&self, cases: impl IntoIterator<Item = &'a str>) -> String {
        let mut cases: Vec<_> = cases.into_iter().collect();
        cases.sort_unstable();
        let mut hash = Sha256::new();
        for case in cases {
            feed(&mut hash, b"case", case.as_bytes());
        }
        hex(&self.keys.for_result(&hash.finalize().into()))
    }

    pub fn disable_verdict(&self, attempt: &Attempt, reason: &str) -> Result<bool, Unkeyable> {
        attempt.check_store(self)?;
        with_ordinary(&attempt.marker, LockMode::Exclusive, |marker| {
            if reset_generation(marker)? != attempt.reset {
                return Ok(false);
            }
            record_disable_locked(marker, Some(&attempt.target), reason)?;
            purge(
                marker.parent().ok_or(io::ErrorKind::InvalidInput)?,
                &attempt.target,
            )?;
            Ok(true)
        })
        .and_then(|result| result)
        .map_err(super::unavailable)
    }

    pub fn confirm_verdict(&self, attempt: &Attempt) -> bool {
        attempt.check_store(self).is_ok()
            && with_ordinary(&attempt.marker, LockMode::TryShared, |marker| {
                lookup::enabled_generation(marker).is_ok_and(|reset| reset == attempt.reset)
            })
            .unwrap_or(false)
    }

    pub fn tree_prior(&self, root: &Path, target: &str, tree: &str) -> Vec<InputStamp> {
        let hint = self.tree_hint(target, tree);
        let Some(selector) = super::read::<String>(&self.memo_path(root, &hint)) else {
            return Vec::new();
        };
        if selector.len() != 64 || !selector.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Vec::new();
        }
        self.prior_inputs(root, &selector)
    }

    pub fn keep_tree_prior(&self, root: &Path, target: &str, tree: &str, key: &VerdictKey) {
        let hint = self.tree_hint(target, tree);
        if let Ok(bytes) = serde_json::to_vec(&key.selector) {
            let _ = super::write_ordinary(&self.memo_path(root, &hint), &bytes);
        }
    }

    fn tree_hint(&self, target: &str, tree: &str) -> String {
        let mut hash = Sha256::new();
        feed(&mut hash, b"format", FORMAT.as_bytes());
        feed(&mut hash, b"target", target.as_bytes());
        feed(&mut hash, b"Git tree", tree.as_bytes());
        hex(&self.keys.for_result(&hash.finalize().into()))
    }

    pub fn verdict_key(
        &self,
        scope: VerdictScope<'_>,
        target: &str,
        action: &[OsString],
        environment: &[(OsString, OsString)],
        configs: &[std::path::PathBuf],
        inputs: &[InputStamp],
    ) -> VerdictKey {
        let root = scope.root;
        let hash = |h: Sha256| hex(&self.keys.for_result(&h.finalize().into()));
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
        let mut env = Sha256::new();
        for (name, value) in environment {
            feed(&mut env, b"name", name.as_encoded_bytes());
            recipe::value(&mut env, b"value", value, root);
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
        }
    }
}

fn purge(folder: &Path, target: &str) -> io::Result<()> {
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
            && super::read::<Receipt>(&entry.path())
                .and_then(|row| row.verdict)
                .is_some_and(|proof| proof.target == target)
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
