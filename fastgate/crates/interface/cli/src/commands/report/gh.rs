//! The GitHub CLI, the only way a report reaches the network. It holds the person's own login,
//! so fastgate stores and reads no token. Every call names fastgate's own repository, fixed here.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// fastgate's own repository: reports go nowhere else.
pub(super) const REPO: &str = "sidhanthapoddar99/fastgate";

/// How long one call may take before the report goes on without it.
const DEADLINE: Duration = Duration::from_secs(20);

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

/// `gh` with prompts off, so it never waits on a person fastgate does not show it to.
pub(super) fn command(args: &[&str]) -> Option<Command> {
    let mut command = Command::new(program()?);
    command
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null());
    Some(command)
}

/// Whether `gh` is here and logged in to github.com. Asking it sends nothing about the report.
pub(super) fn reach() -> Reach {
    let Some(mut command) = command(&["auth", "status", "--hostname", "github.com"]) else {
        return Reach::Missing;
    };
    command.stdout(Stdio::null()).stderr(Stdio::null());
    match finish(&mut command) {
        Some((true, _)) => Reach::LoggedIn,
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
        REPO,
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
    command.stdout(Stdio::piped()).stderr(Stdio::null());
    match finish(&mut command) {
        Some((true, out)) => serde_json::from_slice(&out).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Runs `command` to its end within [`DEADLINE`]: whether it passed and what it printed. A call
/// still running at the deadline is killed and counts as failed.
pub(super) fn finish(command: &mut Command) -> Option<(bool, Vec<u8>)> {
    let mut child = fastgate_base::launch::spawn(command).ok()?;
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut out, &mut bytes).map(|_| bytes)
        })
    });
    let status = fastgate_base::launch::wait_until(&mut child, Instant::now() + DEADLINE).ok()?;
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let out = match reader {
        Some(reader) => reader.join().ok()?.ok()?,
        None => Vec::new(),
    };
    Some((status.success(), out))
}
