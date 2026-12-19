//! Keep syntax results for the lifetime of a run. Expansion, working
//! directories and the choice of package scripts belong to each caller.
use super::{Commands, javascript, shell};
use fastgate_base::fs::regular;
use fastgate_cache::files::Files;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

const LARGEST: usize = 256 << 10;
type Key = (PathBuf, [u8; 32]);
type Cell = Arc<OnceLock<Option<Arc<Source>>>>;

#[derive(Default)]
pub(in crate::verdict_cache) struct Sources(Mutex<BTreeMap<Key, Cell>>);

pub(super) enum Source {
    Program(Commands),
    Package(BTreeMap<String, Recipe>),
    Other(String),
}

pub(super) struct Recipe {
    body: String,
    calls: OnceLock<Commands>,
}

impl Recipe {
    pub(super) fn calls(&self) -> &Commands {
        self.calls.get_or_init(|| shell::parse(&self.body))
    }
}

impl Sources {
    pub(super) fn get(&self, files: &Files, path: &Path) -> Option<Arc<Source>> {
        let digest = files.file(path)?.digest;
        let key = (path.to_owned(), digest);
        let cell = {
            let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(entries.entry(key).or_default())
        };
        cell.get_or_init(|| {
            let bytes = regular::read(&files.root().join(path), LARGEST).ok()??;
            // A write between listing and parsing cannot populate this digest's cell.
            if <[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                return None;
            }
            let text = String::from_utf8(bytes).ok()?;
            Some(Arc::new(parse(path, text)))
        })
        .clone()
    }
}

fn parse(path: &Path, text: String) -> Source {
    if path.file_name().is_some_and(|n| n == "package.json") {
        let package: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let scripts = package["scripts"].as_object().into_iter().flatten();
        return Source::Package(
            scripts
                .filter_map(|(name, body)| {
                    Some((
                        name.clone(),
                        Recipe {
                            body: body.as_str()?.to_owned(),
                            calls: OnceLock::new(),
                        },
                    ))
                })
                .collect(),
        );
    }
    let ext = path.extension().and_then(|e| e.to_str());
    let shebang = text
        .strip_prefix("#!")
        .and_then(|s| s.lines().next())
        .unwrap_or_default();
    let interpreter = |name| {
        shebang
            .split_whitespace()
            .any(|word| super::base(word) == name)
    };
    if matches!(
        ext,
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts")
    ) || interpreter("bun")
        || interpreter("node")
    {
        Source::Program(javascript::parse(path, &text))
    } else if matches!(ext, Some("sh" | "bash" | "zsh"))
        || interpreter("bash")
        || interpreter("sh")
        || ext.is_none()
            && !matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some(
                    "makefile"
                        | "Makefile"
                        | "GNUmakefile"
                        | "justfile"
                        | "Justfile"
                        | ".justfile"
                        | "Rakefile"
                )
            )
    {
        Source::Program(shell::parse(&text))
    } else {
        Source::Other(text)
    }
}
