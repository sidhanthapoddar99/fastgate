//! Where a path through links leads inside one folder, and a symbolic link made the same way on
//! every platform, for tests and fixtures that need one.

use super::windows_rules::Input;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The place that `path` leads to, or `None` when one step on the way leaves `root`, is missing or
/// is refused by `step`. `step` gets each place in order, also one that a later `..` takes off the
/// path, and whether it is a link.
pub fn within(root: &Path, path: &Path, step: impl FnMut(&Path, bool) -> bool) -> Option<PathBuf> {
    trace_within(root, path, step, |_, _, _| true)
}

/// As `within`, with the metadata and exact text of each link used by the
/// walk. A caller that cannot record a hop can reject the resolution.
pub fn trace_within(
    root: &Path,
    path: &Path,
    mut step: impl FnMut(&Path, bool) -> bool,
    mut hop: impl FnMut(&Path, &std::fs::Metadata, &Path) -> bool,
) -> Option<PathBuf> {
    let mut pending: VecDeque<_> = components(path.strip_prefix(root).ok()?).collect();
    let mut at = root.to_path_buf();
    let mut hops = 0;
    while let Some(next) = pending.pop_front() {
        if next == ".." {
            if at == root || !at.pop() {
                return None;
            }
            continue;
        }
        at.push(next);
        let meta = at.symlink_metadata().ok()?;
        // Junctions and symbolic links must both supply a readable hop.
        let link = Input::of(&meta) == Input::Redirect;
        if !step(&at, link) {
            return None;
        }
        if !link {
            continue;
        }
        hops += 1;
        if hops > 40 {
            return None;
        }
        let target = at.read_link().ok()?;
        if !hop(&at, &meta, &target) {
            return None;
        }
        let target = crate::path::plain(target);
        at.pop();
        let rest = if target.is_absolute() {
            at = root.to_path_buf();
            target.strip_prefix(root).ok()?
        } else {
            &target
        };
        for part in components(rest).rev() {
            pending.push_front(part);
        }
    }
    at.starts_with(root).then_some(at)
}

fn components(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components()
        .filter(|part| !matches!(part, Component::CurDir))
        .map(|part| part.as_os_str().to_owned())
}

/// Makes `link` a symbolic link to `original`. Windows makes a folder link when `original` is a
/// folder and a file link otherwise. Where Windows refuses to make links for this account, the
/// error says so, so a test that needs a link fails loudly instead of passing without one.
pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(original, link)
    }
    #[cfg(windows)]
    {
        let made = if original.is_dir() {
            std::os::windows::fs::symlink_dir(original, link)
        } else {
            std::os::windows::fs::symlink_file(original, link)
        };
        made.map_err(|why| {
            io::Error::new(
                why.kind(),
                format!(
                    "Windows refused to make the link {}; links need Developer Mode or the \
                     privilege to create symbolic links: {why}",
                    link.display()
                ),
            )
        })
    }
}

#[cfg(all(test, windows))]
#[test]
fn a_junction_is_not_a_plain_folder_on_the_way_to_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::path::canonical(dir.path()).unwrap();
    let root = root.as_path();
    std::fs::create_dir(root.join("destination")).unwrap();
    std::fs::write(root.join("destination/file"), "inside").unwrap();
    let made = std::process::Command::new("cmd.exe")
        .current_dir(root)
        .args(["/d", "/c", "mklink", "/J", "alias", "destination"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let resolve = |name: &str| within(root, &root.join(name), |_, link| !link);
    assert!(resolve("destination/file").is_some());
    assert!(resolve("alias/file").is_none());
    let mut hops = Vec::new();
    let found = trace_within(
        root,
        &root.join("alias/file"),
        |_, _| true,
        |at, _, target| {
            hops.push((at.to_owned(), crate::path::plain(target.to_owned())));
            true
        },
    );
    assert_eq!(found, Some(root.join("destination/file")));
    assert_eq!(hops, [(root.join("alias"), root.join("destination"))]);
}
