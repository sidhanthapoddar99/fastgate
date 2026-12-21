//! What must not stand in the way when a checkout's files move from one commit to another.
//!
//! `git read-tree -m -u` refuses an untracked file in the way, but it overwrites an ignored file,
//! replaces an ignored link to a folder with a real folder, and leaves an initialized submodule's
//! own checkout where it was. A person's local settings and caches are often ignored, so each path
//! the move adds is checked first, folder by folder from the top, without following a link: a
//! file, a link or a folder of untracked files where the move puts something is refused, unless the
//! old commit tracks it, because then git replaces a clean tracked file. Paths keep git's own
//! bytes.

use crate::git::short;
use crate::resolve::refuse;
use fastgate_diag::codes::git as code;
use fastgate_workspace::git::run_git;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A gitlink's mode: a submodule's commit.
const GITLINK: &[u8] = b"160000";
/// The mode of a path that a commit does not have.
const ABSENT: &[u8] = b"000000";
/// How many paths one git command names, so its command line fits on every system.
const ASKED: usize = 100;

/// One path the move changes, from `git diff-tree --raw`.
struct Changed {
    old_mode: Vec<u8>,
    new_mode: Vec<u8>,
    /// Whether the new commit has the path: an addition, a change or a type change.
    lands: bool,
    path: Vec<u8>,
}

/// Refuses a move of `checkout` from `from` to `to` that would overwrite or replace something of
/// the person's, or move a submodule whose own checkout git would leave behind.
pub(crate) fn check(checkout: &Path, from: &str, to: &str) -> fastgate_diag::Result<()> {
    let changed = changes(checkout, from, to)?;
    for entry in &changed {
        let gitlink = entry.old_mode == GITLINK || entry.new_mode == GITLINK;
        if gitlink && live_submodule(checkout, &entry.path)? {
            return Err(submodule(checkout, &entry.path, from, to));
        }
    }
    let landing: BTreeSet<&[u8]> = changed
        .iter()
        .filter(|entry| entry.lands)
        .map(|entry| entry.path.as_slice())
        .collect();
    // A real folder above a landing path is in nobody's way: git puts the path inside it.
    let blocking: Vec<(Vec<u8>, Kind)> = standing(checkout, &landing)?
        .into_iter()
        .filter(|(path, kind)| *kind == Kind::Other || landing.contains(path.as_slice()))
        .collect();
    if blocking.is_empty() {
        return Ok(());
    }
    // A path the move changes or deletes is one the old commit tracks. Git is asked only about the
    // others, so a move that changes many files needs no command line that names them.
    let known: BTreeSet<&[u8]> = changed
        .iter()
        .filter(|entry| entry.old_mode != ABSENT)
        .map(|entry| entry.path.as_slice())
        .collect();
    let unknown: Vec<&[u8]> = blocking
        .iter()
        .map(|(path, _)| path.as_slice())
        .filter(|path| !known.contains(path))
        .collect();
    let tracked = tracked(checkout, from, &unknown)?;
    for (path, kind) in &blocking {
        if !known.contains(path.as_slice()) && !tracked.contains(path) {
            return Err(in_the_way(checkout, path));
        }
        if *kind == Kind::Folder {
            // A tracked folder becomes a file: anything in it the old commit lacks would go.
            survivors(checkout, from, path)?;
        }
    }
    Ok(())
}

/// What stands at a path on disk, read without following a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    /// A file, a link or anything else that is not a real folder.
    Other,
}

/// Each existing path at or above a path the move lands, with what stands there, down to the
/// first one that is not a real folder or does not exist. Each path is read once.
fn standing(
    checkout: &Path,
    landing: &BTreeSet<&[u8]>,
) -> fastgate_diag::Result<std::collections::BTreeMap<Vec<u8>, Kind>> {
    let mut read: std::collections::BTreeMap<Vec<u8>, Option<Kind>> = Default::default();
    for path in landing {
        let parts: Vec<&[u8]> = path.split(|byte| *byte == b'/').collect();
        for end in 1..=parts.len() {
            let prefix = parts[..end].join(&b'/');
            let kind = match read.get(&prefix) {
                Some(kind) => *kind,
                None => {
                    let kind = kind_at(&checkout.join(on_disk(&prefix)?))?;
                    read.insert(prefix, kind);
                    kind
                }
            };
            if kind != Some(Kind::Folder) {
                break;
            }
        }
    }
    Ok(read
        .into_iter()
        .filter_map(|(path, kind)| kind.map(|kind| (path, kind)))
        .collect())
}

/// What stands at `path`, or `None` when nothing does. A link, a Windows junction included, is
/// never followed.
fn kind_at(path: &Path) -> fastgate_diag::Result<Option<Kind>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(why) => {
            return Err(refuse(
                &code::MERGE_CHECKOUT_DIRTY,
                format!(
                    "{} cannot be read ({why}), so nothing moved",
                    path.display()
                ),
            ));
        }
    };
    Ok(Some(if meta.is_dir() && !is_link(&meta) {
        Kind::Folder
    } else {
        Kind::Other
    }))
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

/// Refuses a tracked folder that the move replaces with a file while it holds anything the old
/// commit does not track, because git would delete it.
fn survivors(checkout: &Path, from: &str, folder: &[u8]) -> fastgate_diag::Result<()> {
    let tracked = tracked_under(checkout, from, folder)?;
    let mut stack = vec![folder.to_vec()];
    while let Some(dir) = stack.pop() {
        let at = checkout.join(on_disk(&dir)?);
        let entries = std::fs::read_dir(&at).map_err(|why| {
            refuse(
                &code::MERGE_CHECKOUT_DIRTY,
                format!("{} cannot be read ({why}), so nothing moved", at.display()),
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|why| {
                refuse(
                    &code::MERGE_CHECKOUT_DIRTY,
                    format!("{} cannot be listed whole ({why})", at.display()),
                )
            })?;
            let mut path = dir.clone();
            path.push(b'/');
            path.extend_from_slice(&name_bytes(&entry.file_name())?);
            match kind_at(&entry.path())? {
                Some(Kind::Folder) => stack.push(path),
                Some(Kind::Other) if !tracked.contains(&path) => {
                    return Err(in_the_way(checkout, &path));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Every path the commit `from` tracks under `folder`.
fn tracked_under(
    checkout: &Path,
    from: &str,
    folder: &[u8],
) -> fastgate_diag::Result<BTreeSet<Vec<u8>>> {
    let mut args: Vec<std::ffi::OsString> = [
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        "--name-only",
        from,
        "--",
    ]
    .map(Into::into)
    .to_vec();
    args.push(on_disk(folder)?.into_os_string());
    let listed = run_git_os(checkout, &args)?;
    Ok(listed
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

/// The paths among `paths` that the commit `from` tracks, as a file, a link, a folder or a gitlink.
fn tracked(
    checkout: &Path,
    from: &str,
    paths: &[&[u8]],
) -> fastgate_diag::Result<BTreeSet<Vec<u8>>> {
    let mut found = BTreeSet::new();
    for batch in paths.chunks(ASKED) {
        // `ls-tree` matches each path exactly, with no wildcard, and lists it once.
        let mut args: Vec<std::ffi::OsString> = ["ls-tree", "-z", "--full-tree", from, "--"]
            .map(Into::into)
            .to_vec();
        for path in batch {
            args.push(on_disk(path)?.into_os_string());
        }
        let ran = run_git_os(checkout, &args)?;
        found.extend(ran.split(|byte| *byte == 0).filter_map(|line| {
            let tab = line.iter().position(|byte| *byte == b'\t')?;
            Some(line[tab + 1..].to_vec())
        }));
    }
    Ok(found)
}

/// Every path the move from `from` to `to` changes, with its modes, renames off.
fn changes(checkout: &Path, from: &str, to: &str) -> fastgate_diag::Result<Vec<Changed>> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--no-abbrev",
        from,
        to,
    ];
    parse_raw(&run_git(checkout, &args, &[])?.stdout)
}

/// `git diff-tree -z --raw` output: `:<old mode> <new mode> <old id> <new id> <status>` NUL
/// `<path>` NUL, per path. Anything cut short is an error, never a shorter list.
fn parse_raw(stdout: &[u8]) -> fastgate_diag::Result<Vec<Changed>> {
    let Some(body) = stdout
        .strip_suffix(b"\0")
        .or(stdout.is_empty().then_some(stdout))
    else {
        return Err(cut_short());
    };
    let fields: Vec<&[u8]> = if body.is_empty() {
        Vec::new()
    } else {
        body.split(|byte| *byte == 0).collect()
    };
    if !fields.len().is_multiple_of(2) {
        return Err(cut_short());
    }
    fields
        .chunks(2)
        .map(|pair| change(pair[0], pair[1]))
        .collect()
}

fn cut_short() -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::GIT_FAILED,
        "`git diff-tree` printed a record cut short, so the move's paths are not known".into(),
    )
}

/// One path's change from its `--raw` line and its path.
fn change(head: &[u8], path: &[u8]) -> fastgate_diag::Result<Changed> {
    let words: Vec<&[u8]> = head
        .strip_prefix(b":")
        .unwrap_or(head)
        .split(|byte| *byte == b' ')
        .collect();
    let [old_mode, new_mode, _, _, status] = words[..] else {
        return Err(refuse(
            &code::GIT_FAILED,
            format!(
                "`git diff-tree` printed `{}`, which is no change",
                String::from_utf8_lossy(head)
            ),
        ));
    };
    Ok(Changed {
        old_mode: old_mode.to_vec(),
        new_mode: new_mode.to_vec(),
        lands: status != b"D",
        path: path.to_vec(),
    })
}

/// Whether a submodule is checked out at `path`: a folder with its own `.git`.
fn live_submodule(checkout: &Path, path: &[u8]) -> fastgate_diag::Result<bool> {
    let at = checkout.join(on_disk(path)?);
    Ok(kind_at(&at)? == Some(Kind::Folder) && kind_at(&at.join(".git"))?.is_some())
}

/// A git path as a path on disk, with its bytes kept. On Windows git paths are UTF-8, and a path
/// that is not is refused rather than guessed.
fn on_disk(path: &[u8]) -> fastgate_diag::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(path)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(path).map(PathBuf::from).map_err(|_| {
            refuse(
                &code::MERGE_CHECKOUT_DIRTY,
                format!(
                    "the path `{}` is not UTF-8, so it cannot be checked here; nothing moved",
                    String::from_utf8_lossy(path)
                ),
            )
        })
    }
}

fn name_bytes(name: &std::ffi::OsStr) -> fastgate_diag::Result<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(name.as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        name.to_str()
            .map(|name| name.as_bytes().to_vec())
            .ok_or_else(|| {
                refuse(
                    &code::MERGE_CHECKOUT_DIRTY,
                    format!("the name `{}` is not UTF-8", name.to_string_lossy()),
                )
            })
    }
}

/// Runs a reading git command whose arguments are paths, and returns what it printed.
fn run_git_os(dir: &Path, args: &[std::ffi::OsString]) -> fastgate_diag::Result<Vec<u8>> {
    let mut git = fastgate_workspace::git::command(dir)?;
    git.args(args);
    let out = fastgate_base::launch::output(&mut git).map_err(|why| {
        refuse(
            &code::GIT_FAILED,
            format!("`git {}` could not start: {why}", args[0].to_string_lossy()),
        )
    })?;
    if !out.status.success() {
        return Err(refuse(
            &code::GIT_FAILED,
            format!(
                "`git {}` failed: {}",
                args[0].to_string_lossy(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(out.stdout)
}

fn in_the_way(checkout: &Path, path: &[u8]) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_CHECKOUT_DIRTY,
        format!(
            "{} has `{}`, which git does not track there, where the move puts a tracked path, and git would overwrite or replace it",
            checkout.display(),
            String::from_utf8_lossy(path)
        ),
    )
}

fn submodule(checkout: &Path, path: &[u8], from: &str, to: &str) -> Box<fastgate_diag::Diagnostic> {
    refuse(
        &code::MERGE_CHECKOUT_DIRTY,
        format!(
            "the submodule `{}` changes between {} and {}, and {} has it checked out, and git would move its commit but not its files",
            String::from_utf8_lossy(path),
            short(from),
            short(to),
            checkout.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::parse_raw;

    const ONE: &[u8] = b":100644 100644 aaaa bbbb M\0a.txt\0";

    #[test]
    fn whole_records_parse_and_a_record_cut_short_is_an_error() {
        assert_eq!(parse_raw(b"").unwrap().len(), 0);
        let parsed = parse_raw(ONE).unwrap();
        assert_eq!(parsed[0].path, b"a.txt");
        assert!(parsed[0].lands);
        assert!(parse_raw(&ONE[..ONE.len() - 1]).is_err(), "no closing NUL");
        assert!(
            parse_raw(b":100644 100644 aaaa bbbb M\0").is_err(),
            "a header with no path"
        );
        let mut two = ONE.to_vec();
        two.extend_from_slice(b":100644 000000 aaaa 0000 D\0");
        assert!(parse_raw(&two).is_err(), "a second header with no path");
    }
}
