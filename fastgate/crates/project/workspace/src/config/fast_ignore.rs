//! Per-directory Git ignore files. Match each parent before consulting its children.
//! In particular a negation in a pruned folder cannot make that folder visible.
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

/// What `.fastignore` files say of one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IgnoreDecision {
    /// A rule leaves it out.
    Skipped,
    /// An exception keeps it, even where a built-in rule would leave it out.
    Kept,
    /// No rule speaks of it.
    Unmatched,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct FastIgnore {
    prefix: PathBuf,
    #[serde(with = "source")]
    rules: Arc<Rules>,
}

#[derive(Debug, Default)]
struct Rules {
    files: BTreeMap<String, String>,
    folders: BTreeMap<PathBuf, Gitignore>,
    exceptions: Vec<Exception>,
    /// A literal directory followed by a rule excluding all its children.
    children: BTreeSet<PathBuf>,
    digest: [u8; 32],
}

#[derive(Debug)]
struct Exception {
    fixed: PathBuf,
    exact: bool,
    file: String,
    line: u32,
    text: String,
}

// The execution recipe uses Debug across processes. A compiled matcher contains
// process-local state. Only its source digest and base are part of the recipe.
impl std::fmt::Debug for FastIgnore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FastIgnore")
            .field("prefix", &self.prefix)
            .field("digest", self.digest())
            .finish()
    }
}

impl PartialEq for FastIgnore {
    fn eq(&self, other: &Self) -> bool {
        self.prefix == other.prefix && self.rules.files == other.rules.files
    }
}
impl Eq for FastIgnore {}

mod source {
    use super::*;
    pub(super) fn serialize<S: serde::Serializer>(rules: &Rules, s: S) -> Result<S::Ok, S::Error> {
        rules.files.serialize(s)
    }
    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Arc<Rules>, D::Error> {
        FastIgnore::parse(BTreeMap::deserialize(d)?)
            .map(|f| f.rules)
            .map_err(serde::de::Error::custom)
    }
}

impl FastIgnore {
    pub fn parse(files: BTreeMap<String, String>) -> Result<Self, String> {
        Self::checked(files)
            .map_err(|(at, why)| format!("{}:{}: {why}", at.file.display(), at.line.unwrap_or(1)))
    }

    pub(super) fn checked(
        files: BTreeMap<String, String>,
    ) -> Result<Self, (fastgate_diag::Location, String)> {
        if files.is_empty() {
            return Ok(Self::default());
        }
        let mut folders = BTreeMap::new();
        let mut exceptions = Vec::new();
        let mut children = BTreeSet::new();
        let mut hash = Sha256::new();
        for (file, text) in &files {
            let base = Path::new(file).parent().unwrap_or(Path::new(""));
            for part in [file, text] {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part.as_bytes());
            }
            let matcher = compile(file, text, base, &mut exceptions, &mut children)?;
            folders.insert(base.to_owned(), matcher);
        }
        Ok(Self {
            prefix: PathBuf::new(),
            rules: Arc::new(Rules {
                files,
                folders,
                exceptions,
                children,
                digest: hash.finalize().into(),
            }),
        })
    }

    pub fn prefixed(&self, prefix: &Path) -> Self {
        Self {
            prefix: prefix.to_owned(),
            rules: self.rules.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.files.is_empty()
    }
    pub fn digest(&self) -> &[u8; 32] {
        &self.rules.digest
    }
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.rules.files.keys().map(String::as_str)
    }

    pub fn skips(&self, path: &Path, dir: bool) -> bool {
        self.decide(path, dir) == IgnoreDecision::Skipped
    }
    pub fn keeps(&self, path: &Path, dir: bool) -> bool {
        self.has_exceptions() && self.decide(path, dir) == IgnoreDecision::Kept
    }

    /// Whether the rules leave out whatever `folder` may hold, as `/logs/*` does for `logs`: a name
    /// that no one gives a file is skipped there too.
    pub fn skips_all_in(&self, folder: &Path) -> bool {
        self.skips(&folder.join("\u{1}"), false)
    }

    /// What the rules say of `path`, asked once for a caller that needs both [`Self::skips`] and
    /// [`Self::keeps`].
    pub fn decide(&self, path: &Path, dir: bool) -> IgnoreDecision {
        match self.decision(path, dir) {
            Some(false) => IgnoreDecision::Skipped,
            Some(true) if self.has_exceptions() => IgnoreDecision::Kept,
            Some(true) | None => IgnoreDecision::Unmatched,
        }
    }

    /// Enter a built-in skip only along routes where an exception could apply.
    pub fn may_keep_below(&self, path: &Path) -> bool {
        if self.rules.exceptions.is_empty() {
            return false;
        }
        let Ok(local) = path.strip_prefix(&self.prefix) else {
            return self.prefix.starts_with(path);
        };
        self.rules
            .exceptions
            .iter()
            .any(|p| p.fixed.starts_with(local) || local.starts_with(&p.fixed))
            && !self.skips(path, true)
    }

    /// A new child cannot count in a pruned tree, or under a blanket
    /// exclusion whose only exceptions already have their own file proof.
    /// A wildcard exception or an absent kept file still needs the parent.
    pub fn excludes_new_children(&self, dir: &Path, stamped: impl Fn(&Path) -> bool) -> bool {
        if self.skips(dir, true) {
            return true;
        }
        let Ok(local) = dir.strip_prefix(&self.prefix) else {
            return false;
        };
        self.rules.children.contains(local)
            && self.rules.exceptions.iter().all(|rule| {
                let fixed = &rule.fixed;
                if rule.exact && local.starts_with(fixed) {
                    // Reopening the directory does not reopen its children.
                    return true;
                }
                if !cfg!(windows) && !local.starts_with(fixed) && !fixed.starts_with(local) {
                    return true;
                }
                rule.exact && fixed.parent() == Some(local) && stamped(&self.prefix.join(fixed))
            })
    }

    fn decision(&self, path: &Path, dir: bool) -> Option<bool> {
        if self.is_empty() {
            return None;
        }
        let local = path.strip_prefix(&self.prefix).ok()?;
        if !self.has_exceptions()
            && !local.has_root()
            && self.rules.folders.len() == 1
            && let Some(root) = self.rules.folders.get(Path::new(""))
        {
            return root
                .matched_path_or_any_parents(local, dir)
                .is_ignore()
                .then_some(false);
        }
        // The rule files above the path, deepest first, found once: each folder of the path is
        // decided by the nearest of them that lies above it.
        let files: Vec<(&Path, &Gitignore)> = local
            .ancestors()
            .skip(1)
            .filter_map(|parent| {
                #[cfg(test)]
                tests::PROBES.set(tests::PROBES.get() + 1);
                self.rules.folders.get(parent).map(|set| (parent, set))
            })
            .collect();
        let mut keep = None;
        for part in local.ancestors().take_while(|p| !p.as_os_str().is_empty()) {
            match direct(&files, part, dir || part != local) {
                Some(false) => return Some(false),
                Some(true) => keep = Some(true),
                None => {}
            }
        }
        keep
    }
}

/// What the nearest rule file of `files` above `path` says of it. Every one of `files` lies above
/// the path being decided, as `path` does, so one lies above `path` when its name is shorter.
fn direct(files: &[(&Path, &Gitignore)], path: &Path, dir: bool) -> Option<bool> {
    let length = path.as_os_str().len();
    for (parent, set) in files
        .iter()
        .filter(|(parent, _)| parent.as_os_str().len() < length)
    {
        let found = set.matched(path.strip_prefix(parent).ok()?, dir);
        if !found.is_none() {
            return Some(found.is_whitelist());
        }
    }
    None
}

fn compile(
    file: &str,
    text: &str,
    base: &Path,
    exceptions: &mut Vec<Exception>,
    children: &mut BTreeSet<PathBuf>,
) -> Result<Gitignore, (fastgate_diag::Location, String)> {
    let error = |i: usize, e: String| (fastgate_diag::Location::file(file).at(i as u32 + 1, 1), e);
    let mut builder = GitignoreBuilder::new("");
    builder
        .case_insensitive(cfg!(windows))
        .map_err(|e| error(0, e.to_string()))?;
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        if let Some(pattern) = line
            .strip_prefix('!')
            .filter(|p| !p.trim_end().trim_matches('/').is_empty())
        {
            let mut fixed = base.to_owned();
            let mut exact = pattern.trim_end_matches('/').contains('/');
            if exact {
                for p in pattern.trim_matches('/').split('/') {
                    if p.contains(['*', '?', '[', '\\']) || p.ends_with(' ') {
                        exact = false;
                        break;
                    }
                    fixed.push(p);
                }
            }
            exceptions.push(Exception {
                fixed,
                exact,
                file: file.to_owned(),
                line: i as u32 + 1,
                text: line.to_owned(),
            });
        } else if line.starts_with('#') {
            continue;
        } else if let Some(dir) = line.strip_suffix("/*").or_else(|| line.strip_suffix("/**")) {
            // Only prove the simple anchored forms. Escapes, wildcard
            // parents and ambiguous components keep full observation.
            let dir = dir.strip_prefix('/').unwrap_or(dir);
            if !dir.is_empty()
                && dir
                    .split('/')
                    .all(|p| !matches!(p, "" | "." | "..") && !p.contains(['*', '?', '[', '\\']))
            {
                children.insert(base.join(dir));
            }
        }
        let Some(pattern) = git_line(line) else {
            return Err(error(
                i,
                "a trailing backslash has nothing to escape".into(),
            ));
        };
        builder
            .add_line(None, &pattern)
            .map_err(|e| error(i, e.to_string()))?;
    }
    builder.build().map_err(|e| error(0, e.to_string()))
}

/// A line as the matcher takes it, or none when it ends in a backslash that escapes nothing. Git
/// treats braces literally, even where globset would expand alternatives.
fn git_line(line: &str) -> Option<String> {
    let mut escaped = false;
    let mut pattern = String::new();
    for c in line.chars() {
        if !escaped && matches!(c, '{' | '}') {
            pattern.push('\\')
        }
        pattern.push(c);
        escaped = !escaped && c == '\\';
    }
    (!escaped).then_some(pattern)
}

#[cfg(any(test, feature = "test-project"))]
impl<const N: usize> From<[String; N]> for FastIgnore {
    fn from(lines: [String; N]) -> Self {
        Self::parse([(".fastignore".into(), lines.join("\n"))].into()).unwrap()
    }
}

mod hints;
mod reopens;
pub use reopens::Reopens;
#[cfg(test)]
mod tests;
