//! Runs one git command and reads its output, with every failure as a diagnostic.

use fastgate_base::{launch, started::asking};
use fastgate_diag::{Diagnostic, codes};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

/// An error with this code and cause, boxed: a diagnostic is large, and it travels only on the cold
/// path of a failed git call.
pub(super) fn fail(
    code: &'static fastgate_diag::Code,
    cause: impl Into<String>,
) -> Box<Diagnostic> {
    Diagnostic::error(code, cause).boxed()
}

/// What a git command printed, when it exited 0 or with a code the caller expects.
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    /// git's own message, trimmed.
    pub stderr: String,
}

/// The variables that point git at a repository, an index or objects other than the ones it finds
/// from its folder, as the installed git lists them (`git rev-parse --local-env-vars`): `GIT_DIR`,
/// `GIT_WORK_TREE`, `GIT_INDEX_FILE` and the rest. A git hook sets some of them for the repository
/// that runs the hook.
fn local_vars() -> fastgate_diag::Result<&'static [String]> {
    static VARS: OnceLock<Result<Vec<String>, String>> = OnceLock::new();
    let vars = VARS.get_or_init(|| {
        // Nothing repository-local can be inherited without a Git variable. Check the
        // original name bytes so a non-Unicode hook variable still triggers the probe.
        if !std::env::vars_os().any(|(key, _)| {
            key.as_encoded_bytes()
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"GIT_"))
        }) {
            return Ok(Vec::new());
        }
        let _timer = fastgate_base::trace::span("git");
        let mut names = Command::new(fastgate_base::executable::program("git"));
        names
            .args(["rev-parse", "--local-env-vars"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
        let out = asking(|| launch::output(&mut names))
            .map_err(|e| format!("`git rev-parse --local-env-vars` could not start: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "`git rev-parse --local-env-vars` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .map(String::from)
            .collect())
    });
    vars.as_deref()
        .map_err(|why| fail(&codes::git::GIT_FAILED, why.clone()))
}

/// Every repository-local variable, config ones included. No test or step fastgate starts inherits
/// one: a hook's or `git bisect run`'s `GIT_DIR` names the caller's repository, never one a test
/// makes, and a `git init` under it rewrites the caller's config. A target's own `env` may still set
/// one.
pub fn workload_vars() -> fastgate_diag::Result<&'static [String]> {
    local_vars()
}

/// Local variables that carry config, not a repository: a container passes `safe.directory` this
/// way, and like the user's config files they are kept.
const CONFIG_VARS: [&str; 2] = ["GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT"];

/// Every repository-local variable but the config ones.
pub(super) fn repository_vars() -> fastgate_diag::Result<impl Iterator<Item = &'static str>> {
    let vars = local_vars()?.iter().map(String::as_str);
    Ok(vars.filter(|var| !CONFIG_VARS.contains(var)))
}

/// `git -C <dir>` with every repository-local variable but the config ones removed. The project
/// root is the one source of the repository: a `GIT_DIR` inherited from a hook in another checkout
/// would otherwise make git read that repository and its index, and the changed paths would be
/// another tree's.
pub fn command(dir: &Path) -> fastgate_diag::Result<Command> {
    let mut c = Command::new(fastgate_base::executable::program("git"));
    for var in repository_vars()? {
        c.env_remove(var);
    }
    c.arg("-C").arg(dir);
    Ok(c)
}

/// `git -C <dir> <args>`. An exit code outside `allowed` (0 is always allowed) is an error naming
/// the command and git's own message.
pub fn git(dir: &Path, args: &[&str], allowed: &[i32]) -> fastgate_diag::Result<Ran> {
    git_with(dir, args, allowed, None)
}

/// Whether Git ignores `folder` itself and tracks nothing in it. Git then names the folder and does
/// not look into it, so the answer costs the same for any size. When only rules for what is in it
/// match, Git names those files too, and a file that no rule matches could still come.
/// A folder inside such a folder is ignored with it.
pub fn ignored_whole(folder: &Path) -> fastgate_diag::Result<bool> {
    let (Some(parent), Some(name)) = (
        folder.parent(),
        folder.file_name().and_then(|it| it.to_str()),
    ) else {
        return Ok(false);
    };
    let literal = format!(":(literal){name}/");
    let args = [
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
        "--",
        &literal,
    ];
    match git(parent, &args, &[]) {
        Ok(listed) => Ok(listed.stdout == format!("{name}/\0").as_bytes()),
        // Git cannot answer from inside a folder that it ignores. The checkout's own folder is the
        // last to ask, because a repository around it knows nothing of what this one tracks.
        Err(_) if !parent.join(".git").exists() && ignored_whole(parent).unwrap_or(false) => {
            Ok(true)
        }
        Err(why) => Err(why),
    }
}

/// Whether Git's rules ignore the folder `missing` below `dir`, which need not be there yet.
pub fn would_ignore(dir: &Path, missing: &Path) -> bool {
    let mut folder = missing.as_os_str().to_owned();
    folder.push("/");
    let Some(folder) = folder.to_str() else {
        return false;
    };
    git(dir, &["check-ignore", "-q", "--", folder], &[]).is_ok()
}

/// As [`git`], reading `index` instead of the checkout's own index when one is given.
pub(super) fn git_with(
    dir: &Path,
    args: &[&str],
    allowed: &[i32],
    index: Option<&Path>,
) -> fastgate_diag::Result<Ran> {
    let mut c = command(dir)?;
    if let Some(index) = index {
        c.env("GIT_INDEX_FILE", index);
    }
    let _timer = fastgate_base::trace::span("git");
    settle(args, allowed, asking(|| launch::output(c.args(args))))
}

/// As [`git_with`], started now and answered when the caller asks, so another question runs beside
/// it.
pub(super) fn git_started(
    dir: &Path,
    args: &[&str],
    allowed: &[i32],
    index: Option<&Path>,
) -> fastgate_diag::Result<impl FnOnce() -> fastgate_diag::Result<Ran>> {
    let mut c = command(dir)?;
    if let Some(index) = index {
        c.env("GIT_INDEX_FILE", index);
    }
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let timer = fastgate_base::trace::span("git");
    let asked = launch::ask(&mut c);
    Ok(move || {
        let out = asked.and_then(launch::Asked::answer);
        drop(timer);
        settle(args, allowed, out)
    })
}

/// As [`git`], with `input` written to git's standard input, for a batch command that reads its
/// questions there. git may stop reading early and exit with an error, which its status reports.
pub(super) fn git_input(
    dir: &Path,
    args: &[&str],
    allowed: &[i32],
    input: &[u8],
) -> fastgate_diag::Result<Ran> {
    let mut c = command(dir)?;
    c.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let _timer = fastgate_base::trace::span("git");
    let out = launch::ask(&mut c).and_then(|mut asked| {
        let written = asked.stdin().map(|mut stdin| stdin.write_all(input));
        let out = asked.answer()?;
        match written {
            Some(Err(e)) if e.kind() != ErrorKind::BrokenPipe => Err(e),
            _ => Ok(out),
        }
    });
    settle(args, allowed, out)
}

/// A finished git command as [`Ran`], or the error naming the command and git's own message.
fn settle(
    args: &[&str],
    allowed: &[i32],
    out: std::io::Result<Output>,
) -> fastgate_diag::Result<Ran> {
    let shown = format!("git {}", args.join(" "));
    let out = out.map_err(|e| {
        let how = match e.kind() {
            ErrorKind::Interrupted => "was ended with fastgate".to_owned(),
            _ => format!("could not start: {e}"),
        };
        fail(&codes::git::GIT_FAILED, format!("`{shown}` {how}"))
    })?;
    let code = out.status.code();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() || code.is_some_and(|c| allowed.contains(&c)) {
        return Ok(Ran {
            code,
            stdout: out.stdout,
            stderr,
        });
    }
    let status = code.map_or("a signal".to_string(), |c| format!("exit {c}"));
    Err(fail(
        &codes::git::GIT_FAILED,
        format!("`{shown}` failed ({status}): {stderr}"),
    ))
}

/// One value git printed on its own line, such as a path, with only git's final newline removed,
/// because a path may itself hold a newline.
pub(super) fn value(bytes: Vec<u8>, what: &str) -> fastgate_diag::Result<String> {
    let mut bytes = bytes;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    String::from_utf8(bytes).map_err(|e| {
        fail(
            &codes::git::PATH_NOT_UTF8,
            format!(
                "{what} is not UTF-8: `{}`",
                String::from_utf8_lossy(e.as_bytes())
            ),
        )
    })
}

/// NUL-separated paths as UTF-8 strings. A path that is not UTF-8 is an error, because no rule can
/// be matched against it with certainty.
pub(super) fn nul_paths(bytes: &[u8]) -> fastgate_diag::Result<Vec<String>> {
    bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(path_string)
        .collect()
}

pub(super) fn path_string(path: &[u8]) -> fastgate_diag::Result<String> {
    String::from_utf8(path.to_vec()).map_err(|_| {
        fail(
            &codes::git::PATH_NOT_UTF8,
            format!("`{}` is not UTF-8", String::from_utf8_lossy(path)),
        )
    })
}

/// The first line of a command's output, without its newline.
pub(super) fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_inside_an_ignored_one_is_ignored_up_to_its_own_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"], &[]).unwrap();
        std::fs::write(root.join(".gitignore"), "/target\n").unwrap();
        for folder in ["target/one", "target/own/inner", "kept/one"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        assert!(ignored_whole(&root.join("target/one")).unwrap());
        assert!(!ignored_whole(&root.join("kept/one")).unwrap());
        // A repository that Git cannot read has no answer, whatever the one around it ignores.
        std::fs::write(root.join("target/own/.git"), "gitdir: nowhere\n").unwrap();
        assert!(ignored_whole(&root.join("target/own/inner")).is_err());
        for (missing, ignored) in [("target/new/one", true), ("kept/new", false)] {
            assert_eq!(would_ignore(root, Path::new(missing)), ignored, "{missing}");
        }
    }

    #[test]
    fn every_repository_local_variable_is_removed() {
        // The process-wide probe only runs when there is something to remove.
        if std::env::var_os("FG_GIT_HOOK_TEST").is_none() {
            let out = Command::new(std::env::current_exe().unwrap())
                .args([
                    "git::run::tests::every_repository_local_variable_is_removed",
                    "--exact",
                ])
                .env("FG_GIT_HOOK_TEST", "1")
                .env("GIT_DIR", "other")
                .output()
                .unwrap();
            assert!(
                out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
                "{out:?}"
            );
            return;
        }
        let c = command(Path::new(".")).expect("git lists its variables");
        let removed: Vec<String> = c
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ] {
            assert!(
                removed.iter().any(|r| r == var),
                "{var} is kept: {removed:?}"
            );
        }
        for var in CONFIG_VARS {
            assert!(!removed.iter().any(|r| r == var), "{var} is removed");
        }
    }
}
