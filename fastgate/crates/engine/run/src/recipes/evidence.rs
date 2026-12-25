//! Everything that a block's files depend on, and the one key of it.

use super::Blocks;
use super::code::{self, Code, Moment};
use super::files::{self, Caches};
use super::record::Record;
use crate::verdict_cache::{ask_managers, inner_tools, resource_calls};
use fastgate_base::path::project_path;
use fastgate_cache::declared;
use fastgate_cache::input::{InputKind, InputStamp, recheck_input};
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use fastgate_workspace::select::chosen::Chosen;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the questions of one block may take together.
const LIMIT: Duration = Duration::from_secs(10);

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
    pub(super) fn revision(&self, root: &Path) -> [u8; 32] {
        files::revision(root, self.inputs.iter().map(|stamp| stamp.key().0))
    }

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
    /// The shell's variables that reach it, beside those that never count.
    kept: BTreeMap<String, Option<String>>,
    /// The content of the files that it builds on.
    after: Vec<(&'a str, String)>,
}

impl Blocks<'_> {
    /// What the block depends on now. A stamp of `prior` spares reading a file that has not moved.
    pub(super) fn evidence(
        &self,
        name: &str,
        prior: Option<&Record>,
        moment: &Moment,
    ) -> Result<Evidence, String> {
        let block = self.block(name);
        let filled = self.filled(block)?;
        let settings = self.settings(block)?;
        let same = prior.filter(|prior| prior.settings == settings);
        let (mut stamps, code) = self.found((block, &filled), same, moment)?;
        for path in self.counted((block, &filled), &code)? {
            stamps.take(path, InputKind::Content)?;
        }
        for program in self.called(block, &filled, &code) {
            stamps.take(program, InputKind::Executable)?;
        }
        let digest = stamps.digest(&settings, &code)?;
        Ok(Evidence {
            key: fastgate_base::hex::encode(self.keys.for_result(&digest)),
            settings,
            read: stamps.read,
            inputs: stamps.all.into_values().collect(),
            code: Some(code),
        })
    }

    /// The block's programs and its code. The answer of `prior` stands when neither they nor the
    /// files that it came from have changed.
    fn found<'p>(
        &'p self,
        (block, filled): (&Block, &Filled),
        prior: Option<&'p Record>,
        moment: &Moment,
    ) -> Result<(Stamps<'p>, Code), String> {
        let mut stamps = Stamps::new(self.root, prior);
        for program in self.programs(block, filled)? {
            stamps.take(program, InputKind::Executable)?;
        }
        let earlier = prior.and_then(|prior| Some((prior, prior.code.as_ref()?)));
        let holds = earlier.filter(|(prior, code)| stamps.hold(code, prior));
        let code = self.code((block, filled), holds.map(|(_, code)| code), moment)?;
        Ok((stamps, code))
    }

    /// Every file whose content counts for the block. The key is made of these, and a change of
    /// one selects what waits for the block.
    fn counted(
        &self,
        (block, filled): (&Block, &Filled),
        code: &Code,
    ) -> Result<BTreeSet<PathBuf>, String> {
        let mut paths = files::list(self.root, &block.reads, Caches::Pass)?;
        for named in self.named_by(block, filled) {
            paths.extend(files::below(self.root, &named, Caches::Pass)?);
        }
        paths.retain(|path| !self.makes(block, path));
        let paths = paths.iter().map(|path| self.root.join(path));
        Ok(paths.chain(code.files.iter().cloned()).collect())
    }

    /// The first of `changed`, paths from the project's main folder, that counts for the block.
    pub(super) fn moved_by<'c>(
        &self,
        name: &str,
        changed: &'c [String],
        moment: &Moment,
    ) -> Option<&'c String> {
        let block = self.block(name);
        let mut changed = changed.iter().filter(|path| !self.makes(block, path));
        let record = self.record(name);
        let now = || {
            let filled = self.filled(block)?;
            let (_, code) = self.found((block, &filled), record.as_ref(), moment)?;
            self.counted((block, &filled), &code)
        };
        // Nobody knows the inputs of a block that names none, or whose tools do not answer.
        let Some(now) = now().ok().filter(|_| block.reads_unknown().is_none()) else {
            return changed.next();
        };
        let before = record.iter().flat_map(|record| &record.inputs);
        let before: BTreeSet<&Path> = before.map(|stamp| stamp.key().0).collect();
        let once = block.selectors();
        let once = Chosen::new(&once, "a recipe's inputs", &mut Vec::new());
        changed.find(|path| {
            let whole = self.root.join(path);
            // What is gone is in no list of today.
            let gone = || !whole.exists() && once.as_ref().is_some_and(|once| once.holds(path));
            now.contains(&whole) || before.contains(Path::new(path)) || gone()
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
            if self.block(name).makes_unknown() {
                return Err(format!(
                    "`{name}`, which it waits for, has no `writes`, so nobody can tell what it made"
                ));
            }
            let record = self
                .record(name)
                .ok_or_else(|| format!("`{name}` has not run"))?;
            Ok((name.as_str(), record.made.content(&block.reads)))
        });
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
            kept: self.kept(),
            after: after.collect::<Result<_, String>>()?,
        };
        let digest = Sha256::digest(serde_json::to_vec(&settings).map_err(told)?);
        Ok(fastgate_base::hex::encode(
            self.keys.for_result(&digest.into()),
        ))
    }

    /// Whether the block writes `path` itself, so it is no input of it.
    pub(super) fn makes(&self, block: &Block, path: &str) -> bool {
        let writes = Chosen::new(&block.writes, "writes", &mut Vec::new());
        writes.is_some_and(|writes| writes.holds(path))
    }

    /// The files of the project that the commands name.
    pub(super) fn scripts(&self, block: &Block, filled: &Filled) -> BTreeSet<String> {
        let mut named = self.named_by(block, filled);
        named.retain(|path| self.root.join(path).is_file());
        named
    }

    /// The files and folders of the project that the commands name, but never the whole project.
    fn named_by(&self, block: &Block, filled: &Filled) -> BTreeSet<String> {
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

    /// `word` of a command as a file or folder of the project, when it is one.
    pub(super) fn named(&self, block: &Block, word: &str) -> Option<String> {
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
        let named = !path.is_empty() && self.root.join(&path).exists();
        named.then_some(path)
    }

    /// The programs that the commands start, with what leads to each.
    fn programs(&self, block: &Block, filled: &Filled) -> Result<BTreeSet<PathBuf>, String> {
        // What a block's tool starts itself, for the code of its language.
        let builders: &[&str] = match block.language.filter(|_| !block.packages.is_empty()) {
            Some(CodeLanguage::Rust) => &["cargo", "rustc"],
            Some(CodeLanguage::Go) => &["go"],
            _ => &[],
        };
        let builders = builders.iter().map(|name| (*name).to_owned());
        let mut names: BTreeSet<String> = builders.collect();
        let folder = self.root.join(&block.root);
        let search = declared::search(&pairs(&self.environment(filled)));
        for words in &filled.run {
            names.extend(words.first().cloned());
            // A shell text that hides which programs it starts still names its own shell.
            names.extend(inner_tools(&folder, &search, words).unwrap_or_default());
        }
        let mut paths = BTreeSet::new();
        self.chains(block, filled, &names, |chain| {
            paths.extend(chain?);
            Ok(())
        })?;
        Ok(paths)
    }

    /// The programs that its scripts call. A name that leads nowhere is a function of the script,
    /// or a program that the script can do without.
    fn called(&self, block: &Block, filled: &Filled, code: &Code) -> BTreeSet<PathBuf> {
        let names = code.calls.iter().filter(|name| !name.contains(['/', '$']));
        let mut paths = BTreeSet::new();
        let found = self.chains(block, filled, &names.cloned().collect(), |chain| {
            paths.extend(chain.unwrap_or_default());
            Ok(())
        });
        found.map_or_else(|_| BTreeSet::new(), |()| paths)
    }

    /// Hands `take` each of `names` as the files that lead to its program, such as a version
    /// manager's stand-in and what it stands for.
    fn chains(
        &self,
        block: &Block,
        filled: &Filled,
        names: &BTreeSet<String>,
        mut take: impl FnMut(Result<Vec<PathBuf>, String>) -> Result<(), String>,
    ) -> Result<(), String> {
        let env = self.environment(filled);
        let folder = self.root.join(&block.root);
        let search = declared::search(&pairs(&env));
        let ask = ask_managers(&folder, &env);
        let until = Instant::now() + LIMIT;
        for name in names {
            let chain = declared::interpreter_chain(name, until, |name| {
                declared::program(&folder, &search, name, &ask)
            });
            let chain = chain.map(|chain| chain.into_iter().collect());
            take(chain.map_err(|why| format!("`{name}`: {}", why.0)))?;
        }
        Ok(())
    }
}

fn pairs(env: &BTreeMap<String, String>) -> Vec<(OsString, OsString)> {
    let pairs = env.iter().map(|(name, value)| (name.into(), value.into()));
    pairs.collect()
}

/// The inputs of one block at one moment, each looked at once.
struct Stamps<'a> {
    root: &'a Path,
    prior: BTreeMap<(&'a Path, InputKind), &'a InputStamp>,
    all: BTreeMap<(PathBuf, InputKind), InputStamp>,
    read: usize,
}

impl<'a> Stamps<'a> {
    fn new(root: &'a Path, prior: Option<&'a Record>) -> Self {
        let prior = prior.into_iter().flat_map(|record| &record.inputs);
        Self {
            root,
            prior: prior.map(|stamp| (stamp.key(), stamp)).collect(),
            all: BTreeMap::new(),
            read: 0,
        }
    }

    /// The digest of all the files, of `settings`, and of what `code` holds that is no file.
    fn digest(&self, settings: &str, code: &Code) -> Result<[u8; 32], String> {
        let mut hash = Sha256::new_with_prefix(b"fastgate recipe v1\0");
        hash.update(settings.as_bytes());
        for ((path, kind), stamp) in &self.all {
            hash.update(serde_json::to_vec(&(path, kind.name(), stamp.digest())).map_err(told)?);
        }
        hash.update(serde_json::to_vec(&code.facts).map_err(told)?);
        Ok(hash.finalize().into())
    }

    /// Whether each file that said which ones belong to `code` is as `prior` holds it, and each
    /// program too.
    fn hold(&mut self, code: &Code, prior: &Record) -> bool {
        let programs: Vec<_> = self.all.keys().cloned().collect();
        let mut from = code.from.iter();
        let read = from.all(|path| self.take(path.clone(), InputKind::Content).is_ok());
        let holds = read && code::same(self.all.values(), prior);
        // The code may be another one now, and then these files are none of it.
        self.all.retain(|at, _| programs.contains(at));
        holds
    }

    fn take(&mut self, path: PathBuf, kind: InputKind) -> Result<(), String> {
        let name = path.strip_prefix(self.root).unwrap_or(&path).to_owned();
        if self.all.contains_key(&(name.clone(), kind)) {
            return Ok(());
        }
        let hint = self.prior.get(&(name.as_path(), kind)).copied();
        let stamp = recheck_input(self.root, path, kind, hint)
            .map_err(|why| format!("`{}` could not be read: {why}", name.display()))?
            .relative_to(self.root);
        self.read += usize::from(hint.is_none_or(|hint| !hint.same_file(&stamp)));
        self.all.insert((name, kind), stamp);
        Ok(())
    }
}

fn told(why: impl std::fmt::Display) -> String {
    format!("its inputs could not be written down: {why}")
}
