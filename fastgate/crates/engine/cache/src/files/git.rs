//! The questions put to Git. Git alone decides what it tracks and what it ignores.

use super::Stop;
use super::stamp::{Stamp, refused, unreadable};
use crate::key::feed;
use fastgate_base::forbidden;
use fastgate_workspace::config::IGNORED;
use fastgate_workspace::git::{ForLook, Inherited, LsFiles, Repo};
use sha2::Sha256;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Instant;

/// The most text of paths in one command. Windows takes 32 KiB for the whole command line.
const WORDS: usize = 24 << 10;

/// How [`super::Files::again`] names a move of HEAD.
pub const HEAD_LOG: &str = ".git/logs/HEAD";

/// The project's checkout, or a submodule's inside it.
#[derive(Clone)]
pub(super) struct Tree {
    /// Where it lies in the project's checkout, with a slash at its end, or empty.
    pub(super) prefix: String,
    pub(super) repo: Repo,
    /// Git collapses a folder with no tracked children into one entry. Keep those
    /// names even if the folder is empty and the expanded file list omits it.
    pub(super) folders: Vec<String>,
    /// Only names missing from the top-level index need separate storage. Shared, so the threads
    /// that look at the files can tell which ones Git tracks.
    pub(super) untracked: Arc<BTreeSet<String>>,
}

/// What Git lists in a tree: the index's rows, the folders it names whole and every file it
/// would add.
#[derive(Default)]
struct Rows {
    tracked: Vec<String>,
    folders: Vec<String>,
    loose: Vec<String>,
}

impl Rows {
    fn of(listed: &LsFiles) -> Result<Self, Stop> {
        Ok(Self {
            tracked: texts(&listed.tracked)?,
            folders: texts(&listed.folders)?,
            loose: texts(&listed.untracked)?,
        })
    }
}

/// Git's output cut at each NUL.
fn texts(bytes: &[u8]) -> Result<Vec<String>, Stop> {
    let texts = bytes
        .split(|&byte| byte == 0)
        .filter(|text| !text.is_empty());
    let texts = texts.map(|text| String::from_utf8(text.to_vec()));
    (texts.collect::<Result<_, _>>())
        .map_err(|_| Stop::Refused("Git lists a path that is not UTF-8".into()))
}

/// When HEAD last moved. A branch that was checked out and left again leaves every file as it was,
/// but not these two files of Git's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Head(pub(super) [Option<Stamp>; 2]);

/// A path in Git's index.
pub(super) enum Tracked {
    File(String),
    /// A credential file whose blob Git can vouch for, and the blob's ID.
    Private(String, String),
    Submodule(String),
}

/// Git's answer, which comes from a thread of its own, so a file system that stalls never holds
/// the caller past its time.
pub(super) struct Answer(mpsc::Receiver<Option<Vec<u8>>>);

impl Answer {
    /// Git with `words` in the checkout of `repo`, in a thread, so a look stops waiting at its
    /// time.
    fn of(repo: &Repo, words: &[&str]) -> Self {
        let repo = repo.clone();
        let words: Vec<String> = words.iter().map(|&word| word.into()).collect();
        let (send, receive) = mpsc::channel();
        // Without a thread there is no sender, which reads as no answer.
        fastgate_base::questions::beside(move || {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let _ = send.send(repo.read(&words).ok());
        });
        Self(receive)
    }

    /// The files and the folders that Git ignores in the checkout of `repo`, asked for now. The
    /// question does not need the list of the files, because --ignored reverses the exclusion
    /// rules, so both can run at once.
    pub(super) fn ignored(repo: &Repo) -> Self {
        // A path is never read as a pattern.
        let words = ["--literal-pathspecs", "ls-files", "-z", "--others"];
        let ignored = ["--exclude-standard", "--directory", "--ignored"];
        Self::of(repo, &[&words[..], &ignored].concat())
    }

    /// What Git printed.
    fn bytes(self, until: Instant) -> Result<Vec<u8>, Stop> {
        let left = until.saturating_duration_since(Instant::now());
        match self.0.recv_timeout(left) {
            Ok(Some(bytes)) => Ok(bytes),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(Stop::Late),
            _ => {
                let why = "`git ls-files` could not answer for the checkout";
                Err(Stop::Refused(why.into()))
            }
        }
    }

    /// What Git printed, cut at each NUL.
    fn wait(self, until: Instant) -> Result<Vec<String>, Stop> {
        texts(&self.bytes(until)?)
    }
}

impl Tree {
    fn ask(&self, args: &[&str]) -> Answer {
        // A path is never read as a pattern.
        self.run(&[&["--literal-pathspecs", "ls-files", "-z"], args].concat())
    }

    fn run(&self, words: &[&str]) -> Answer {
        Answer::of(&self.repo, words)
    }

    pub(super) fn head(&self) -> Head {
        let at = |file: &str| Stamp::at(&self.repo.git_dir.join(file)).ok().flatten();
        Head(["HEAD", "logs/HEAD"].map(|file| at(file).map(|(_, stamp)| stamp)))
    }

    /// Every path in the index, and every file that Git would add. A nested repository is one path
    /// with a slash at its end. Paths are relative to this tree.
    /// Each line of the index is fed into `index`, so its digest says what is staged.
    pub(super) fn files(
        &mut self,
        index: &mut Sha256,
        until: Instant,
        first: bool,
    ) -> Result<(Vec<Tracked>, Vec<String>), Stop> {
        let mut rows = self.rows(until, first)?;
        // The list of ignored warnings is no input of any check.
        let ignored = self.prefix.is_empty();
        let ignored = ignored.then(|| self.repo.prefix.clone() + IGNORED);
        let is_ignored = |path: &str| ignored.as_deref() == Some(path);
        rows.loose.retain(|path| !is_ignored(path));
        let mut tracked = Vec::with_capacity(rows.tracked.len());
        for row in rows.tracked {
            if row
                .split_once('\t')
                .is_some_and(|(_, path)| is_ignored(path))
            {
                continue;
            }
            feed(index, self.prefix.as_bytes(), row.as_bytes());
            let unknown = || Stop::Refused("Git's index has an entry of an unknown form".into());
            tracked.push(parse(&row).ok_or_else(unknown)?);
        }
        self.folders.extend(rows.folders);
        if self.prefix.is_empty() {
            Arc::make_mut(&mut self.untracked).extend(
                rows.loose
                    .iter()
                    .map(|p| p.trim_end_matches('/').to_owned()),
            );
        }
        Ok((tracked, rows.loose))
    }

    /// The checkout's rows. A `first` look takes the listing that a reader before it made, when no
    /// look took it yet. Any other look asks Git, and the readers after it take that answer. A
    /// submodule asks Git itself.
    fn rows(&self, until: Instant, first: bool) -> Result<Rows, Stop> {
        if !self.prefix.is_empty() {
            return Rows::of(&self.listed(until)?);
        }
        if !first {
            let reading = self.repo.reading();
            let listed = self.listed(until)?;
            return Rows::of(&self.repo.keep_look(reading, listed));
        }
        match self.repo.listing_for_look(until) {
            ForLook::Taken(listed) => Rows::of(&listed),
            ForLook::Late => Err(Stop::Late),
            ForLook::Own(turn) => Rows::of(&turn.keep(self.listed(until)?)),
        }
    }

    fn listed(&self, until: Instant) -> Result<LsFiles, Stop> {
        LsFiles::read(|words| self.run(words).bytes(until))
    }

    /// Ignored files and directory roots, from the question that was `asked` before for the
    /// project's checkout, or from one put now.
    pub(super) fn ignored(
        &self,
        asked: &mut Option<Answer>,
        until: Instant,
    ) -> Result<Vec<String>, Stop> {
        let asked = asked.take_if(|_| self.prefix.is_empty());
        let mut paths = asked
            .unwrap_or_else(|| Answer::ignored(&self.repo))
            .wait(until)?;
        paths.sort_unstable();
        paths.dedup_by(|path, above| above.ends_with('/') && path.starts_with(above.as_str()));
        Ok(paths)
    }

    /// Those of `paths` whose files Git says are not the blobs of its index.
    pub(super) fn modified(
        &self,
        paths: &[&str],
        until: Instant,
    ) -> Result<BTreeSet<String>, Stop> {
        let mut found = BTreeSet::new();
        let mut rest = paths;
        while !rest.is_empty() {
            let mut size = 0;
            let fits = rest.iter().take_while(|path| {
                size += path.len() + 3;
                size <= WORDS
            });
            let (batch, more) = rest.split_at(fits.count().max(1));
            let asked = self.ask(&[&["--modified", "--"], batch].concat());
            found.extend(asked.wait(until)?);
            rest = more;
        }
        Ok(found)
    }
}

/// `<tag> <mode> <blob> <stage>\t<path>`. The tag `H` says that Git compares the file with the
/// index; any other tag says that it trusts the index or that the path is in conflict.
fn parse(line: &str) -> Option<Tracked> {
    let (head, path) = line.split_once('\t')?;
    let mut words = head.split(' ');
    let (tag, mode, blob, stage) = (words.next()?, words.next()?, words.next()?, words.next()?);
    Some(if mode == "160000" {
        Tracked::Submodule(path.into())
    } else if tag == "H" && stage == "0" && forbidden(path.as_ref()) {
        Tracked::Private(path.into(), blob.into())
    } else {
        Tracked::File(path.into())
    })
}

/// The checkout at a submodule's path, or `None` when it is not checked out.
pub(super) fn submodule(root: &Path, path: &str) -> Result<Option<Repo>, Stop> {
    let full = root.join(path);
    let failed = |why| unreadable(path, &why);
    match Stamp::at(&full).map_err(failed)? {
        None => return Ok(None),
        Some((meta, _)) if !meta.is_dir() => {
            return Err(refused(path, "is a submodule, but no folder is there"));
        }
        Some(_) => {}
    }
    if Stamp::at(&full.join(".git")).map_err(failed)?.is_none() {
        let empty = fs::read_dir(&full).map_err(failed)?.next().is_none();
        return match empty {
            true => Ok(None),
            false => Err(refused(path, "is a submodule with files but no checkout")),
        };
    }
    // The variables a hook sets name the outer checkout, so they say nothing here.
    let repo = Repo::open_with(&full, &Inherited::default()).ok();
    let repo = repo.filter(|repo| repo.prefix.is_empty());
    repo.map(Some)
        .ok_or_else(|| refused(path, "is a submodule that Git cannot open"))
}
