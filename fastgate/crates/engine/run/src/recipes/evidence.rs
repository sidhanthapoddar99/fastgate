//! Everything that a block's files depend on, and the one key of it.

use super::Blocks;
use super::code::{self, Code, Moment};
use super::files;
use super::record::Record;
use fastgate_cache::input::{InputKind, InputStamp, recheck_input};
use fastgate_workspace::config::{Block, CodeLanguage, Filled};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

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
        let moved = self.what_moved(record);
        let hidden = self.code.as_ref().and_then(|code| code.hidden.first());
        match hidden {
            Some(site) => format!(
                "{moved}. Every file counts, because `{site}` builds a name when it runs. Name \
                 the files that it opens in `reads`"
            ),
            None => moved,
        }
    }

    fn what_moved(&self, record: &Record) -> String {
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
        let (mut stamps, mut code) = self.found((block, &filled), same, moment)?;
        for path in self.counted((block, &filled), &code, moment.names(self.root)?)? {
            stamps.take(path, InputKind::Content)?;
        }
        let known = same.and_then(|prior| prior.code.as_ref());
        self.include(block, (&mut code, known), &mut stamps)?;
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

    pub(super) fn filled(&self, block: &Block) -> Result<Filled, String> {
        let project = self.root.to_str().ok_or("the project's path is no text")?;
        let given = block.request.keys();
        let given = given.map(|name| (name.clone(), format!("{{{name}}}")));
        block.filled(project, &given.collect())
    }

    /// The digest of what is no file. A value of the shell can be a secret, so only this
    /// computer's key gives it back.
    pub(super) fn settings(&self, block: &Block) -> Result<String, String> {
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
}

/// The inputs of one block at one moment, each looked at once.
pub(super) struct Stamps<'a> {
    root: &'a Path,
    prior: BTreeMap<(&'a Path, InputKind), &'a InputStamp>,
    all: BTreeMap<(PathBuf, InputKind), InputStamp>,
    read: usize,
}

impl<'a> Stamps<'a> {
    pub(super) fn new(root: &'a Path, prior: Option<&'a Record>) -> Self {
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
    pub(super) fn hold(&mut self, code: &Code, prior: &Record) -> bool {
        let programs: Vec<_> = self.all.keys().cloned().collect();
        let mut from = code.from.iter();
        let read = from.all(|path| self.take(path.clone(), InputKind::Content).is_ok());
        let holds = read && code::same(self.all.values(), prior);
        // The code may be another one now, and then these files are none of it.
        self.all.retain(|at, _| programs.contains(at));
        holds
    }

    /// Whether the file at `path` is as the record before has it.
    pub(super) fn unmoved(&self, path: &Path) -> bool {
        let at = (
            path.strip_prefix(self.root).unwrap_or(path),
            InputKind::Content,
        );
        let now = self.all.get(&(at.0.to_owned(), at.1));
        let before = self.prior.get(&at);
        now.zip(before)
            .is_some_and(|(now, before)| now.digest() == before.digest())
    }

    pub(super) fn take(&mut self, path: PathBuf, kind: InputKind) -> Result<(), String> {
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
