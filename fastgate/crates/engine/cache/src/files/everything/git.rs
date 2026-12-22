//! Git's own state, for a unit that may ask Git anything. The commit and the files are not enough:
//! at the same commit an attributes file, a replaced object or a cut history changes what
//! `git log -p` prints.

use super::stamped;
use crate::Unkeyable;
use crate::files::Stop;
use crate::files::stamp::Stamp;
use crate::key::feed;
use fastgate_workspace::git::Repo;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use std::{env, fs, io};

/// The largest file that counts by its bytes. A larger one, such as a list of packed refs, counts
/// by its stamp.
const READ: u64 = 64 << 10;

/// The folders at the top of a Git folder that hold objects, which their names vouch for, and the
/// logs of past refs. Deeper down, such a name is a part of a branch's name.
const LEFT_OUT: [&str; 2] = ["objects", "logs"];

/// The digest of everything of `repo` that decides what Git answers beside the files: each small
/// file of its Git folders, its settings with the files that they name, the index, and Git itself.
pub(crate) fn state(repo: &Repo, until: Instant) -> Result<[u8; 32], Unkeyable> {
    let _timer = fastgate_base::trace::span("cache_git_state");
    let failed = |_| Stop::Refused("Git could not say what its own state is".into());
    let common = repo.common_dir().map_err(failed)?;
    let mut hash = Sha256::new();
    feed(&mut hash, b"index", &repo.index_entries().map_err(failed)?);
    let args = ["config", "--list", "--null", "--show-origin"];
    let settings = repo.read(&args).map_err(failed)?;
    feed(&mut hash, b"settings", &settings);
    for file in named(&settings, &repo.top)
        .into_iter()
        .chain(defaults(repo))
    {
        feed(&mut hash, b"named", file.as_os_str().as_encoded_bytes());
        followed(&file, &mut hash)?;
    }
    feed(&mut hash, b"version", version(repo)?);
    // Another repository whose objects Git reads here too.
    followed(&common.join("objects/info/alternates"), &mut hash)?;
    small_files(&common, Some("worktrees"), until, &mut hash)?;
    // A linked worktree has a folder of its own inside the shared one.
    if repo.git_dir != common {
        feed(&mut hash, b"worktree", b"");
        small_files(&repo.git_dir, None, until, &mut hash)?;
    }
    Ok(hash.finalize().into())
}

/// Adds every file below `top` but the objects, the logs and `beside`, a folder of `top` itself.
fn small_files(
    top: &Path,
    beside: Option<&str>,
    until: Instant,
    hash: &mut Sha256,
) -> Result<(), Stop> {
    let mut folders = vec![top.to_owned()];
    while let Some(folder) = folders.pop() {
        if Instant::now() >= until {
            return Err(Stop::Late);
        }
        let entries = fs::read_dir(&folder).map_err(|why| unread(&why))?;
        let mut entries = entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()
            .map_err(|why| unread(&why))?;
        entries.sort_unstable();
        for name in entries {
            let path = folder.join(&name);
            let named = |other: &str| name.to_str() == Some(other);
            let own = folder == top;
            // Git rewrites its index with fresh stamps of the files. What it lists counts by itself.
            if own && (named("index") || beside.is_some_and(named)) {
                continue;
            }
            // Some tools share a repository by links to its folders.
            let is_dir = path.is_dir();
            if own && is_dir && LEFT_OUT.into_iter().any(named) {
                continue;
            }
            let inside = path.strip_prefix(top).unwrap_or(&path);
            feed(hash, b"path", inside.as_os_str().as_encoded_bytes());
            linked(&path, hash)?;
            if is_dir {
                folders.push(path);
            } else {
                followed(&path, hash)?;
            }
        }
    }
    Ok(())
}

/// Adds the text of a link at `path`.
fn linked(path: &Path, hash: &mut Sha256) -> Result<(), Stop> {
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        let leads = fs::read_link(path).map_err(|why| unread(&why))?;
        feed(hash, b"link", leads.as_os_str().as_encoded_bytes());
    }
    Ok(())
}

/// Adds the file that `path` leads to, or that nothing is there.
fn followed(path: &Path, hash: &mut Sha256) -> Result<(), Stop> {
    let Some((meta, stamp)) = Stamp::behind(path).map_err(|why| unread(&why))? else {
        feed(hash, b"absent", b"");
        return Ok(());
    };
    if !meta.is_file() || meta.len() > READ {
        stamped(hash, &meta, &stamp);
        return Ok(());
    }
    match fs::read(path) {
        Ok(bytes) => feed(hash, b"bytes", &bytes),
        Err(why) if why.kind() == io::ErrorKind::NotFound => feed(hash, b"absent", b""),
        // A key of the user, say. Nothing that Git runs for this user can read it either.
        Err(_) => stamped(hash, &meta, &stamp),
    }
    Ok(())
}

/// Every file that one of `settings` names by a path outside the lists above: `~/…`, one from the
/// root, or one from the top of the checkout. `settings` holds an origin and a `key\nvalue` in turn.
fn named(settings: &[u8], top: &Path) -> Vec<PathBuf> {
    let home = env::home_dir();
    let fields = settings.split(|byte| *byte == 0);
    let values = fields.skip(1).step_by(2).filter_map(|field| {
        let (_, value) = std::str::from_utf8(field).ok()?.split_once('\n')?;
        (!value.is_empty() && !value.contains('\n')).then_some(value)
    });
    let paths = values.filter_map(|value| match value.strip_prefix("~/") {
        Some(below) => home.as_ref().map(|home| home.join(below)),
        None => Some(top.join(value)),
    });
    paths.filter(|path| path.is_file()).collect()
}

/// The attribute and ignore files that Git reads when no setting names one.
fn defaults(repo: &Repo) -> impl Iterator<Item = PathBuf> {
    static SYSTEM: OnceLock<PathBuf> = OnceLock::new();
    let system = SYSTEM.get_or_init(|| {
        // Only a newer Git can say it.
        let said = repo.read(&["var", "GIT_ATTR_SYSTEM"]).ok();
        let said = said.and_then(|said| String::from_utf8(said).ok());
        let path = said.map(|said| PathBuf::from(said.trim_end()));
        path.unwrap_or_else(|| "/etc/gitattributes".into())
    });
    let config = env::var_os("XDG_CONFIG_HOME").filter(|home| !home.is_empty());
    let config = config.map(PathBuf::from);
    let config = config.or_else(|| Some(env::home_dir()?.join(".config")));
    let own = config.into_iter().flat_map(|config| {
        let git = config.join("git");
        [git.join("attributes"), git.join("ignore")]
    });
    own.chain([system.clone()])
}

/// Git's own version, asked once by a process.
fn version(repo: &Repo) -> Result<&'static [u8], Stop> {
    static VERSION: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let version = VERSION.get_or_init(|| repo.read(&["version", "--build-options"]).ok());
    let failed = || Stop::Refused("Git could not say its own version".into());
    version.as_deref().ok_or_else(failed)
}

fn unread(why: &io::Error) -> Stop {
    Stop::Refused(format!("Git's own folder could not be read ({why})"))
}
