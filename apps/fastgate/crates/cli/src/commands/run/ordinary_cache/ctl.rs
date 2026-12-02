//! Runs the existing CTL test command inside the envelope CTL already holds.

use super::{checkout_lock, environment_with_guarded_temp, observation_fault, sample_rate};
use fastgate_cache::ordinary::{
    Attempt, Lookup, Results, SampleRate, TraceDecision, TraceHistory, TraceObservation,
};
use fastgate_home::{Home, ProjectId};
use fastgate_observe::Trace;
use fastgate_run::process::redact::Redactor;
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
            let why = Redactor::from_process_and([]).apply(&why.to_string());
            let _ = writeln!(io::stderr().lock(), "fastgate test cache: {why}");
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
        (Some("fastgate") | None, "integration")
            | (Some("fastgate-cache") | None, "fastgate_cache")
            | (Some("fastgate-observe") | None, "fastgate_observe")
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
    let repo = fastgate_git::Repo::open(&cwd).map_err(|why| io::Error::other(why.cause))?;
    let name = format!("{suite}/{}{unit}", repo.prefix);
    if !matches!(checkout_lock(&repo.git_dir, false), Err(why) if why.kind() == io::ErrorKind::WouldBlock)
    {
        return Err(io::Error::other(
            "CTL must hold the checkout's exclusive lock",
        ));
    }
    let test = Binary {
        root: &repo.top,
        cwd: &cwd,
        target: &name,
        command,
        redactor: redactor(command),
    };
    // These fixtures start their own tracer. An outer strace changes what
    // the kernel lets that tracer attach to.
    if suite == "fastgate" && uses_own_tracer(std::env::var("CARGO_PKG_NAME").ok().as_deref(), unit)
    {
        return test.native("this test binary starts its own tracer");
    }
    with_cache(&test, &repo)
}

fn with_cache(test: &Binary<'_>, repo: &fastgate_git::Repo) -> io::Result<ExitStatus> {
    let rooted = repo
        .common_dir()
        .map_err(|why| io::Error::other(why.cause))?;
    let project = ProjectId::from_git_common_dir(&rooted);
    let Ok(home) = fastgate_home::locate().and_then(|located| Home::open(&located)) else {
        return test.native("the results cache is unavailable");
    };
    let results = match Results::open(&home, &project) {
        Ok(results) => results,
        Err(why) => return test.native(&why.0),
    };
    let rate = match sample_rate() {
        Ok(rate) => rate,
        Err(why) => return test.native(why),
    };
    test.cached(results, rate)
}

fn guard() -> io::Result<()> {
    use fastgate_queue::machine::cgroup;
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

struct Binary<'a> {
    root: &'a Path,
    cwd: &'a Path,
    target: &'a str,
    command: &'a [OsString],
    redactor: Redactor,
}

fn redactor(command: &[OsString]) -> Redactor {
    let args = command
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    Redactor::from_process_and([]).with_arguments(&args)
}

impl Binary<'_> {
    fn cached(&self, results: Results, rate: SampleRate) -> io::Result<ExitStatus> {
        let temp = CacheTemp::current().ok();
        let marker = CacheTemp::recipe_marker(temp.as_ref());
        let selector = results.selector(
            self.root,
            "",
            self.target,
            [marker.as_os_str(), self.cwd.as_os_str()]
                .into_iter()
                .chain(self.command.iter().map(OsString::as_os_str)),
            environment_with_guarded_temp(temp.is_some()),
        );
        let history = results.trace_history(self.root, self.target, &self.command[1..]);
        let (attempt, decision) = match results
            .lookup(self.root, self.target, &selector, rate)
            .into_attempt()
        {
            Ok(bound) => bound,
            Err(why) => return self.native(&why),
        };
        match decision {
            Lookup::Hit(_) | Lookup::Sample(_)
                if temp.as_ref().is_some_and(|dirs| !dirs.still_current()) =>
            {
                self.native("the queue's temporary directories changed during lookup")
            }
            Lookup::Hit(origin) => {
                self.explain(&format!(
                    "reused a verified passing result from run {origin}"
                ));
                history.observe(TraceObservation::Hit);
                Ok(ExitStatus::from_raw(0))
            }
            Lookup::Sample(origin) => {
                let began = Instant::now();
                let status = sample(&results, &attempt, self, &origin)?;
                if status.success() {
                    history.observe(TraceObservation::Sampled {
                        millis: elapsed_ms(began),
                    });
                }
                Ok(status)
            }
            Lookup::Disabled => {
                self.native("a sampled verdict disagreed, so the target's cache is disabled")
            }
            Lookup::Miss(why) => {
                self.miss(&results, &attempt, &selector, temp.as_ref(), &history, &why)
            }
        }
    }

    fn miss(
        &self,
        results: &Results,
        attempt: &Attempt,
        selector: &str,
        temp: Option<&CacheTemp>,
        history: &TraceHistory,
        why: &str,
    ) -> io::Result<ExitStatus> {
        self.explain(why);
        let began = Instant::now();
        match history.on_miss() {
            TraceDecision::Native(reason) => {
                let status = self.native(reason)?;
                history.observe(TraceObservation::Native {
                    millis: elapsed_ms(began),
                });
                return Ok(status);
            }
            TraceDecision::Probe => self.explain("retrying the trace after native runs"),
            TraceDecision::Trace => {}
        }
        self.record(results, attempt, selector, temp, history, began)
    }

    fn record(
        &self,
        results: &Results,
        attempt: &Attempt,
        selector: &str,
        temp: Option<&CacheTemp>,
        history: &TraceHistory,
        began: Instant,
    ) -> io::Result<ExitStatus> {
        let Ok(trace) = Trace::ordinary(
            self.root.to_owned(),
            self.cwd.to_owned(),
            std::env::var_os("FG_TEST_RUNTIME").map(std::path::PathBuf::from),
        ) else {
            return self.native("the supported strace recorder is unavailable");
        };
        let argv = trace.prefix();
        let status = Command::new(&argv[0])
            .args(&argv[1..])
            .args(self.command)
            .stdin(Stdio::null())
            .status()?;
        if status.success() {
            let stored = self.save(results, attempt, selector, temp, trace, status);
            history.observe(TraceObservation::Traced {
                millis: elapsed_ms(began),
                stored,
            });
        }
        Ok(status)
    }

    fn save(
        &self,
        results: &Results,
        attempt: &Attempt,
        selector: &str,
        temp: Option<&CacheTemp>,
        trace: Trace,
        status: ExitStatus,
    ) -> bool {
        let run = fastgate_queue::RunId::generate();
        let deadline = Instant::now() + Duration::from_secs(2);
        let saved = trace
            .finish_ordinary(status.code(), deadline)
            .map_err(observation_fault)
            .and_then(|mut inputs| {
                if let Some(temp) = temp {
                    temp.keep_remaining(&mut inputs)?;
                }
                results
                    .remember(self.root, attempt, selector, run.as_str(), inputs)
                    .map_err(|why| why.0)
            });
        match saved {
            Ok(()) => self.explain(&format!("saved pass from run {run}")),
            Err(ref why) => self.explain(why),
        }
        saved.is_ok()
    }

    fn native(&self, why: &str) -> io::Result<ExitStatus> {
        let (message, event) = native_note(self.target, &self.redactor.apply(why));
        explain(self.target, &message);
        if std::env::var_os("FASTGATE_CTL_CACHE_JSON").is_some_and(|value| value == "1") {
            let _ = writeln!(io::stderr().lock(), "{event}");
        }
        plain(self.command)
    }

    fn explain(&self, why: &str) {
        explain(self.target, &self.redactor.apply(why));
    }
}

fn elapsed_ms(began: Instant) -> u64 {
    u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn native_note(target: &str, why: &str) -> (String, serde_json::Value) {
    (
        format!("running natively without a trace: {why}"),
        serde_json::json!({
            "event": "ctl-test-cache",
            "binary": target,
            "decision": "native",
            "reason": why,
        }),
    )
}

fn sample(
    results: &Results,
    attempt: &Attempt,
    test: &Binary<'_>,
    origin: &str,
) -> io::Result<ExitStatus> {
    let status = plain(test.command)?;
    if !status.success() {
        let disabled = results
            .disable(
                attempt,
                &format!("sampled rerun disagreed with run {origin}"),
            )
            .map_err(|why| io::Error::other(why.0))?;
        let verdict = if disabled {
            "The cache is disabled"
        } else {
            "The cache was reset during the sampled rerun"
        };
        test.explain(&format!(
            "sampled rerun disagreed with run {origin}. {verdict}"
        ));
    } else {
        test.explain(&format!("sampled rerun of {origin} returned {status}"));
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
