//! Running a project command around a database: the template build and the copy hooks.
//!
//! The command's output goes to a log file, private to its owner, not to the test's output, so a
//! hook cannot mix its lines into a runner's report. Credentials are masked before the output
//! reaches the log. When a hook fails, the last lines it wrote in this run come back as notes.

use crate::spec::Urls;
use fastgate_base::env;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// Lines of a failed command's log that its error shows.
const TAIL: usize = 15;

/// Bytes of a failed command's log read for its tail, at most.
const TAIL_BYTES: u64 = 64 * 1024;

/// What the command starts from, before its own variables.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Base<'a> {
    /// The caller's environment, bound to a copy: what to remove and what to set.
    Bound(&'a crate::bind::Bound),
    /// What a target's launches start from, bound to a copy: a hook of the target's copy sees
    /// nothing of the caller's environment that the launch does not.
    Launch(&'a crate::bind::Bound, &'a fastgate_base::env::LaunchEnv),
    /// Only these variables of the caller's environment.
    Only(&'a [&'a str]),
}

impl Base<'_> {
    /// Whether the command starts over the caller's environment.
    fn inherits(self) -> bool {
        match self {
            Self::Bound(_) => true,
            Self::Launch(_, launch) => !launch.isolated,
            Self::Only(_) => false,
        }
    }
}

/// One command to run.
#[derive(Clone, Copy)]
pub(crate) struct Run<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    /// Variables with placeholders, expanded for `urls`. Empty for a copy's hook, whose variables
    /// its `Base::Bound` already holds.
    pub env: &'a BTreeMap<String, String>,
    pub urls: &'a Urls,
    pub extra: &'a [(&'a str, String)],
    pub log: &'a Path,
    pub base: Base<'a>,
    /// Credentials the command may print.
    pub secrets: &'a [&'a str],
    /// When the command, and the end of its output, must come: the deadline of the target that
    /// waits for it, for a command that holds what other runs wait for. `None` for a copy's hook,
    /// which holds none of the broker's places and runs inside its case's own time.
    pub until: Option<std::time::Instant>,
}

/// Run the command with its variables, its output appended to its log. On failure, the notes say why.
pub(crate) fn run(r: &Run<'_>) -> Result<(), Vec<String>> {
    let (program, args) = r
        .argv
        .split_first()
        .ok_or_else(|| vec!["the command is empty".to_owned()])?;
    let cmd = command(r, program, args).map_err(|notes| {
        let configured = r.env.iter().map(|(k, v)| (k.as_str(), v.as_str()));
        let mut secrets = fastgate_base::secret::values(configured);
        secrets.extend(r.secrets.iter().copied());
        mask_notes(notes, &secrets)
    })?;
    let owned = secrets(&cmd, r.base, r.secrets);
    let secrets: Vec<&str> = owned.iter().map(String::as_str).collect();
    let secrets = &secrets[..];
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(r.log)
        .map_err(|e| vec![format!("cannot open the log {}: {e}", r.log.display())])?;
    let start = file.metadata().map(|m| m.len()).unwrap_or(0);
    let status = capture(cmd, file, secrets, r.until).map_err(|e| {
        vec![mask(
            &format!("cannot run `{program}` or capture its output: {e}"),
            secrets,
        )]
    })?;
    if status.success() {
        return Ok(());
    }
    let mut notes = vec![mask(
        &format!(
            "`{}` exited with {status}; its log is {}",
            r.argv.join(" "),
            r.log.display()
        ),
        secrets,
    )];
    notes.extend(tail(r.log, start));
    Err(notes)
}

/// Runs `cmd` with its output masked into `log`. With `until`, both its exit and the end of its
/// output must come by then: a command still running is stopped, and a process it started that
/// still holds its output is left to end with the pipe, so neither holds the caller.
fn capture(
    mut cmd: Command,
    log: impl Write + Send + 'static,
    secrets: &[&str],
    until: Option<std::time::Instant>,
) -> io::Result<std::process::ExitStatus> {
    let (reader, writer) = io::pipe()?;
    cmd.stdout(writer.try_clone()?).stderr(writer);
    let mut child = fastgate_base::launch::spawn(&mut cmd)?;
    drop(cmd);
    let secrets: Vec<String> = secrets.iter().map(|s| (*s).to_owned()).collect();
    let (sent, captured) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let _ = sent.send(redact_output(reader, log, &secrets));
    });
    let late = |what: &str| io::Error::new(io::ErrorKind::TimedOut, what.to_owned());
    let status = match until {
        None => child.wait()?,
        Some(until) => match fastgate_base::launch::wait_until(&mut child, until)? {
            Some(status) => status,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(late(
                    "it still ran at the deadline of the target that waited for it",
                ));
            }
        },
    };
    let captured = match until {
        None => captured
            .recv()
            .map_err(|_| io::Error::other("the output reader ended"))?,
        Some(until) => captured
            .recv_timeout(until.saturating_duration_since(std::time::Instant::now()))
            .map_err(|_| {
                late("it exited, but a process it started still held its output at the deadline")
            })?,
    };
    captured.map(|()| status)
}

/// The hook's command with its variables: the base, the configured ones expanded, the copy's URLs
/// and the extra ones.
fn command(r: &Run<'_>, program: &str, args: &[String]) -> Result<Command, Vec<String>> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(r.cwd).stdin(Stdio::null());
    match r.base {
        Base::Bound(b) => b.apply(&mut cmd),
        Base::Launch(b, launch) => {
            if launch.isolated {
                cmd.env_clear();
            }
            for name in &launch.removed {
                cmd.env_remove(name);
            }
            b.apply(&mut cmd);
        }
        Base::Only(names) => {
            cmd.env_clear();
            for name in names {
                if let Some(v) = std::env::var_os(name) {
                    cmd.env(name, v);
                }
            }
        }
    }
    for (k, v) in r.env {
        cmd.env(
            k,
            r.urls
                .expand(v)
                .map_err(|e| vec![format!("variable {k}: {e}")])?,
        );
    }
    let urls = r.urls;
    cmd.env(
        env::DB_URL_ENV,
        urls.schema_url(0).unwrap_or_else(|| urls.base()),
    );
    let every: Vec<String> = (0..urls.schemas.len())
        .filter_map(|i| urls.schema_url(i))
        .collect();
    cmd.env(env::DB_URLS_ENV, every.join(" "));
    cmd.env(env::DB_BASE_URL_ENV, urls.base());
    cmd.env(env::DB_NAME_ENV, &urls.database);
    cmd.env(env::DB_SCHEMAS_ENV, urls.schemas.join(" "));
    for (k, v) in r.extra {
        cmd.env(k, v);
    }
    Ok(cmd)
}

/// The secrets the command may print: those the caller names, and those among the variables it
/// starts with, by the rule the run's own logs follow.
fn secrets(cmd: &Command, base: Base<'_>, given: &[&str]) -> Vec<String> {
    let mut vars = BTreeMap::new();
    if base.inherits() {
        vars.extend(std::env::vars_os());
    }
    for (name, value) in cmd.get_envs() {
        match value {
            Some(value) => vars.insert(name.to_owned(), value.to_owned()),
            None => vars.remove(name),
        };
    }
    let text = vars
        .iter()
        .filter_map(|(name, value)| Some((name.to_str()?, value.to_str()?)));
    let mut found: Vec<String> = given.iter().map(|&secret| secret.to_owned()).collect();
    found.extend(
        fastgate_base::secret::values(text)
            .into_iter()
            .map(str::to_owned),
    );
    // Where two secrets start at one place, the longer one is masked whole.
    found.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    found.dedup();
    found
}

/// The last lines written to `log` after byte `start`, reading at most `TAIL_BYTES`.
fn tail(log: &Path, start: u64) -> Vec<String> {
    let Ok(mut file) = std::fs::File::open(log) else {
        return Vec::new();
    };
    let end = file.metadata().map(|m| m.len()).unwrap_or(start);
    let from = start.max(end.saturating_sub(TAIL_BYTES));
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(from)).is_err()
        || file.take(TAIL_BYTES).read_to_end(&mut bytes).is_err()
    {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(TAIL)..]
        .iter()
        .map(|line| (*line).to_owned())
        .collect()
}

fn redact_output(
    mut source: impl Read,
    mut output: impl Write,
    secrets: &[&str],
) -> io::Result<()> {
    let mut chunk = [0; 8192];
    let overlap = secrets
        .iter()
        .map(|s| s.len())
        .max()
        .unwrap_or(0)
        .saturating_sub(1);
    let mut pending = Vec::with_capacity(chunk.len() + overlap);
    loop {
        let size = source.read(&mut chunk)?;
        pending.extend_from_slice(&chunk[..size]);
        let stable = if size == 0 {
            pending.len()
        } else {
            pending.len().saturating_sub(overlap)
        };
        let used = redact_prefix(&pending, stable, &mut output, secrets)?;
        pending.drain(..used);
        if size == 0 {
            return Ok(());
        }
    }
}

/// Keep enough bytes in memory to catch a password split across two reads.
fn redact_prefix(
    bytes: &[u8],
    stable: usize,
    mut dst: impl Write,
    secrets: &[&str],
) -> io::Result<usize> {
    let mut next = 0;
    let mut from = 0;
    while next < stable {
        let found = secrets
            .iter()
            .find(|s| !s.is_empty() && bytes[next..].starts_with(s.as_bytes()));
        if let Some(secret) = found {
            dst.write_all(&bytes[from..next])?;
            dst.write_all(b"********")?;
            next += secret.len();
            from = next;
        } else {
            next += 1;
        }
    }
    dst.write_all(&bytes[from..next])?;
    Ok(next)
}

pub(crate) fn mask(text: &str, secrets: &[&str]) -> String {
    let mut redacted = Vec::with_capacity(text.len());
    redact_prefix(text.as_bytes(), text.len(), &mut redacted, secrets)
        .expect("writing to memory cannot fail");
    String::from_utf8(redacted).expect("redacting a UTF-8 string preserves UTF-8")
}

fn mask_notes(notes: Vec<String>, secrets: &[&str]) -> Vec<String> {
    notes.into_iter().map(|note| mask(&note, secrets)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn urls() -> Urls {
        Urls {
            server: "postgresql://u:p@h:1".into(),
            database: "d".into(),
            schemas: vec!["test_s".into()],
            root: "/work/tree".into(),
        }
    }

    const NOTHING: &crate::bind::Bound = &crate::bind::Bound {
        remove: Vec::new(),
        set: BTreeMap::new(),
    };

    fn run_in<'a>(
        argv: &'a [String],
        dir: &'a Path,
        env: &'a BTreeMap<String, String>,
        urls: &'a Urls,
        extra: &'a [(&'a str, String)],
        log: &'a Path,
    ) -> Run<'a> {
        Run {
            argv,
            cwd: dir,
            env,
            urls,
            extra,
            log,
            base: Base::Bound(NOTHING),
            secrets: &[],
            until: None,
        }
    }

    /// A command that hangs, or that exits but leaves a process holding its output, ends at the
    /// deadline of the target that waits for it, with a note that says which, instead of holding
    /// that target forever.
    #[test]
    fn a_hung_command_or_its_held_output_ends_at_the_deadline() {
        let dir = tempfile::tempdir().expect("dir");
        let log = dir.path().join("log");
        let env = BTreeMap::new();
        let u = urls();
        let cases = [
            ("exec sleep 600", "still ran at the deadline"),
            ("sleep 5 & echo started", "still held its"),
        ];
        for (script, said) in cases {
            let argv = ["sh", "-c", script].map(String::from);
            let mut r = run_in(&argv, dir.path(), &env, &u, &[], &log);
            let started = std::time::Instant::now();
            r.until = Some(started + std::time::Duration::from_millis(300));
            let notes = run(&r).expect_err(script);
            assert!(
                notes.iter().any(|n| n.contains(said)),
                "{script}: {notes:?}"
            );
            assert!(
                started.elapsed() < std::time::Duration::from_secs(60),
                "{script}"
            );
        }
    }

    #[test]
    fn a_command_gets_its_variables_and_a_failure_shows_its_tail() {
        let dir = tempfile::tempdir().expect("dir");
        let log = dir.path().join("log");
        let env = BTreeMap::from([("MY_URL".to_owned(), "{url}".to_owned())]);
        let ok = [
            "sh",
            "-c",
            "test \"$MY_URL\" = \"$FASTGATE_DB_URL\" && test \"$X\" = 1 && echo fine",
        ]
        .map(String::from);
        let one = [("X", "1".to_owned())];
        run(&run_in(&ok, dir.path(), &env, &urls(), &one, &log)).expect("runs");
        assert!(std::fs::read_to_string(&log).unwrap().contains("fine"));
        let two = Urls {
            schemas: vec!["test_s".into(), "test_t".into()],
            ..urls()
        };
        let every = [
            "sh",
            "-c",
            "test \"$FASTGATE_DB_URLS\" = \"$MY_URL $SECOND\" && echo both",
        ]
        .map(String::from);
        let env2 = BTreeMap::from([
            ("MY_URL".to_owned(), "{url}".to_owned()),
            ("SECOND".to_owned(), "{url:1}".to_owned()),
        ]);
        run(&run_in(&every, dir.path(), &env2, &two, &[], &log)).expect("every schema's URL");
        assert!(std::fs::read_to_string(&log).unwrap().contains("both"));
        let bad = ["sh", "-c", "echo broke >&2; exit 4"].map(String::from);
        let notes = run(&run_in(&bad, dir.path(), &env, &urls(), &[], &log)).expect_err("fails");
        assert!(notes.iter().any(|n| n == "broke"), "{notes:?}");
        let unknown = BTreeMap::from([("X".to_owned(), "{nope}".to_owned())]);
        assert!(run(&run_in(&ok, dir.path(), &unknown, &urls(), &[], &log)).is_err());
    }

    #[test]
    fn the_log_is_private_and_the_tail_is_this_run_with_the_secret_masked() {
        let dir = tempfile::tempdir().expect("dir");
        let log = dir.path().join("log");
        std::fs::write(&log, "an earlier run's line\n").expect("old");
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o600)).expect("mode");
        let bad = ["sh", "-c", "echo url postgresql://u:hunter2@h/d; exit 1"].map(String::from);
        let env = BTreeMap::new();
        let u = urls();
        let mut r = run_in(&bad, dir.path(), &env, &u, &[], &log);
        r.secrets = &["hunter2"];
        let notes = run(&r).expect_err("fails");
        assert!(notes.iter().all(|n| !n.contains("hunter2")), "{notes:?}");
        assert!(
            notes.iter().any(|n| n.contains("u:********@h")),
            "{notes:?}"
        );
        assert!(!std::fs::read_to_string(&log).unwrap().contains("hunter2"));
        assert!(
            notes.iter().all(|n| !n.contains("earlier run")),
            "{notes:?}"
        );
        let fresh = dir.path().join("fresh-log");
        let quiet = ["true"].map(String::from);
        run(&run_in(&quiet, dir.path(), &env, &urls(), &[], &fresh)).expect("runs");
        let mode = std::fs::metadata(&fresh).expect("log").permissions().mode();
        assert_eq!(mode & 0o077, 0, "only its owner reads the log");
    }

    /// A secret the hook's own variables hold, by name or as a URL password, is masked as the
    /// broker's own passwords are, wherever the variable comes from.
    #[test]
    fn every_secret_in_the_commands_variables_is_masked_in_its_log_and_notes() {
        let dir = tempfile::tempdir().expect("dir");
        let log = dir.path().join("log");
        let print = "printf 'a %s' \"$(printf %s \"$S\" | cut -c1-6)\"; \
            printf '%s b\\n' \"$(printf %s \"$S\" | cut -c7-)\"; echo \"url $U\"; exit 1";
        let (secret, url) = (
            "fixture-sentinel-417",
            "postgres://app:fixture-url-pw-238@h/d",
        );
        let configured = BTreeMap::from([
            ("FIXTURE_PASSWORD".to_owned(), secret.to_owned()),
            ("UPSTREAM".to_owned(), url.to_owned()),
        ]);
        let bound = crate::bind::Bound {
            remove: Vec::new(),
            set: configured.clone(),
        };
        let extra = [
            ("FIXTURE_PASSWORD", secret.to_owned()),
            ("UPSTREAM", url.to_owned()),
        ];
        let u = urls();
        let alias = |name: &str| format!("S=\"${name}\" U=\"$UPSTREAM\"");
        let empty = BTreeMap::new();
        type Route<'a> = (
            &'a str,
            &'a BTreeMap<String, String>,
            &'a [(&'a str, String)],
            Base<'a>,
        );
        let routes: [Route<'_>; 3] = [
            ("configured", &configured, &[], Base::Only(&[])),
            ("bound", &empty, &[], Base::Bound(&bound)),
            ("extra", &empty, &extra, Base::Bound(NOTHING)),
        ];
        for (route, env, extra, base) in routes {
            let script = format!("{}; {print}", alias("FIXTURE_PASSWORD"));
            let argv = ["sh", "-c", &script].map(String::from);
            let mut r = run_in(&argv, dir.path(), env, &u, extra, &log);
            r.base = base;
            let notes = run(&r).expect_err("fails");
            let kept = std::fs::read_to_string(&log).unwrap();
            for text in notes.iter().chain([&kept]) {
                assert!(!text.contains(secret), "{route}: {text}");
                assert!(!text.contains("fixture-url-pw-238"), "{route}: {text}");
            }
            assert!(kept.contains("a ******** b"), "{route}: {kept}");
        }
    }

    #[test]
    fn both_secrets_are_redacted_across_read_boundaries() {
        let input = format!(
            "{}{} and {}",
            "x".repeat(8189),
            "copy-password",
            "server-password"
        );
        let mut output = Vec::new();
        redact_output(
            input.as_bytes(),
            &mut output,
            &["copy-password", "server-password"],
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!("{}******** and ********", "x".repeat(8189))
        );
    }

    #[test]
    fn a_build_sees_only_the_variables_it_is_given() {
        let dir = tempfile::tempdir().expect("dir");
        let log = dir.path().join("log");
        let env = BTreeMap::from([("GIVEN".to_owned(), "yes".to_owned())]);
        let check = [
            "/bin/sh",
            "-c",
            "test -z \"$CARGO_PKG_NAME\" && test \"$GIVEN\" = yes && test -n \"$PATH\"",
        ]
        .map(String::from);
        let u = urls();
        let mut r = run_in(&check, dir.path(), &env, &u, &[], &log);
        r.base = Base::Only(&["PATH"]);
        // Cargo sets CARGO_PKG_NAME for this test process; a cleared build must not see it.
        assert!(std::env::var_os("CARGO_PKG_NAME").is_some());
        run(&r).expect("only PATH and the given variable");
    }
}
