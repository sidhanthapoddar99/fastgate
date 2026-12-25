//! Everything that a block's files depend on, and the one key of it.

use super::files::{self, Caches};
use super::record::Record;
use super::{Blocks, make};
use crate::verdict_cache::{ask_managers, inner_tools, resource_calls};
use fastgate_base::path::project_path;
use fastgate_cache::declared;
use fastgate_cache::input::{InputKind, InputStamp, recheck_input};
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the questions of one block may take together.
const LIMIT: Duration = Duration::from_secs(10);

/// The files that a language found for a block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Code {
    pub(super) files: BTreeSet<PathBuf>,
}

/// What a block depends on at one moment.
pub(super) struct Evidence {
    pub(super) key: String,
    pub(super) settings: String,
    pub(super) inputs: Vec<InputStamp>,
    pub(super) code: Option<Code>,
    /// How many of the inputs had to be read, because no earlier stamp stands for them.
    pub(super) read: usize,
}

impl Evidence {
    /// What moved since `record`, for a person.
    pub(super) fn moved(&self, record: &Record) -> String {
        let of = |stamps: &[InputStamp]| -> BTreeMap<PathBuf, [u8; 32]> {
            let row = |stamp: &InputStamp| (stamp.key().0.to_owned(), *stamp.digest());
            stamps.iter().map(row).collect()
        };
        let (before, now) = (of(&record.inputs), of(&self.inputs));
        let changed = now
            .iter()
            .find(|(path, digest)| before.get(*path) != Some(digest));
        if let Some((path, _)) = changed {
            let how = if before.contains_key(path) {
                "changed"
            } else {
                "is new"
            };
            return format!("`{}` {how}", path.display());
        }
        if let Some(path) = before.keys().find(|path| !now.contains_key(*path)) {
            return format!("`{}` is gone", path.display());
        }
        match self.settings == record.settings {
            true => "a file that it builds on changed".into(),
            false => "its commands, its variables or what it builds on changed".into(),
        }
    }
}

/// Why the code that a block is built from cannot be found, so nothing says when it changed.
pub(super) fn unfollowed(block: &Block) -> Option<&'static str> {
    let code = block.language.is_some() || !block.packages.is_empty();
    code.then_some("fastgate does not follow the code of its `language` yet")
}

/// What of a block's key is no file.
#[derive(Serialize)]
struct Settings<'a> {
    version: u8,
    system: (&'a str, &'a str),
    run: &'a [Vec<String>],
    root: &'a str,
    wrap: &'a [String],
    args: &'a BTreeMap<String, String>,
    env: &'a BTreeMap<String, String>,
    platform: &'a Option<String>,
    language: Option<CodeLanguage>,
    packages: &'a [String],
    request: Vec<&'a String>,
    /// The shell's variables that the project keeps.
    kept: BTreeMap<&'a str, Option<String>>,
    /// The content of the files that it builds on.
    after: Vec<(&'a str, String)>,
}

impl Blocks<'_> {
    /// What the block depends on now. A stamp of `prior` spares reading a file that has not moved.
    pub(super) fn evidence(&self, name: &str, prior: Option<&Record>) -> Result<Evidence, String> {
        let block = self.block(name);
        let filled = self.filled(block)?;
        let settings = self.settings(block)?;
        let mut paths = files::list(self.root, &block.reads, Caches::Pass)?;
        paths.extend(self.scripts(block, &filled));
        paths.retain(|path| !self.makes(block, path));
        let mut wanted: BTreeMap<PathBuf, InputKind> = paths
            .iter()
            .map(|path| (self.root.join(path), InputKind::Content))
            .collect();
        for program in self.programs(block, &filled)? {
            wanted.insert(program, InputKind::Executable);
        }
        let (inputs, read) = self.stamps(wanted, prior)?;
        let mut hash = Sha256::new_with_prefix(b"fastgate recipe v1\0");
        hash.update(settings.as_bytes());
        for stamp in &inputs {
            let (path, kind) = stamp.key();
            hash.update(serde_json::to_vec(&(path, kind.name(), stamp.digest())).map_err(told)?);
        }
        let key = self.keys.for_result(&hash.finalize().into());
        Ok(Evidence {
            key: fastgate_base::hex::encode(key),
            settings,
            inputs,
            code: None,
            read,
        })
    }

    fn filled(&self, block: &Block) -> Result<Filled, String> {
        let project = self.root.to_str().ok_or("the project's path is no text")?;
        let given = block.request.keys();
        let given = given.map(|name| (name.clone(), format!("{{{name}}}")));
        block.filled(project, &given.collect())
    }

    /// The digest of what is no file. A value of the shell can be a secret, so only this
    /// computer's key gives it back.
    fn settings(&self, block: &Block) -> Result<String, String> {
        let after = block.after.iter().map(|name| {
            let record = self
                .record(name)
                .ok_or_else(|| format!("`{name}` has not run"))?;
            Ok((name.as_str(), record.made.content(&block.reads)))
        });
        let kept = self.config.pass_env.iter();
        let kept = kept.map(|name| (name.as_str(), std::env::var(name).ok()));
        let settings = Settings {
            version: 1,
            system: (std::env::consts::OS, std::env::consts::ARCH),
            run: &block.run,
            root: &block.root,
            wrap: &block.wrap,
            args: &block.args,
            env: &block.env,
            platform: &block.platform,
            language: block.language,
            packages: &block.packages,
            request: block.request.keys().collect(),
            kept: kept.collect(),
            after: after.collect::<Result<_, String>>()?,
        };
        let digest = Sha256::digest(serde_json::to_vec(&settings).map_err(told)?);
        Ok(fastgate_base::hex::encode(
            self.keys.for_result(&digest.into()),
        ))
    }

    /// Whether the block writes `path` itself, so it is no input of it.
    pub(super) fn makes(&self, block: &Block, path: &str) -> bool {
        let set = fastgate_workspace::select::matcher::PatternSet::new(
            &block.writes,
            "writes",
            &mut Vec::new(),
        );
        set.is_some_and(|set| set.first_covering(path).is_some())
    }

    /// The files of the project that the commands name.
    fn scripts(&self, block: &Block, filled: &Filled) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for words in &filled.run {
            let calls = resource_calls(words).into_iter().flatten();
            for word in words.iter().cloned().chain(calls) {
                let value = word.split_once('=').map(|(_, value)| value.to_owned());
                for word in value.into_iter().chain([word]) {
                    found.extend(self.named(block, &word));
                }
            }
        }
        found
    }

    /// `word` of a command as a file of the project, when it is one.
    fn named(&self, block: &Block, word: &str) -> Option<String> {
        if word.is_empty() || word.contains(['\0', '\n']) {
            return None;
        }
        let word = match Path::new(word).is_absolute() {
            true => word.to_owned(),
            false => format!("{}/{word}", block.root),
        };
        let word = if Path::new(&word).starts_with(self.root) {
            &word
        } else {
            word.trim_start_matches('/')
        };
        let path = project_path(self.root, word)?;
        self.root.join(&path).is_file().then_some(path)
    }

    /// The programs that the commands start, with what leads to each.
    fn programs(&self, block: &Block, filled: &Filled) -> Result<BTreeSet<PathBuf>, String> {
        let env = make::environment(self.config, filled);
        let folder = self.root.join(&block.root);
        let effective: Vec<(OsString, OsString)> = env
            .iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        let search = declared::search(&effective);
        let ask = ask_managers(&folder, &env);
        let until = Instant::now() + LIMIT;
        let mut names: BTreeSet<String> = BTreeSet::new();
        for words in &filled.run {
            names.extend(words.first().cloned());
            // A shell text that hides which programs it starts still names its own shell.
            names.extend(inner_tools(&folder, &search, words).unwrap_or_default());
        }
        let mut paths = BTreeSet::new();
        for name in names {
            let chain = declared::interpreter_chain(&name, until, |name| {
                declared::program(&folder, &search, name, &ask)
            });
            paths.extend(chain.map_err(|why| format!("`{name}`: {}", why.0))?);
        }
        Ok(paths)
    }

    fn stamps(
        &self,
        wanted: BTreeMap<PathBuf, InputKind>,
        prior: Option<&Record>,
    ) -> Result<(Vec<InputStamp>, usize), String> {
        let prior: BTreeMap<(&Path, InputKind), &InputStamp> = prior
            .iter()
            .flat_map(|record| &record.inputs)
            .map(|stamp| (stamp.key(), stamp))
            .collect();
        let mut read = 0;
        let mut stamps = Vec::new();
        for (path, kind) in wanted {
            let name = path.strip_prefix(self.root).unwrap_or(&path).to_owned();
            let hint = prior.get(&(name.as_path(), kind)).copied();
            let stamp = recheck_input(self.root, path, kind, hint)
                .map_err(|why| format!("`{}` could not be read: {why}", name.display()))?
                .relative_to(self.root);
            read += usize::from(hint.is_none_or(|hint| !hint.same_file(&stamp)));
            stamps.push(stamp);
        }
        Ok((stamps, read))
    }
}

fn told(why: impl std::fmt::Display) -> String {
    format!("its inputs could not be written down: {why}")
}
