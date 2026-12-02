//! Runs the existing CTL test command inside the envelope CTL already holds.

use super::{checkout_lock, environment_with_guarded_temp, observation_fault, sample_rate};
use fast_gate_cache::ordinary::{Lookup, Results};
use fast_gate_home::{Home, ProjectId};
use fast_gate_observe::Trace;
use std::{
    ffi::OsString,
    io::{self, Write},
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

mod temporary;
use temporary::CacheTemp;

pub(crate) const NAME: &str = "__ctl-test-cache";

pub(crate) fn run(args: &[OsString]) -> u8 {
    match invocation(args) {
        Ok(status) => exit_code(status),
        Err(why) => {
            let _ = writeln!(io::stderr().lock(), "fast-gate test cache: {why}");
            3
        }
    }
}

fn exit_code(status: ExitStatus) -> u8 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(3)
}

fn unit_name(binary: &str) -> &str {
    binary
        .rsplit_once('-')
        .filter(|(_, suffix)| {
            suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .map_or(binary, |(unit, _)| unit)
}

fn uses_own_tracer(package: Option<&str>, unit: &str) -> bool {
    matches!(
        (package, unit),
        (Some("fast-gate") | None, "integration")
            | (Some("fast-gate-cache") | None, "fast_gate_cache")
            | (Some("fast-gate-observe") | None, "fast_gate_observe")
    )
}

fn invocation(args: &[OsString]) -> io::Result<ExitStatus> {
    let [target, separator, command @ ..] = args else {
        return Err(io::Error::other("expected TARGET -- COMMAND"));
    };
    let suite = target
        .to_str()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| io::Error::other("expected a target name"))?;
    if separator != "--" || command.is_empty() {
        return Err(io::Error::other("expected -- followed by a test command"));
    }
    let unit = Path::new(&command[0])
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("the test binary has no name"))?;
    let unit = unit_name(unit);
    guard()?;
    let cwd = std::env::current_dir()?;
    let repo = fast_gate_git::Repo::open(&cwd).map_err(|why| io::Error::other(why.cause))?;
    let name = format!("{suite}/{}{unit}", repo.prefix);
    let target = name.as_str();
    if !matches!(checkout_lock(&repo.git_dir, false), Err(why) if why.kind() == io::ErrorKind::WouldBlock)
    {
        return Err(io::Error::other(
            "CTL must hold the checkout's exclusive lock",
        ));
    }
    // These fixtures start their own tracer. An outer strace changes what
    // the kernel lets that tracer attach to.
    if suite == "fast-gate"
        && uses_own_tracer(std::env::var("CARGO_PKG_NAME").ok().as_deref(), unit)
    {
        explain(target, "this test binary starts its own tracer");
        return plain(command);
    }
    let rooted = repo
        .common_dir()
        .map_err(|why| io::Error::other(why.cause))?;
    let project = ProjectId::from_git_common_dir(&rooted);
    let Ok(home) = fast_gate_home::locate().and_then(|located| Home::open(&located)) else {
        explain(target, "the results cache is unavailable");
        return plain(command);
    };
    let results = match Results::open(&home, &project) {
        Ok(results) => results,
        Err(why) => {
            explain(target, &why.0);
            return plain(command);
        }
    };
    let rate = match sample_rate() {
        Ok(rate) => rate,
        Err(why) => {
            explain(target, why);
            return plain(command);
        }
    };
    let temp = CacheTemp::current().ok();
    let marker = CacheTemp::recipe_marker(temp.as_ref());
    let selector = results.selector(
        &repo.top,
        "",
        target,
        [marker.as_os_str(), cwd.as_os_str()]
            .into_iter()
            .chain(command.iter().map(OsString::as_os_str)),
        environment_with_guarded_temp(temp.is_some()),
    );
    match results.lookup(&repo.top, target, &selector, rate) {
        Lookup::Hit(_) | Lookup::Sample(_)
            if temp.as_ref().is_some_and(|dirs| !dirs.still_current()) =>
        {
            explain(
                target,
                "the queue's temporary directories changed during lookup",
            );
            plain(command)
        }
        Lookup::Hit(origin) => {
            explain(
                target,
                &format!("reused a verified passing result from run {origin}"),
            );
            Ok(ExitStatus::from_raw(0))
        }
        Lookup::Sample(origin) => sample(results, target, command, &origin),
        Lookup::Disabled => {
            explain(
                target,
                "a sampled verdict disagreed, so the target's cache is disabled",
            );
            plain(command)
        }
        Lookup::Miss(why) => {
            explain(target, why);
            record(
                results,
                &repo.top,
                &cwd,
                target,
                &selector,
                command,
                temp.as_ref(),
            )
        }
    }
}

fn guard() -> io::Result<()> {
    use fast_gate_queue::machine::cgroup;
    let own = cgroup::own().map_err(|why| io::Error::other(why.cause))?;
    for dir in cgroup::ancestors(&own) {
        if std::fs::read_to_string(dir.join("memory.swap.max")).is_ok_and(|swap| swap.trim() == "0")
            && cgroup::memory(&dir).is_ok_and(|limit| limit.is_some())
        {
            return Ok(());
        }
    }
    Err(io::Error::other(
        "CTL must run the test inside its memory and swap limits",
    ))
}

fn record(
    results: Results,
    root: &Path,
    cwd: &Path,
    target: &str,
    selector: &str,
    command: &[OsString],
    temp: Option<&CacheTemp>,
) -> io::Result<ExitStatus> {
    let Ok(trace) = Trace::ordinary(
        root.to_owned(),
        cwd.to_owned(),
        std::env::var_os("FG_TEST_RUNTIME").map(std::path::PathBuf::from),
    ) else {
        explain(target, "the supported strace recorder is unavailable");
        return plain(command);
    };
    let argv = trace.prefix();
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .args(command)
        .stdin(Stdio::null())
        .status()?;
    if status.success() {
        let run = fast_gate_queue::RunId::generate();
        let deadline = Instant::now() + Duration::from_secs(2);
        let saved = trace
            .finish_ordinary(status.code(), deadline)
            .map_err(observation_fault)
            .and_then(|mut inputs| {
                if let Some(temp) = temp {
                    temp.keep_remaining(&mut inputs)?;
                }
                results
                    .remember(root, target, selector, run.as_str(), inputs)
                    .map_err(|why| why.0)
            });
        match saved {
            Ok(()) => explain(target, &format!("saved pass from run {run}")),
            Err(why) => explain(target, &why),
        }
    }
    Ok(status)
}

fn sample(
    results: Results,
    target: &str,
    command: &[OsString],
    origin: &str,
) -> io::Result<ExitStatus> {
    let status = plain(command)?;
    if !status.success() {
        results
            .disable(target)
            .map_err(|why| io::Error::other(why.0))?;
        explain(
            target,
            &format!("sampled rerun disagreed with run {origin}. The cache is disabled"),
        );
    } else {
        explain(
            target,
            &format!("sampled rerun of {origin} returned {status}"),
        );
    }
    Ok(status)
}

fn plain(command: &[OsString]) -> io::Result<ExitStatus> {
    Command::new(&command[0])
        .args(&command[1..])
        .stdin(Stdio::null())
        .status()
}

fn explain(target: &str, why: &str) {
    let _ = writeln!(io::stderr().lock(), "  cache {target} — {why}");
}

#[cfg(test)]
mod tests;
