//! A portable verdict uses one immutable selector per input state.

use super::{BoundLookup, Lookup, PassCounts, Results, SampleRate, feed, hex, lookup, recipe};
use crate::Unkeyable;
use crate::input::{InputKind, InputStamp};
use fastgate_store::{Home, ProjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, ffi::OsString, path::Path};

const FORMAT: &str = "declared-verdict-v1";

#[derive(Deserialize, Serialize)]
pub struct VerdictKey {
    pub selector: String,
    pub parts: BTreeMap<String, String>,
}

impl Results {
    pub fn open_verdict(home: &Home, project: &ProjectId) -> Result<Self, Unkeyable> {
        // Only this protocol uses this engine ID. Changing what a pass proves
        // requires a new format, regardless of the product version on disk.
        Self::open_with(home, project, |_| Ok(Sha256::digest(FORMAT).into()), true)
    }

    pub fn lookup_verdict(
        &self,
        root: &Path,
        target: &str,
        key: &VerdictKey,
        inputs: &[InputStamp],
        sample: SampleRate,
    ) -> BoundLookup<(String, PassCounts)> {
        let saved = self
            .receipt(&key.selector)
            .filter(|row| row.counts.is_some());
        let candidate = lookup::verified_receipt(saved, root, |prior| {
            crate::input::compare_inputs(&prior, inputs)
        });
        self.bind_lookup(target, candidate, |row| {
            let evidence = (row.run_id, row.counts.expect("a verdict has counts"));
            if sample.for_declared().choose() {
                Lookup::Sample(evidence)
            } else {
                Lookup::Hit(evidence)
            }
        })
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
        root: &Path,
        target: &str,
        action: &[OsString],
        environment: &[(OsString, OsString)],
        configs: &[std::path::PathBuf],
        inputs: &[InputStamp],
    ) -> VerdictKey {
        let hash = |h: Sha256| hex(&self.keys.for_result(&h.finalize().into()));
        let mut parts: BTreeMap<String, String> = BTreeMap::new();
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
