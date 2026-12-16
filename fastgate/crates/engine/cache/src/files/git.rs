//! The questions put to Git. Git alone decides what it tracks and what it ignores.

use super::Stop;
use super::stamp::{Stamp, refused, unreadable};
use crate::key::feed;
use fastgate_base::forbidden;
use fastgate_workspace::git::{Inherited, LsFiles, Repo};
use sha2::Sha256;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;
use std::{fs, thread};

/// The most text of paths in one command. Windows takes 32 KiB for the whole command line.
const WORDS: usize = 24 << 10;

/// How [`super::Files::again`] names a move of HEAD.
pub const HEAD_LOG: &str = ".git/logs/HEAD";

/// The project's checkout, or a submodule's inside it.
pub(super) struct Tree {
    /// Where it lies in the project's checkout, with a slash at its end, or empty.
    pub(super) prefix: String,
    pub(super) repo: Repo,
}

/// When HEAD last moved. A branch that was checked out and left again leaves every file as it was,
/// but not these two files of Git's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Head([Option<Stamp>; 2]);

/// A path in Git's index.
pub(super) enum Tracked {
    File(String),
    /// A credential file whose blob Git can vouch for, and the blob's ID.
    Private(String, String),
    Submodule(String),
}

/// Git's answer, which comes from a thread of its own, so a file system that stalls never holds
/// the caller past its time.
struct Answer(mpsc::Receiver<Option<Vec<u8>>>);

impl Answer {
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

/// Git's answer cut at each NUL.
fn texts(bytes: &[u8]) -> Result<Vec<String>, Stop> {
    let texts = bytes
        .split(|&byte| byte == 0)
        .filter(|text| !text.is_empty());
    let texts = texts.map(|text| String::from_utf8(text.to_vec()));
    texts
        .collect::<Result<_, _>>()
        .map_err(|_| Stop::Refused("Git lists a path that is not UTF-8".into()))
}

impl Tree {
    fn ask(&self, args: &[&str]) -> Answer {
        let repo = self.repo.clone();
        // A path is never read as a pattern.
        let words = ["--literal-pathspecs", "ls-files", "-z"].iter().chain(args);
        let words: Vec<String> = words.map(|&word| word.into()).collect();
        let (send, receive) = mpsc::channel();
        // Without a thread there is no sender, which reads as no answer.
        let _ = thread::Builder::new().spawn(move || {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let _ = send.send(repo.read(&words).ok());
        });
        Answer(receive)
    }

    pub(super) fn head(&self) -> Head {
        let at = |file: &str| Stamp::at(&self.repo.git_dir.join(file)).ok().flatten();
        Head(["HEAD", "logs/HEAD"].map(|file| at(file).map(|(_, stamp)| stamp)))
    }

    /// Every path in the index, and every file that Git would add. A nested repository is one path
    /// with a slash at its end. Paths are relative to this tree.
    /// Each line of the index is fed into `index`, so its digest says what is staged.
    /// A `first` look takes the listing this process kept while the index is the same file. Every
    /// listing Git gives here is kept in its place, so the next first look takes the newest.
    pub(super) fn files(
        &self,
        index: &mut Sha256,
        until: Instant,
        first: bool,
    ) -> Result<(Vec<Tracked>, Vec<String>), Stop> {
        let ask = || -> Result<LsFiles, Stop> {
            let others = self.ask(&["--others", "--exclude-standard"]);
            let tracked = self.ask(&["-v", "-s"]).bytes(until)?;
            let untracked = others.bytes(until)?;
            Ok(LsFiles { tracked, untracked })
        };
        let kept = first.then(|| self.repo.kept_listing()).flatten();
        let listed = match kept {
            Some(listed) => listed,
            None => self.repo.list_and_keep(ask)?,
        };
        let tracked = texts(&listed.tracked)?;
        for line in &tracked {
            feed(index, self.prefix.as_bytes(), line.as_bytes());
        }
        let tracked = tracked
            .iter()
            .map(|line| parse(line))
            .collect::<Option<_>>();
        let why = "Git's index has an entry of an unknown form";
        let tracked = tracked.ok_or_else(|| Stop::Refused(why.into()))?;
        Ok((tracked, texts(&listed.untracked)?))
    }

    /// What Git ignores: files, and folders with a slash at their end. A folder that holds only
    /// ignored files is one folder, and nothing inside a folder is named again.
    /// The second list holds each folder in which Git tracks nothing and that it does not ignore.
    pub(super) fn ignored(&self, until: Instant) -> Result<(Vec<String>, Vec<String>), Stop> {
        let flags = ["--others", "--exclude-standard", "--directory"];
        let folders = self.ask(&flags);
        let mut paths = self
            .ask(&[&flags[..], &["--ignored"]].concat())
            .wait(until)?;
        paths.sort_unstable();
        paths.dedup_by(|path, above| above.ends_with('/') && path.starts_with(above.as_str()));
        let mut folders = folders.wait(until)?;
        folders.retain(|path| path.ends_with('/'));
        Ok((paths, folders))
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
