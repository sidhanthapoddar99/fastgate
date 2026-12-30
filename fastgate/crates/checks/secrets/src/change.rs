//! A diff after a commit header belongs to that commit, so the current files come first.
//! Changes made by a merge itself are seen only as they stand in the files now. Every commit
//! message goes out with a push, even for merges, empty commits and changes outside the project.

mod base;
mod closed;
mod files;
mod messages;
mod stream;

use crate::{Base, Place, Report, Secrets, Unknown, clean};
use fastgate_workspace::git::Repo;
use std::collections::HashMap;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

pub(super) struct Change {
    repo: Repo,
    diff: Repo,
    _scratch: tempfile::TempDir,
    range: base::Range,
    paths: Vec<String>,
    new: Vec<String>,
    commits: HashMap<String, usize>,
    pushed: HashMap<String, bool>,
}

impl Change {
    pub(super) fn open(root: &Path, base: Base<'_>, report: &mut Report) -> Result<Self, Unknown> {
        let repo = Repo::open_kept(root).map_err(|_| Unknown::git())?;
        let mut range = base::resolve(&repo, base)?;
        report.base = range.name.take().map(clean);
        if report.base.is_none() {
            report.unknown = Some(Unknown {
                why: "Only uncommitted changes were checked. No landing branch is known.".into(),
                way_out: "Use `--base`, set `merge.into` or set `origin/HEAD`.".into(),
            });
        }
        let scope = repo.prefix.strip_suffix('/').unwrap_or(".");
        let paths = vec![format!(":(literal){scope}")];
        let new = files::names(&repo)?;
        let (scratch, diff) = repo.for_diff().map_err(|_| Unknown::git())?;
        Ok(Self {
            repo,
            diff,
            _scratch: scratch,
            range,
            paths,
            new,
            commits: HashMap::new(),
            pushed: HashMap::new(),
        })
    }

    pub(super) fn write(
        &mut self,
        deadline: Instant,
        out: impl Write,
        rules: &Secrets,
        report: &mut Report,
    ) -> io::Result<()> {
        closed::inspect(self, rules, report, deadline)?;
        let mut out = BufWriter::new(out);
        for diff in self.range.diffs() {
            stream::patch(self, &diff, deadline, &mut out)?;
        }
        files::untracked(self, &mut out, report, rules, deadline)?;
        report.binary.sort_unstable();
        report.binary.dedup();
        if let Some(range) = &self.range.history {
            let log = ["log", "-p", "--format=medium", "--no-abbrev-commit", range];
            stream::patch(self, &log, deadline, &mut out)?;
            let format = "--format=tformat:%H%x00%B";
            let args = ["log", "--no-patch", format, "-z", range];
            let mut commits = HashMap::new();
            stream::read(self, &args, &[], deadline, |input| {
                messages::write(input, &mut out, &mut commits)
            })?;
            self.commits = commits;
        }
        out.flush()
    }

    /// Match a report entry to the exact input. A synthetic message name takes precedence
    /// over a Git attribute left over from the last patch in the stream.
    pub(super) fn origin<'a>(&self, path: &'a str, id: Option<&'a str>) -> Option<Origin<'a>> {
        let (path, id) = match path.strip_prefix(messages::PREFIX) {
            Some(id) => ("", Some(id)),
            None => {
                let name = path.strip_prefix(&self.repo.prefix)?;
                if !fastgate_base::path::checkout_label(name) {
                    return None;
                }
                (name, id)
            }
        };
        let order = match id {
            Some(id) => Some(*self.commits.get(id)?),
            None => None,
        };
        Some(Origin { path, id, order })
    }

    pub(super) fn place(
        &mut self,
        path: &str,
        oldest: Option<&str>,
        gone: bool,
    ) -> Result<Place, Unknown> {
        let Some(id) = oldest else {
            return Ok(Place::Files);
        };
        let pushed = self.on_remote(id)?;
        let id = id.to_owned();
        Ok(if path.is_empty() {
            Place::Message { id, pushed }
        } else {
            Place::Commit { id, pushed, gone }
        })
    }

    fn on_remote(&mut self, id: &str) -> Result<bool, Unknown> {
        if let Some(&pushed) = self.pushed.get(id) {
            return Ok(pushed);
        }
        let contains = format!("--contains={id}");
        let args = [
            "--no-optional-locks",
            "for-each-ref",
            &contains,
            "--count=1",
            "--format=found",
            "refs/remotes/",
        ];
        let answer = self.repo.read(&args).map_err(|_| Unknown::git())?;
        let pushed = !answer.is_empty();
        self.pushed.insert(id.to_owned(), pushed);
        Ok(pushed)
    }
}

pub(super) struct Origin<'a> {
    pub(super) path: &'a str,
    pub(super) id: Option<&'a str>,
    pub(super) order: Option<usize>,
}
