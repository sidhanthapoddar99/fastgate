//! Invoke pinned tools and report structured failures. Echo only a bounded, masked excerpt.

use super::launch::Inputs;
use super::{Bound, Ctx};
use crate::language::Toolchain;
use crate::parse::{self, Report, Warnings};
use crate::process;
use crate::tool::{Argv, Exit, meaning, version_in};
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::result::{BatchError, InvocationExit, findings_fit};
use fastgate_diag::{Diagnostic, codes::lint as code};
use fastgate_exec::process::capture::{Failed, Output};
use fastgate_workspace::check::Unit;
use fastgate_workspace::config::secret::Secrets;
use std::path::Path;
use std::process::Command;

pub type Result<T> = std::result::Result<T, Box<Diagnostic>>;

/// The tool's version, which must be the one the unit pins, if it pins one. A unit takes the answer an earlier
/// unit of the same command got from the same launch, so one tool is asked once per command.
pub(super) fn version(
    unit: &Unit,
    ctx: &Ctx<'_>,
    launch: &Inputs,
    toolchain: Option<&dyn Toolchain>,
) -> Result<String> {
    let tool = unit.tool.name();
    let mut plain = *ctx;
    // One key for the answer, whatever stands in front of the tool.
    plain.control.front = &[];
    let command = command(unit, &plain, toolchain, None, &version_words(unit), &[])?;
    match found_version(unit, ctx, launch, &command)? {
        Ok(v) if unit.version.is_empty() || v == unit.version => Ok(v),
        Ok(_) => Err(error(
            &code::TOOL_VERSION,
            format!("{}: {tool} did not match the configured version", unit.name),
        )),
        Err(why) => Err(error(
            &code::TOOL_VERSION,
            format!(
                "{}: `{tool} --version` gave no version record ({why})",
                unit.name
            ),
        )),
    }
}

/// The version the tool's own record names, or why its output holds none. Only a version is kept
/// for later units, so a probe that gave none is asked again.
fn found_version(
    unit: &Unit,
    ctx: &Ctx<'_>,
    launch: &Inputs,
    command: &Command,
) -> Result<std::result::Result<String, String>> {
    let receipts = ctx.control.receipts;
    let key = launch.probe_key(command);
    if let Some(seen) = receipts.and_then(|receipts| receipts.seen_version(&key)) {
        return Ok(Ok(seen));
    }
    let out = start(unit, ctx, command)?;
    let found = match out.code {
        Some(0) => version_in(unit.tool, &out.stdout),
        c => Err(format!("it exited {c:?}")),
    };
    if let (Ok(seen), Some(receipts)) = (&found, receipts) {
        receipts.keep_version(key, seen);
    }
    Ok(found)
}

pub(super) fn version_words(unit: &Unit) -> Vec<String> {
    let mut words: Vec<String> = crate::language::of(unit.tool)
        .into_iter()
        .flat_map(|language| language.version_words(unit.tool))
        .map(|word| (*word).to_owned())
        .collect();
    words.push("--version".into());
    words
}

/// The tool run over `paths` with `words` before them, and its output, unread.
///
/// The answer is the exit code and the records that the tool's reader knows. What else a tool, or the
/// program that starts it, writes to stderr is its own remark, such as a warning about a setting. It
/// ends no check, and it proves none.
pub fn call(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    env: &[(String, String)],
) -> Result<Output> {
    let toolchain = crate::language::toolchain(unit, ctx.root)?;
    let command = command(unit, ctx, toolchain.as_deref(), None, words, env)?;
    start(unit, ctx, &command)
}

/// As [`call`], from `toolchain`, which the caller resolved once for the unit, so each of its calls
/// runs the programs of one toolchain. `program` names another of its programs than the tool's.
pub fn call_in(
    unit: &Unit,
    ctx: &Ctx<'_>,
    toolchain: &dyn Toolchain,
    program: Option<fastgate_workspace::check::Tool>,
    words: &[String],
    env: &[(String, String)],
) -> Result<Output> {
    let command = command(unit, ctx, Some(toolchain), program, words, env)?;
    start(unit, ctx, &command)
}

/// The command that runs the unit's tool, or `program` of `toolchain`, with `words` and `env`.
fn command(
    unit: &Unit,
    ctx: &Ctx<'_>,
    toolchain: Option<&dyn Toolchain>,
    program: Option<fastgate_workspace::check::Tool>,
    words: &[String],
    env: &[(String, String)],
) -> Result<Command> {
    let mut argv = command_line(unit, toolchain, program, words);
    let cwd = unit.cwd(ctx.root);
    // Another program of the toolchain already goes by its own path.
    if program.is_none() {
        name_files(unit, ctx, &cwd, &mut argv)?;
    }
    argv.splice(0..0, ctx.control.front.iter().cloned());
    let configure = environment(unit, env, toolchain);
    let configure = move |command: &mut Command| {
        inherited(command, ctx);
        configure(command);
    };
    let own;
    let search = match ctx.control.bound.and_then(|bound| bound.search) {
        Some(search) => Some(search),
        None => {
            own = fastgate_base::search_path::own(ctx.root)
                .map_err(|why| failed(unit, Failed::Start(why.into())))?;
            own.as_deref()
        }
    };
    process::command(&argv, (search, &cwd), configure).map_err(|f| failed(unit, f))
}

/// The capture backend carries explicit removals across its startup shell. The tool's own
/// settings (including the bound search path and colour switches) still win.
fn inherited(command: &mut Command, ctx: &Ctx<'_>) {
    if let Some(strict) = ctx.control.strict {
        let own: Vec<_> = command.get_envs().map(|(key, _)| key.to_owned()).collect();
        for (name, _) in std::env::vars_os() {
            let kept = name
                .to_str()
                .map(|s| fastgate_base::env::fold_name(s.to_owned()));
            if !kept.is_some_and(|key| strict.contains_key(&key)) && !own.contains(&name) {
                command.env_remove(name);
            }
        }
        if let Some(locale) = strict.get("LC_ALL") {
            command.env("LC_ALL", locale);
        }
        return;
    }
    let filtered = fastgate_workspace::config::session_environment::Filtered::of(
        ctx.control.pass_env,
        ctx.control.strip_session_env,
    );
    for name in filtered.gone {
        command.env_remove(name);
    }
    if let Some(want) = filtered.locale {
        command.env("LC_ALL", want);
    }
}

/// Names in `argv` the files that the unit's launch was bound to, so no call looks its program up
/// again and finds another one. A first word that is a whole path names its file already, and it
/// may be another program than the bound one: a toolchain can start its tool through a front end.
fn name_files(unit: &Unit, ctx: &Ctx<'_>, cwd: &Path, argv: &mut [String]) -> Result<()> {
    let found;
    let bound = match ctx.control.bound {
        Some(bound) => bound,
        None => {
            found = super::launch::resolved(unit, ctx.root).map_err(|_| {
                error(
                    &code::TOOL_MISSING,
                    format!("{}: the configured tool could not be resolved", unit.name),
                )
            })?;
            Bound {
                launcher: found.0.as_deref(),
                tool: &found.1,
                search: None,
            }
        }
    };
    let unusable = || unreadable(unit, "the resolved tool has no usable path");
    if !Path::new(&argv[0]).is_absolute() {
        let first = bound.launcher.unwrap_or(bound.tool);
        argv[0] = first.to_str().ok_or_else(unusable)?.to_owned();
    }
    if runs_tasks(&unit.launcher) {
        // Bun runs a package task of the tool's name before any file, so the tool goes by its
        // path, spelled so that Bun reads it as a file.
        argv[unit.launcher.len()] = explicit(cwd, bound.tool).ok_or_else(unusable)?;
    }
    Ok(())
}

/// Whether `launcher` takes the next word as the name of a package task when the package defines
/// one: Bun, with only flags and then `run` or nothing after it. `bun x` and `bunx` start a
/// package's program and never a task.
fn runs_tasks(launcher: &[String]) -> bool {
    let Some((program, words)) = launcher.split_first() else {
        return false;
    };
    let stem = std::path::Path::new(program).file_stem();
    if stem != Some(std::ffi::OsStr::new("bun")) {
        return false;
    }
    let mut command = words.iter().filter(|word| !word.starts_with('-'));
    matches!(command.next().map(String::as_str), None | Some("run")) && command.next().is_none()
}

/// `path` as a word that names a file: from `./` inside `cwd`, absolute otherwise.
fn explicit(cwd: &std::path::Path, path: &std::path::Path) -> Option<String> {
    match path.strip_prefix(cwd) {
        Ok(inside) => Some(format!("./{}", inside.to_str()?)),
        Err(_) => path
            .is_absolute()
            .then(|| path.to_str().map(str::to_owned))?,
    }
}

fn start(unit: &Unit, ctx: &Ctx<'_>, command: &Command) -> Result<Output> {
    process::run(command, ctx.limit, ctx.control).map_err(|f| failed(unit, f))
}

/// The words of `launcher`, with the switch that keeps its own remarks out of the tool's output,
/// because every line there is read as the tool's.
fn launcher_words(launcher: &[String]) -> Vec<String> {
    let mut words = launcher.to_vec();
    let program = words.first().map(Path::new).and_then(Path::file_stem);
    let program = program.and_then(std::ffi::OsStr::to_str);
    if let Some(quiet) = program.and_then(crate::tools::quiet_switch) {
        words.insert(1, quiet.to_owned());
    }
    words
}

/// The unit's launcher, its program, from its pinned toolchain when it has one, and `words`.
pub(super) fn command_line(
    unit: &Unit,
    toolchain: Option<&dyn Toolchain>,
    program: Option<fastgate_workspace::check::Tool>,
    words: &[String],
) -> Vec<String> {
    let mut argv = launcher_words(&unit.launcher);
    let pinned = toolchain.map(|toolchain| toolchain.program(program.unwrap_or(unit.tool)));
    argv.push(
        unit.executable
            .as_deref()
            .or_else(|| pinned.as_deref().and_then(std::path::Path::to_str))
            .unwrap_or(unit.tool.executable())
            .into(),
    );
    argv.extend(words.iter().cloned());
    argv
}

pub(super) fn environment<'a>(
    unit: &'a Unit,
    env: &'a [(String, String)],
    toolchain: Option<&'a dyn Toolchain>,
) -> impl FnOnce(&mut Command) + 'a {
    move |command| {
        command.envs(env.iter().map(|(key, value)| (key, value)));
        crate::tools::environment(command, unit.tool);
        if let Some(toolchain) = toolchain {
            toolchain.apply(command);
        }
    }
}

/// A check's report and what its exit said.
pub struct Checked {
    pub report: Report,
    pub exit: InvocationExit,
}

impl Checked {
    /// Only an unexpected finding needs a filesystem check. Never follow a link out of the project.
    pub fn outside(
        &self,
        unit: &Unit,
        ctx: &Ctx<'_>,
        files: &[String],
        dependencies: &[String],
    ) -> Result<bool> {
        let regular = |file: &str| {
            fastgate_base::fs::inspect::regular(ctx.root, Path::new(file)).unwrap_or(false)
        };
        let report = &self.report;
        findings_fit(
            files,
            dependencies,
            report.checked,
            &report.findings,
            regular,
        )
        .map(|fits| !fits)
        .map_err(|why| bad_batch(unit, why))
    }
}

/// The tool run over `paths`, its report read whole.
pub(crate) fn check(unit: &Unit, ctx: &Ctx<'_>, argv: &Argv, paths: &[String]) -> Result<Checked> {
    check_with_policy(unit, ctx, argv, paths, |_| {
        Ok(Warnings::of(unit.tool, &unit.args))
    })
}

pub(super) fn check_with_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    paths: &[String],
    policy: impl FnOnce(&Report) -> Result<Warnings>,
) -> Result<Checked> {
    let out = call(unit, ctx, &argv.words(&unit.args, paths), &argv.env)?;
    decode_with_policy(unit, ctx, &out, &[], policy)
}

/// The tool run with exactly `words`, its report read whole.
pub fn check_words(
    unit: &Unit,
    ctx: &Ctx<'_>,
    words: &[String],
    supplied: &[String],
) -> Result<Checked> {
    let out = call(unit, ctx, words, &[])?;
    decode_with_policy(unit, ctx, &out, supplied, |_| Ok(Warnings::default()))
}

pub(crate) fn decode(
    unit: &Unit,
    ctx: &Ctx<'_>,
    out: &Output,
    warnings: Warnings,
) -> Result<Checked> {
    decode_with_policy(unit, ctx, out, &[], |_| Ok(warnings))
}

fn decode_with_policy(
    unit: &Unit,
    ctx: &Ctx<'_>,
    out: &Output,
    supplied: &[String],
    policy: impl FnOnce(&Report) -> Result<Warnings>,
) -> Result<Checked> {
    let cwd = unit.cwd(ctx.root);
    let place = Place {
        root: ctx.root,
        cwd: &cwd,
    };
    let native = parse::read_native(unit.tool, out, place, supplied)
        .map_err(|why| unreadable(unit, &why))?;
    let warnings = policy(&native.report)?;
    let report = native
        .finish(warnings)
        .map_err(|why| unreadable(unit, &why))?;
    if let Some(budget) = ctx.control.report_budget {
        budget.charge(unit, report.findings.len())?;
    }
    let exit = match out.code.map(|code| meaning(unit.tool, code)) {
        Some(Exit::Clean) => InvocationExit::Clean,
        Some(Exit::Findings) => InvocationExit::Findings,
        _ => return Err(unreadable(unit, "has no recognized check exit")),
    };
    Ok(Checked { report, exit })
}

/// Name the file without putting arbitrary tool output into the diagnostic.
pub fn bad_batch(unit: &Unit, why: BatchError) -> Box<Diagnostic> {
    match why {
        BatchError::Invalid(why) => unreadable(unit, why),
        BatchError::Outside(file) => unreadable(
            unit,
            &format!(
                "a finding names a file outside the supplied batch: {}",
                excerpt(&file)
            ),
        ),
    }
}

/// Keep room for the tool, cause and exit code. Mask before escaping or shortening.
pub fn excerpt(text: &str) -> String {
    let masked = environment_secrets().mask(text);
    let mut shown = String::new();
    for c in masked.chars() {
        let escaped = c.escape_debug();
        if shown.len() + escaped.clone().count() > 99 {
            shown.push('…');
            break;
        }
        shown.extend(escaped);
    }
    shown
}

/// An unexplained report is unusable. Its bytes can include project secrets.
pub fn unreadable(unit: &Unit, why: &str) -> Box<Diagnostic> {
    let mut cause = format!("{}: {} {why}", unit.name, unit.tool.name());
    if let Some((end, _)) = cause.char_indices().nth(199)
        && cause[end..].chars().nth(1).is_some()
    {
        cause.truncate(end);
        cause.push('…');
    }
    error(&code::TOOL_OUTPUT, cause)
}

/// The most of a tool's own words a cause carries, in bytes.
const SAID_LIMIT: usize = 300;

/// [`unreadable`] for a tool call that failed, ending with the last line the tool wrote to
/// `stderr`, because that line is usually its own reason, such as the manifest it could not load.
/// The line loses its escape codes and every secret fastgate's environment holds, and a URL
/// password, because a cause is printed and stored.
pub fn unreadable_said(unit: &Unit, why: &str, stderr: &str) -> Box<Diagnostic> {
    match last_said(stderr) {
        Some(said) => unreadable(unit, &format!("{why}: {said}")),
        None => unreadable(unit, why),
    }
}

/// Only a failure reads the secrets of the environment the tool inherited.
fn environment_secrets() -> Secrets {
    let vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(name, value)| {
            let text = |os: std::ffi::OsString| os.to_string_lossy().into_owned();
            (text(name), text(value))
        })
        .collect();
    let secrets = fastgate_base::secret::values(vars.iter().map(|(n, v)| (n.as_str(), v.as_str())));
    Secrets::default().with(secrets)
}

fn last_said(stderr: &str) -> Option<String> {
    said(stderr, &environment_secrets())
}

/// The last line of `stderr` that holds text once its escape codes and control characters are
/// gone, with `secrets` and URL passwords masked, then cut to [`SAID_LIMIT`] bytes on a character
/// boundary and marked with `…` when cut. The mask comes first, so a cut never shows the start of
/// a secret.
fn said(stderr: &str, secrets: &Secrets) -> Option<String> {
    let mut plain = String::new();
    let line = stderr.lines().rev().find_map(|raw| {
        plain.clear();
        fastgate_base::plain::line(raw, &mut plain);
        let text = plain.trim();
        (!text.is_empty()).then(|| text.to_owned())
    })?;
    let masked = secrets.mask(&line);
    let mut said = String::new();
    for c in masked.chars() {
        if said.len() + c.len_utf8() > SAID_LIMIT {
            said.push('…');
            break;
        }
        said.push(c);
    }
    Some(said)
}

pub fn error(c: &'static fastgate_diag::Code, cause: String) -> Box<Diagnostic> {
    Diagnostic::error(c, cause).boxed()
}

fn failed(unit: &Unit, f: Failed) -> Box<Diagnostic> {
    let tool = unit.tool.name();
    match f {
        Failed::Refused(mut d) | Failed::NoRoom(mut d) => {
            d.cause = format!("{}: {}", unit.name, d.cause);
            d
        }
        Failed::Start(why) => error(&code::TOOL_MISSING, format!("{}: {why}", unit.name)),
        Failed::Timeout(limit) => error(
            &code::TOOL_TIMEOUT,
            format!(
                "{}: {tool} ran past {}s and was stopped",
                unit.name,
                limit.as_secs()
            ),
        ),
        Failed::InvalidText => error(
            &code::TOOL_OUTPUT,
            format!("{}: {tool} output was not UTF-8", unit.name),
        ),
        Failed::Incomplete(why) => error(
            &code::TOOL_OUTPUT,
            format!("{}: {tool}'s output was not all read: {why}", unit.name),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{SAID_LIMIT, Secrets, last_said, launcher_words, runs_tasks, said};

    #[test]
    fn only_a_bun_that_runs_package_tasks_takes_the_tool_by_its_file() {
        let words = |list: &[&str]| list.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        for launcher in [
            &["bun", "run"][..],
            &["bun"],
            &["/opt/bin/bun", "--bun", "run"],
            &["bun.exe", "--no-env-file", "run"],
        ] {
            assert!(runs_tasks(&words(launcher)), "{launcher:?}");
        }
        for launcher in [
            &[][..],
            &["bun", "x"],
            &["bunx"],
            &["bun", "run", "check"],
            &["npx"],
            &["node"],
        ] {
            assert!(!runs_tasks(&words(launcher)), "{launcher:?}");
        }
    }

    #[test]
    fn uv_keeps_its_own_remarks_out_of_the_tools_output() {
        let words = |list: &[&str]| list.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        for (written, called) in [
            (&["uv", "run"][..], &["uv", "--quiet", "run"][..]),
            (&["/opt/bin/uv", "run"], &["/opt/bin/uv", "--quiet", "run"]),
            (&["bun", "run"], &["bun", "run"]),
            (&[], &[]),
        ] {
            assert_eq!(launcher_words(&words(written)), words(called));
        }
    }

    /// The check of a launch's files says nothing about another copy further on `PATH`, so a call
    /// must not take that one when the bound file is out of reach for a moment.
    #[cfg(unix)]
    #[test]
    fn a_call_starts_the_bound_file_or_nothing() {
        use super::super::{Bound, Control, Ctx};
        use fastgate_workspace::check::{Tool, Unit};
        let root = tempfile::tempdir().expect("a project");
        let folder = root.path().join("first");
        std::fs::create_dir(&folder).expect("a folder");
        let bound = folder.join("sh");
        std::os::unix::fs::symlink("/bin/sh", &bound).expect("a program");
        // `sh` is on every `PATH`, so a new lookup would find the system's.
        let unit = Unit {
            name: "types".into(),
            tool: Tool::Ty,
            root: ".".into(),
            executable: Some("sh".into()),
            paths: Vec::new(),
            launcher: Vec::new(),
            version: "1".into(),
            project_file: None,
            args: Vec::new(),
            clippy: Default::default(),
            incremental: false,
        };
        let ctx = Ctx {
            root: root.path(),
            project_files: &[],
            threads: 1,
            limit: std::time::Duration::ZERO,
            control: Control {
                bound: Some(Bound {
                    launcher: None,
                    tool: &bound,
                    search: None,
                }),
                ..Control::default()
            },
        };
        let called = || super::command(&unit, &ctx, None, None, &[], &[]);
        assert_eq!(
            called().expect("a command").get_program(),
            bound.as_os_str()
        );
        std::fs::rename(&folder, root.path().join("aside")).expect("out of reach");
        assert!(called().is_err(), "another `sh` is not the bound one");
        std::fs::rename(root.path().join("aside"), &folder).expect("back");
        assert_eq!(
            called().expect("a command").get_program(),
            bound.as_os_str()
        );
    }

    /// Clippy starts through its front end, while its launch is bound to Cargo.
    #[cfg(unix)]
    #[test]
    fn a_program_that_a_toolchain_names_by_its_path_keeps_it() {
        use super::super::{Bound, Control, Ctx};
        use fastgate_workspace::check::{Tool, Unit};
        use std::path::{Path, PathBuf};
        struct Front(PathBuf);
        impl crate::language::Toolchain for Front {
            fn program(&self, _: Tool) -> PathBuf {
                self.0.clone()
            }
            fn files(&self, _: Tool) -> Vec<PathBuf> {
                Vec::new()
            }
            fn apply(&self, _: &mut std::process::Command) {}
        }
        let root = tempfile::tempdir().expect("a project");
        let front = Front(root.path().join("front"));
        std::os::unix::fs::symlink("/bin/sh", &front.0).expect("a front end");
        let unit = Unit {
            name: "lint".into(),
            tool: Tool::Clippy,
            root: ".".into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: "1".into(),
            project_file: None,
            args: Vec::new(),
            clippy: Default::default(),
            incremental: false,
        };
        let ctx = Ctx {
            root: root.path(),
            project_files: &[],
            threads: 1,
            limit: std::time::Duration::ZERO,
            control: Control {
                bound: Some(Bound {
                    launcher: None,
                    tool: Path::new("/bin/sh"),
                    search: None,
                }),
                ..Control::default()
            },
        };
        let command = super::command(&unit, &ctx, Some(&front), None, &[], &[]);
        let command = command.expect("a command");
        assert_eq!(command.get_program(), front.0.as_os_str());
    }

    #[test]
    fn a_cause_takes_the_last_line_a_tool_said_without_escape_codes() {
        let stderr = "warning: noise\nerror: failed to load \x1b[1mvendor/odd\x1b[0m\n  \n";
        assert_eq!(
            last_said(stderr).as_deref(),
            Some("error: failed to load vendor/odd")
        );
        let titled = "error: gone\x1b]0;title\x07\n";
        assert_eq!(last_said(titled).as_deref(), Some("error: gone"));
        assert_eq!(last_said(" \n\n"), None);
    }

    #[test]
    fn a_line_of_only_escape_codes_is_not_the_last_line() {
        let stderr = "error: the real one\n\x1b[0m\n\x07\n";
        assert_eq!(last_said(stderr).as_deref(), Some("error: the real one"));
        assert_eq!(last_said("\x1b[0m\n\x1b]0;t\x07\n"), None);
    }

    #[test]
    fn a_url_password_is_masked_before_the_cut() {
        let password = "p".repeat(SAID_LIMIT);
        let stderr = format!("error: https://user:{password}@host/x failed\n");
        let said = last_said(&stderr).unwrap();
        assert_eq!(said, "error: https://user:[redacted]@host/x failed");
    }

    #[test]
    fn a_secret_of_the_environment_is_masked() {
        let stderr = "error: rejected sekret-value-1 for sekret-value-1-and-more\n";
        assert_eq!(
            said(stderr, &Secrets::default().with(["sekret-value-1"])).as_deref(),
            Some("error: rejected [redacted] for [redacted]-and-more")
        );
    }

    #[test]
    fn a_long_line_is_cut_on_a_character_boundary() {
        let said = last_said(&"é".repeat(SAID_LIMIT)).unwrap();
        assert!(said.ends_with('…'));
        assert!(said.len() <= SAID_LIMIT + '…'.len_utf8());
        assert_eq!(said.chars().filter(|c| *c == 'é').count(), SAID_LIMIT / 2);
    }
}
