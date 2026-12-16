//! Discover the checkout's paths in one Git call when they fit on separate lines.

mod committed;
#[cfg(test)]
mod committed_tests;

use crate::git::run::{fail, git, line, value};
use fastgate_diag::codes;
use std::path::{Path, PathBuf};

pub(super) struct Paths {
    pub(super) top: PathBuf,
    pub(super) prefix: Vec<u8>,
    pub(super) git_dir: PathBuf,
    /// The common git directory, as the same call printed it, when the call could give it.
    pub(super) common: Option<PathBuf>,
}

pub(super) fn paths(root: &Path) -> fastgate_diag::Result<Paths> {
    let args = [
        "rev-parse",
        "--is-inside-work-tree",
        "--show-toplevel",
        "--show-prefix",
        "--absolute-git-dir",
        "--path-format=absolute",
        "--git-common-dir",
    ];
    if crate::git::in_a_checkout(root)
        && let Ok(ran) = git(root, &args, &[])
        && let Some(paths) = parse(&ran.stdout)
    {
        return Ok(paths);
    }
    // A distinct call for each value preserves embedded newlines and the original diagnostics.
    in_a_work_tree(root)?;
    let top = git(root, &["rev-parse", "--show-toplevel"], &[])?;
    let prefix = git(root, &["rev-parse", "--show-prefix"], &[])?;
    let git_dir = git(root, &["rev-parse", "--absolute-git-dir"], &[])?;
    Ok(Paths {
        top: PathBuf::from(value(top.stdout, "the work tree's path")?),
        prefix: prefix.stdout,
        git_dir: PathBuf::from(value(git_dir.stdout, "the git directory's path")?),
        common: None,
    })
}

/// Git prints these values verbatim with one newline after each field.
fn parse(bytes: &[u8]) -> Option<Paths> {
    let text = std::str::from_utf8(bytes).ok()?.strip_suffix('\n')?;
    let mut fields = text.split('\n');
    if fields.next()? != "true" {
        return None;
    }
    let top = Path::new(fields.next()?);
    let prefix = fields.next()?;
    let git_dir = Path::new(fields.next()?);
    let common = Path::new(fields.next()?);
    if fields.next().is_some()
        || !top.is_absolute()
        || !git_dir.is_absolute()
        || !common.is_absolute()
        || (!prefix.is_empty() && (Path::new(prefix).is_absolute() || !prefix.ends_with('/')))
        || text.contains('\0')
    {
        return None;
    }
    Some(Paths {
        top: top.to_owned(),
        prefix: prefix.as_bytes().to_vec(),
        git_dir: git_dir.to_owned(),
        common: Some(common.to_owned()),
    })
}

/// `root` is inside a git work tree, or the reason it is not. git exits 128 for many causes: only a
/// folder with no `.git` at or above it is outside git (FG3001); anything else is a checkout git
/// could not read, such as one owned by another user (FG3004). A git directory with no work tree is
/// FG3001.
fn in_a_work_tree(root: &Path) -> fastgate_diag::Result<()> {
    let inside = git(root, &["rev-parse", "--is-inside-work-tree"], &[128])?;
    if inside.code != Some(0) {
        let code = if crate::git::in_a_checkout(root) {
            &codes::git::GIT_FAILED
        } else {
            &codes::git::NOT_A_REPO
        };
        let cause = format!(
            "git cannot read a work tree at {}: {}",
            root.display(),
            inside.stderr
        );
        return Err(fail(code, cause));
    }
    if line(&inside.stdout) != "true" {
        let cause = format!(
            "{} is inside a git directory, not a work tree",
            root.display()
        );
        return Err(fail(&codes::git::NOT_A_REPO, cause));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path as Git prints it here: Git for Windows writes a drive before the slash.
    fn absolute(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }

    #[test]
    fn checkout_paths_keep_empty_prefixes_and_spaces() {
        let [work, git, common] = ["/work tree ", "/git dir ", "/common dir "].map(absolute);
        let output = format!("true\n{work}\n\n{git}\n{common}\n");
        let root = parse(output.as_bytes()).expect("one line for each value");
        assert_eq!(root.top, Path::new(&work));
        assert_eq!(root.git_dir, Path::new(&git));
        assert_eq!(root.common.as_deref(), Some(Path::new(&common)));
        assert!(root.prefix.is_empty());
        let [work, git, common] = ["/work tree", "/git dir", "/common"].map(absolute);
        let output = format!("true\n{work}\nsub dir/\n{git}\n{common}\n");
        let nested = parse(output.as_bytes()).expect("a nested checkout");
        assert_eq!(nested.prefix, b"sub dir/");
    }

    #[test]
    fn a_newline_in_any_field_needs_individual_queries() {
        for output in [
            b"true\n/work tree\nextra\nsub/\n/git dir\n/common\n".as_slice(),
            b"true\n/work tree\nsub\nextra/\n/git dir\n/common\n",
            b"true\n/work tree\nsub/\n/git dir\nextra\n/common\n",
            b"true\n/work tree\nsub/\n/git dir\n/common\nextra\n",
        ] {
            assert!(parse(output).is_none(), "{output:?}");
        }
    }

    #[test]
    fn missing_malformed_and_non_utf8_fields_need_individual_queries() {
        for output in [
            b"true\n/work\nsub/\n/git\n/common".as_slice(),
            b"true\n/work\nsub/\n/git\n",
            b"true\n/work\n\n",
            b"true\n/work\n\n\n\n",
            b"true\nwork\nsub/\n/git\n/common\n",
            b"true\n/work\nsub/\ngit\n/common\n",
            b"true\n/work\nsub/\n/git\ncommon\n",
            b"true\n/work\n/sub/\n/git\n/common\n",
            b"true\n/work\nsub\n/git\n/common\n",
            b"false\n/work\nsub/\n/git\n/common\n",
            b"true\n/work\n\xff/\n/git\n/common\n",
            b"true\n/work\0\nsub/\n/git\n/common\n",
        ] {
            assert!(parse(output).is_none(), "{output:?}");
        }
    }
}
