//! The GitHub CLI, the only way a report reaches the network. It holds the person's own login,
//! so fastgate stores and reads no token. Every call names fastgate's own repository, fixed here.

use fastgate_base::launch;
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

/// fastgate's own repository: reports go nowhere else.
pub(super) const REPO: &str = "sidhanthapoddar99/fastgate";

/// The host every call goes to, whatever `GH_HOST` says.
const HOST: &str = "github.com";

/// [`REPO`] with its host, as `--repo` takes it, so no setting can move a call elsewhere.
const PINNED: &str = "github.com/sidhanthapoddar99/fastgate";

/// How long a question to `gh` may take before the report goes on without its answer.
const ASK: Duration = Duration::from_secs(20);

/// How long creating the issue may take before it counts as failed.
const CREATE: Duration = Duration::from_secs(90);

/// The most of each output of `gh` that is read, far above any real answer.
const READ_AT_MOST: u64 = 4 << 20;

/// What `gh` can do here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Reach {
    /// On `PATH` and logged in to github.com.
    LoggedIn,
    LoggedOut,
    Missing,
}

/// An open issue that may already describe the problem.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Issue {
    pub number: u64,
    pub title: String,
    pub url: String,
}

/// The `gh` on `PATH`, if any.
fn program() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let search = std::env::var_os("PATH")?;
    fastgate_base::executable::candidates(&cwd, &search, "gh")
        .find(|path| fastgate_base::executable::is_executable(path))
}

/// `gh` with prompts off, so it never waits on a person fastgate does not show it to, and with
/// its host pinned to github.com.
fn command(args: &[&str]) -> Option<Command> {
    let mut command = Command::new(program()?);
    command
        .args(args)
        .env("GH_HOST", HOST)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1");
    Some(command)
}

/// Whether `gh` is here and logged in to github.com. Asking it sends nothing about the report.
pub(super) fn reach() -> Reach {
    let Some(mut command) = command(&["auth", "status", "--hostname", HOST]) else {
        return Reach::Missing;
    };
    match answer(&mut command, ASK, b"") {
        Ok((true, ..)) => Reach::LoggedIn,
        _ => Reach::LoggedOut,
    }
}

/// Up to five open issues that name any of `codes`. Only the codes leave the machine, because
/// nothing else in a report has the person's yes yet; a failed search finds nothing.
pub(super) fn similar(codes: &[String]) -> Vec<Issue> {
    if codes.is_empty() {
        return Vec::new();
    }
    let query = codes.join(" OR ");
    let args = [
        "issue",
        "list",
        "--repo",
        PINNED,
        "--state",
        "open",
        "--search",
        &query,
        "--limit",
        "5",
        "--json",
        "number,title,url",
    ];
    let Some(mut command) = command(&args) else {
        return Vec::new();
    };
    match answer(&mut command, ASK, b"") {
        Ok((true, out, _)) => serde_json::from_slice(&out).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Creates the issue with `body` as its body, byte for byte, handed to gh on its standard input,
/// so what was checked and shown is what goes out even if the file changes. Returns the issue's
/// URL; on failure, gh's own words.
pub(super) fn create(title: &str, body: &str) -> Result<String, String> {
    let args = [
        "issue",
        "create",
        "--repo",
        PINNED,
        "--title",
        title,
        "--body-file",
        "-",
    ];
    let mut command = command(&args).ok_or("gh is no longer on PATH")?;
    let (passed, out, err) = answer(&mut command, CREATE, body.as_bytes())?;
    let printed = String::from_utf8_lossy(&out);
    let url = printed.lines().rev().find(|l| l.starts_with("https://"));
    match (passed, url) {
        (true, Some(url)) => Ok(url.trim().to_owned()),
        (true, None) => Err(format!(
            "gh passed but printed no issue URL, so the issue may exist; it printed: {}",
            printed.trim()
        )),
        (false, _) => Err(String::from_utf8_lossy(&err).trim().to_owned()),
    }
}

/// Runs `command` to its end within `limit`, with `input` on its standard input: whether it
/// passed, and what it printed on stdout and stderr. Files stand for all three, because gh can
/// leave a helper running that would hold a pipe open: the answer is whole when gh itself ends.
fn answer(
    command: &mut Command,
    limit: Duration,
    input: &[u8],
) -> Result<(bool, Vec<u8>, Vec<u8>), String> {
    let mut files = || {
        let mut stdin = tempfile::tempfile()?;
        stdin.write_all(input)?;
        stdin.rewind()?;
        // Read through a handle of its own, because a helper left behind may still write.
        let (out, err) = (NamedTempFile::new()?, NamedTempFile::new()?);
        command
            .stdin(stdin)
            .stdout(out.reopen()?)
            .stderr(err.reopen()?);
        Ok((out, err))
    };
    let files: io::Result<_> = files();
    let (out, err) = files.map_err(|e| format!("no file could be made for gh: {e}"))?;
    let mut child = launch::spawn(command).map_err(|e| format!("gh could not be started: {e}"))?;
    let Ok(Some(status)) = launch::wait_until(&mut child, Instant::now() + limit) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "gh did not finish within {} seconds, so the issue may exist",
            limit.as_secs()
        ));
    };
    let read = |file: NamedTempFile| {
        let mut bytes = Vec::new();
        // What cannot be read is missing from the answer, and gh's status still stands.
        let _ = file.as_file().take(READ_AT_MOST).read_to_end(&mut bytes);
        bytes
    };
    Ok((status.success(), read(out), read(err)))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    /// gh can leave a helper running that holds its output open, such as one that keeps a login.
    #[test]
    fn a_child_that_gh_leaves_behind_does_not_hold_the_report() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let mut gh = sh("cat; echo said >&2; sleep 30 & echo $! > \"$0\"");
        gh.arg(&pid);
        let began = Instant::now();
        let answer = answer(&mut gh, Duration::from_secs(20), b"body");
        let took = began.elapsed();
        // The child is stopped by its recorded ID, so the test leaves nothing running.
        let child = std::fs::read_to_string(&pid).unwrap();
        let killed = Command::new("kill").arg(child.trim()).status().unwrap();
        assert!(killed.success(), "the child outlived gh");
        assert_eq!(answer, Ok((true, b"body".to_vec(), b"said\n".to_vec())));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn a_gh_that_does_not_end_is_stopped_at_its_limit() {
        let began = Instant::now();
        let why = answer(&mut sh("exec sleep 30"), Duration::from_secs(1), b"").unwrap_err();
        assert!(why.ends_with("1 seconds, so the issue may exist"), "{why}");
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn gh_reads_the_whole_body_and_its_words_on_both_streams_come_back() {
        let mut gh = sh("cat; echo said >&2; exit 4");
        // More than a pipe holds.
        let body = "x".repeat(1 << 20);
        let answer = answer(&mut gh, Duration::from_secs(30), body.as_bytes());
        let (passed, out, err) = answer.expect("an answer");
        assert!(!passed);
        assert_eq!((out, err), (body.into_bytes(), b"said\n".to_vec()));
    }
}
