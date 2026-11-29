//! Runs one git command and reads its output, with every failure as a diagnostic.

use fast_gate_diag::{Diagnostic, codes};
use std::path::Path;
use std::process::{Command, Output};

/// An error with this code and cause, boxed: a diagnostic is large, and it travels only on the cold
/// path of a failed git call.
pub fn fail(code: &'static fast_gate_diag::Code, cause: impl Into<String>) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(code, cause))
}

/// What a git command printed, when it exited 0 or with a code the caller expects.
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
}

/// `git -C <dir> <args>`. An exit code outside `allowed` (0 is always allowed) is an error naming
/// the command and git's own message.
pub fn git(dir: &Path, args: &[&str], allowed: &[i32]) -> Result<Ran, Box<Diagnostic>> {
    let shown = format!("git {}", args.join(" "));
    let out: Output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| {
            fail(
                &codes::git::GIT_FAILED,
                format!("`{shown}` could not start: {e}"),
            )
        })?;
    let code = out.status.code();
    if out.status.success() || code.is_some_and(|c| allowed.contains(&c)) {
        return Ok(Ran {
            code,
            stdout: out.stdout,
        });
    }
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let code_class = if stderr.contains("not a git repository") {
        &codes::git::NOT_A_REPO
    } else {
        &codes::git::GIT_FAILED
    };
    let status = code.map_or("a signal".to_string(), |c| format!("exit {c}"));
    Err(fail(
        code_class,
        format!("`{shown}` failed ({status}): {stderr}"),
    ))
}

/// NUL-separated paths as UTF-8 strings. A path that is not UTF-8 is an error, because no rule can
/// be matched against it with certainty.
pub fn nul_paths(bytes: &[u8]) -> Result<Vec<String>, Box<Diagnostic>> {
    bytes
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| {
            String::from_utf8(p.to_vec()).map_err(|_| {
                fail(
                    &codes::git::PATH_NOT_UTF8,
                    format!("`{}` is not UTF-8", String::from_utf8_lossy(p)),
                )
            })
        })
        .collect()
}

/// The first line of a command's output, without its newline.
pub fn line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}
