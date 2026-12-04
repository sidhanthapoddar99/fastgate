use super::{canonical, git, refusal};
use fastgate_diag::Result;
use fastgate_git::{Inherited, Repo};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::Command;

/// Merge-tree writes its result objects. Keep predicted objects in a separate database, because
/// a speculative merge needs no ref, index, worktree or permanent object in the repository.
pub(super) struct Preview<'a> {
    repo: &'a Path,
    objects: tempfile::TempDir,
    alternate: OsString,
}

impl<'a> Preview<'a> {
    pub(super) fn open(repo: &'a Path) -> Result<Self> {
        let common = Repo::open_with(repo, &Inherited::default())?.common_dir()?;
        let real = canonical(&common.join("objects"))?;
        let objects = tempfile::Builder::new()
            .prefix("fastgate-land-")
            .tempdir_in(common)
            .map_err(|e| {
                refusal(
                    repo,
                    format!("cannot create a temporary merge object database: {e}"),
                )
            })?;
        Ok(Self {
            repo,
            objects,
            alternate: quoted_alternate(&real),
        })
    }

    pub(super) fn tree(&self, branch: &str, head: &str, other: &str, base: &str) -> Result<String> {
        if !is_oid(head.as_bytes()) || !is_oid(base.as_bytes()) {
            return Err(refusal(
                self.repo,
                "a landing does not name a full commit ID",
            ));
        }
        let output = git::run(
            &mut self.command(),
            self.repo,
            &[
                "merge-tree",
                "--write-tree",
                "--no-messages",
                "--name-only",
                "-z",
                head,
                base,
            ],
            Some(1),
        )?;
        let (tree, paths) = read_merge(self.repo, &output.stdout)?;
        if output.status.success() {
            return Ok(tree);
        }
        let mut error = refusal(self.repo, format!("`{branch}` conflicts with `{other}`"));
        error.notes = paths
            .into_iter()
            .map(|path| format!("conflict: {path:?}"))
            .collect();
        Err(error)
    }

    pub(super) fn commit(&self, tree: &str, head: &str, base: &str) -> Result<String> {
        if head == base {
            return Ok(head.to_owned());
        }
        let mut command = self.command();
        command
            .env("GIT_AUTHOR_NAME", "fastgate")
            .env("GIT_AUTHOR_EMAIL", "fastgate@localhost")
            .env("GIT_COMMITTER_NAME", "fastgate")
            .env("GIT_COMMITTER_EMAIL", "fastgate@localhost")
            .args(["-c", "commit.gpgsign=false"]);
        let output = git::run(
            &mut command,
            self.repo,
            &[
                "commit-tree",
                tree,
                "-p",
                head,
                "-p",
                base,
                "-m",
                "Preflight merge",
            ],
            None,
        )?;
        read_oid(
            self.repo,
            output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout),
        )
    }

    fn command(&self) -> Command {
        let mut command = git::git_command(self.repo);
        command
            .env("GIT_OBJECT_DIRECTORY", self.objects.path())
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.alternate);
        command
    }
}

fn read_merge<'a>(repo: &Path, bytes: &'a [u8]) -> Result<(String, Vec<&'a OsStr>)> {
    // Older Git prints a newline for a clean merge even when `-z` is present; a conflict's paths
    // are always terminated with NUL.
    if let Some(line) = bytes.strip_suffix(b"\n").filter(|line| is_oid(line)) {
        return Ok((read_oid(repo, line)?, Vec::new()));
    }
    let fields = bytes
        .strip_suffix(b"\0")
        .ok_or_else(|| refusal(repo, "git merge-tree output has no terminator"))?;
    let mut fields = fields.split(|byte| *byte == 0);
    let tree = read_oid(repo, fields.next().unwrap_or_default())?;
    let paths = fields
        .filter(|path| !path.is_empty())
        .map(OsStr::from_bytes)
        .collect();
    Ok((tree, paths))
}

fn read_oid(repo: &Path, bytes: &[u8]) -> Result<String> {
    if !is_oid(bytes) {
        return Err(refusal(repo, "Git did not report a full object ID"));
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn is_oid(bytes: &[u8]) -> bool {
    matches!(bytes.len(), 40 | 64) && bytes.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The alternates list uses `:` to separate entries and accepts Git's C-quoted paths.
fn quoted_alternate(path: &Path) -> OsString {
    let mut bytes = vec![b'"'];
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'\\' | b'"' => bytes.extend([b'\\', byte]),
            b'\n' => bytes.extend(b"\\n"),
            b'\r' => bytes.extend(b"\\r"),
            b'\t' => bytes.extend(b"\\t"),
            _ => bytes.push(byte),
        }
    }
    bytes.push(b'"');
    OsString::from_vec(bytes)
}
