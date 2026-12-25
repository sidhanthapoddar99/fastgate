//! Keep syntax results for the lifetime of a run. Expansion, working
//! directories and the choice of package scripts belong to each caller.
use super::{Checkout, Commands, javascript, shell};
use crate::verdict_cache::settings::Texts;
use fastgate_base::fs::regular;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

pub(super) const LARGEST: usize = 256 << 10;
type Key = (PathBuf, [u8; 32]);
type Cell = Arc<OnceLock<Option<Arc<Source>>>>;

#[derive(Default)]
pub(in crate::verdict_cache) struct Sources {
    declarations: BTreeMap<PathBuf, Vec<String>>,
    files: Mutex<BTreeMap<Key, Cell>>,
    inline: Mutex<BTreeMap<String, Arc<OnceLock<Arc<Commands>>>>>,
    pub(in crate::verdict_cache) texts: Texts,
}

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
    pub(in crate::verdict_cache) fn new(
        root: &Path,
        cache: &fastgate_workspace::config::CacheSection,
    ) -> Self {
        Self {
            declarations: cache
                .data_names
                .iter()
                .map(|(path, names)| (root.join(path), names.value.clone()))
                .collect(),
            ..Self::default()
        }
    }

    /// A -c body or the selected recipes of a make invocation. Keep the
    /// syntax before target-specific variable expansion whenever possible.
    pub(super) fn shell(&self, text: &str) -> Arc<Commands> {
        let cell = {
            let mut entries = self.inline.lock().unwrap_or_else(PoisonError::into_inner);
            entries
                .get(text)
                .cloned()
                .unwrap_or_else(|| Arc::clone(entries.entry(text.to_owned()).or_default()))
        };
        Arc::clone(cell.get_or_init(|| Arc::new(shell::parse(text))))
    }

    pub(super) fn get(&self, files: &dyn Checkout, path: &Path) -> Option<Arc<Source>> {
        let digest = files.digest(path)?;
        let key = (path.to_owned(), digest);
        let cell = {
            let mut entries = self.files.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(entries.entry(key).or_default())
        };
        cell.get_or_init(|| {
            let bytes = regular::read(&files.root().join(path), LARGEST).ok()??;
            // A write between listing and parsing cannot populate this digest's cell.
            if <[u8; 32]>::from(Sha256::digest(&bytes)) != digest {
                return None;
            }
            let text = String::from_utf8(bytes).ok()?;
            let names = if self.declarations.is_empty() {
                None
            } else {
                self.declarations.get(&files.root().join(path))
            };
            Some(Arc::new(parse(
                path,
                text,
                names.map_or(&[], Vec::as_slice),
            )))
        })
        .clone()
    }
}

pub(super) fn parse(path: &Path, text: String, names: &[String]) -> Source {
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
    let (mut commands, is_shell) = if matches!(
        ext,
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts")
    ) || interpreter("bun")
        || interpreter("node")
    {
        (javascript::parse(path, &text), false)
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
        (shell::parse(&text), true)
    } else {
        return Source::Other(text);
    };
    if !names.is_empty() && !commands.unknown {
        super::proof::declared(&mut commands, names, is_shell);
    }
    Source::Program(commands)
}
