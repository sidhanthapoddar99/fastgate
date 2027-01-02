//! Everything that a block's files depend on, and the one key of it.

use super::Blocks;
use super::code::Code;
use super::moment::Moment;
use super::record::Record;
use fastgate_cache::input::{InputKind, InputStamp};
use fastgate_workspace::config::{Block, CodeLanguage, Filled, Loaded};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a block depends on at one moment.
pub(super) struct Evidence {
    pub(super) key: String,
    pub(super) settings: String,
    pub(super) inputs: Vec<InputStamp>,
    pub(super) code: Option<Code>,
    /// Whether the record before lacks a stamp of these, so that the next look would read a file.
    pub(super) news: bool,
}

impl Evidence {
    /// Whether nobody wrote one of these files between this look and the one of `later`, but for a
    /// second write within one tick of the file system's clock.
    pub(super) fn untouched(&self, later: &Self) -> bool {
        let mut both = self.inputs.iter().zip(&later.inputs);
        self.key == later.key
            && self.inputs.len() == later.inputs.len()
            && both.all(|(now, then)| now.same_observation(then))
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
    #[serde(skip_serializing_if = "Option::is_none")]
    ram_folder: Option<&'a str>,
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
    ) -> Result<Arc<Evidence>, String> {
        moment.evidence(name, || self.gather(name, prior, moment))
    }

    fn gather(
        &self,
        name: &str,
        prior: Option<&Record>,
        moment: &Moment,
    ) -> Result<Evidence, String> {
        let block = self.block(name);
        let filled = self.filled(block)?;
        let settings = self.settings(block, moment)?;
        let before = prior.map_or(&[][..], |prior| &prior.inputs);
        let mut stamps = Stamps::new(self.loaded, before, moment);
        // The code is another one when a command is.
        let same = prior.filter(|prior| prior.settings == settings);
        let mut code = self.found((block, &filled), (same, moment), &mut stamps)?;
        let counted = self.counted((block, &filled), &code, moment.names(self.loaded)?)?;
        stamps.take_all(counted, InputKind::Content)?;
        let earlier = same.and_then(|prior| prior.code.as_ref());
        self.include(block, (&mut code, earlier), &mut stamps)?;
        let called = self.called((block, &filled), &code.calls, moment);
        stamps.take_all(called, InputKind::Executable)?;
        let digest = stamps.digest(&settings, &code)?;
        Ok(Evidence {
            key: fastgate_base::hex::encode(self.keys.for_result(&digest)),
            settings,
            news: stamps.news,
            inputs: stamps.into_all(),
            code: Some(code),
        })
    }

    /// The code of the block, with its programs in `stamps`. The answer of `prior` stands when
    /// neither they nor the files that it came from have changed.
    fn found(
        &self,
        (block, filled): (&Block, &Filled),
        (prior, moment): (Option<&Record>, &Moment),
        stamps: &mut Stamps<'_>,
    ) -> Result<Code, String> {
        let programs = self.programs((block, filled), moment)?;
        stamps.take_all(programs, InputKind::Executable)?;
        let earlier = prior.and_then(|prior| prior.code.as_ref());
        let holds = earlier.filter(|code| stamps.hold(code));
        self.code((block, filled), holds, moment)
    }

    pub(super) fn filled(&self, block: &Block) -> Result<Filled, String> {
        let project = self.root.to_str().ok_or("the project's path is no text")?;
        let given = block.request.keys();
        let given = given.map(|name| (name.clone(), format!("{{{name}}}")));
        block.filled(project, &given.collect())
    }

    /// The digest of what is no file. A value of the shell can be a secret, so only this
    /// computer's key gives it back.
    pub(super) fn settings(&self, block: &Block, moment: &Moment) -> Result<String, String> {
        let after = block.after.iter().map(|name| {
            if self.block(name).makes_unknown() {
                return Err(format!(
                    "`{name}`, which it waits for, has no `writes`, so nobody can tell what it made"
                ));
            }
            let record = self
                .record(name, moment)
                .ok_or_else(|| format!("`{name}` has not run"))?;
            // A good end leaves a file at least. A record without one could not be kept.
            let content = match record.made.each.is_empty() {
                true => self.made(name, moment)?.content(&block.reads),
                false => record.made.content(&block.reads),
            };
            Ok((name.as_str(), content))
        });
        self.settings_with(block, after.collect::<Result<_, String>>()?)
    }

    /// The digest of all that the config and the shell say of the block, but for what the blocks
    /// that it waits for made.
    pub(super) fn own_settings(&self, block: &Block) -> Result<String, String> {
        let globs = [&block.reads, &block.writes];
        let globs = globs.map(|globs| globs.iter().map(|glob| &glob.glob).collect::<Vec<_>>());
        self.sealed(&(self.settings_with(block, Vec::new())?, globs, &block.after))
    }

    fn settings_with(&self, block: &Block, after: Vec<(&str, String)>) -> Result<String, String> {
        let settings = Settings {
            version: 1,
            system: (std::env::consts::OS, std::env::consts::ARCH),
            run: &block.run,
            root: &block.root,
            wrap: &block.wrap,
            args: &block.args,
            env: &block.env,
            ram_folder: block.ram_folder.as_deref(),
            platform: &block.platform,
            language: block.language,
            packages: &block.packages,
            request: block.request.keys().collect(),
            kept: self.kept(),
            after,
        };
        self.sealed(&settings)
    }

    fn sealed(&self, value: &impl Serialize) -> Result<String, String> {
        let digest = Sha256::digest(serde_json::to_vec(value).map_err(told)?);
        let digest = self.keys.for_result(&digest.into());
        Ok(fastgate_base::hex::encode(digest))
    }
}

/// The inputs of one block at one moment, each looked at once.
pub(super) struct Stamps<'a> {
    loaded: &'a Loaded,
    prior: BTreeMap<(&'a Path, InputKind), &'a InputStamp>,
    moment: &'a Moment,
    all: BTreeMap<(PathBuf, InputKind), InputStamp>,
    news: bool,
}

impl<'a> Stamps<'a> {
    pub(super) fn new(loaded: &'a Loaded, prior: &'a [InputStamp], moment: &'a Moment) -> Self {
        Self {
            loaded,
            prior: prior.iter().map(|stamp| (stamp.key(), stamp)).collect(),
            moment,
            all: BTreeMap::new(),
            news: false,
        }
    }

    /// Each of them, by its path.
    pub(super) fn into_all(self) -> Vec<InputStamp> {
        self.all.into_values().collect()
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

    /// Whether each file that said which ones belong to `code` is as the record before has it, and
    /// each program too.
    pub(super) fn hold(&mut self, code: &Code) -> bool {
        let programs: Vec<_> = self.all.keys().cloned().collect();
        let from = code.from.iter().cloned();
        let read = self.take_all(from, InputKind::Content).is_ok();
        let same = |stamp: &InputStamp| {
            let before = self.prior.get(&stamp.key());
            before.is_some_and(|before| before.digest() == stamp.digest())
        };
        let holds = read && self.all.values().all(same);
        // The code may be another one now, and then these files are none of it.
        self.all.retain(|at, _| programs.contains(at));
        holds
    }

    /// Whether the file at `path` is as the record before has it.
    pub(super) fn unmoved(&self, path: &Path) -> bool {
        let at = (
            path.strip_prefix(&self.loaded.root).unwrap_or(path),
            InputKind::Content,
        );
        let now = self.all.get(&(at.0.to_owned(), at.1));
        let before = self.prior.get(&at);
        now.zip(before)
            .is_some_and(|(now, before)| now.digest() == before.digest())
    }

    pub(super) fn take(&mut self, path: PathBuf, kind: InputKind) -> Result<(), String> {
        self.take_all([path], kind)
    }

    pub(super) fn take_all(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        kind: InputKind,
    ) -> Result<(), String> {
        let root = &self.loaded.root;
        let name = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_owned();
        let new = |path: &PathBuf| !self.all.contains_key(&(name(path), kind));
        let paths = paths.into_iter().filter(new).map(|path| (path, kind));
        let before = |path: &Path, kind| self.prior.get(&(path, kind)).copied();
        let stamps = (self.moment).stamps(self.loaded, paths.collect(), before)?;
        for stamp in stamps {
            let (path, kind) = stamp.key();
            self.news |= before(path, kind).is_none_or(|before| !before.same_file(&stamp));
            self.all.insert((path.to_owned(), kind), stamp);
        }
        Ok(())
    }
}

fn told(why: impl std::fmt::Display) -> String {
    format!("its inputs could not be written down: {why}")
}
