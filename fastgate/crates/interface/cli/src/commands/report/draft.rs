//! `fastgate report draft`: one Markdown report in the home's `reports/`, with every private name,
//! path and secret taken out before it is written, for the person to read. Nothing is sent; with
//! `gh` logged in, only the run's FG codes go out, to find open issues that may be the same.

use super::{gh, redact};
use crate::commands::named_run;
use crate::fault::{Found, Kind};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use crate::runview::retained::{History, Lookup, OLDER, Saved};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes, codes::cli as cli_code};
use fastgate_store::{Area, ProjectId};
use fastgate_workspace::config::Loaded;
use serde_json::Value;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub(super) const DOC: Doc = Doc {
    path: "report draft",
    examples: &[
        Example {
            run: "fastgate report draft --title t --what w --run 1-1 --help",
            does: "Show what a draft holds and what it leaves out; --run names the run the report is about",
        },
        Example {
            run: "fastgate report draft --fault internal-error --help",
            does: "The same help; with --fault, fastgate writes the title and what happened",
        },
        Example {
            run: "fastgate report draft --title t --what w --config .fastgate/fastgate.yaml --case-limit 30s --limit 30m --worktree main --help",
            does: "The same help; the config flags pick the checkout and config, as in fastgate last",
        },
    ],
    failing: &[Example {
        run: "fastgate report draft --title t --what w --run 1-1",
        does: "Exit 2: this checkout kept no run 1-1, so nothing is written",
    }],
    related: &["last", "doctor", "explain"],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/report-draft.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    Command::new("draft")
        .about("Write a redacted report about fastgate to read before it is sent")
        .long_about(
            "Write one Markdown report about a problem with fastgate to `reports/` in the home: \
             fastgate's version and build, the system, doctor's findings, the run with its FG \
             codes and why-lines, the config with secrets masked, and the --what text. Before it \
             is written, secrets become [redacted], the checkout's paths become relative, the \
             home becomes ~, other absolute paths become <path>, and the project's, the host's \
             and the account's names become <project>, <host> and <user>. The project's own files \
             become <file>, and the telling names of its checks, boundaries, services and steps a \
             kind and a number, such as check-1. It prints the file's path and every rule it \
             applied. Nothing is sent: when gh is logged in, only the run's FG codes go to \
             GitHub, to list open issues that may be the same. With --fault, which the line at the \
             end of a run gives, fastgate writes the title and what happened from the \
             run's own numbers, with no name of yours in them. Then --title replaces its title, and \
             --what adds to its text.",
        )
        .arg(text_arg(
            "title",
            "The issue's title: one line that names the problem",
        ))
        .arg(text_arg(
            "what",
            "What happened, what you expected, and how to make it happen again",
        ))
        .arg(
            super::fault_arg(FAULT)
                .long(FAULT)
                .help("The fault of fastgate itself that the run's end told of; it needs no --title and no --what"),
        )
        .arg(
            Arg::new("run")
                .long("run")
                .value_name("ID")
                .help("The run the report is about: its ID, or the first 6 characters or more [default: the last run in this checkout]"),
        )
        .args(crate::commands::load_args::load_args())
}

const FAULT: &str = "fault";

/// The line of a report that says which fault it is about, before the fault's word.
const ABOUT: &str = "Fault: ";

/// A one-line text flag, which a report about a fault of fastgate itself does not need.
fn text_arg(name: &'static str, help: &'static str) -> Arg {
    Arg::new(name)
        .long(name)
        .value_name("TEXT")
        .required_unless_present(FAULT)
        .help(help)
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let title = m.contains_id("title").then(|| one_line(m, "title"));
    let title = title.transpose()?;
    let what = m.get_one::<String>("what").map_or("", String::as_str);
    let mut checkout = Checkout::read(m)?;
    if checkout.older && (m.contains_id("run") || m.contains_id(FAULT)) {
        return Ok(Outcome::new()
            .text(format!("{OLDER}\n"))
            .field("older_report", true)
            .next("fastgate run"));
    }
    let found = match super::fault_of(m, FAULT) {
        Some(kind) => Some(checkout.fault(kind, m.contains_id("run"))?),
        None => None,
    };
    let codes = checkout.saved.as_ref().map(codes_of).unwrap_or_default();
    let (title, what) = match &found {
        Some(found) => (title.unwrap_or(&found.title), told(found, what)),
        None => (title.unwrap_or_default(), what.to_owned()),
    };
    let body = document(title, &what, &checkout, &codes);
    let (text, redactions) =
        redact::of_machine(checkout.root.as_deref(), checkout.projects.clone())
            .general(checkout.given_names())
            .apply(&body);
    let text = visible(&text);
    let path = write(&text)?;
    let reach = gh::reach();
    let similar = match reach {
        gh::Reach::LoggedIn => gh::similar(&codes),
        gh::Reach::LoggedOut | gh::Reach::Missing => Vec::new(),
    };
    let mut message = summary(&path, text.len(), &redactions, reach, &similar);
    if checkout.older {
        let _ = writeln!(message, "{OLDER}");
    }
    Ok(Outcome::new()
        .text(message)
        .field("path", &path)
        .field("bytes", text.len())
        .field("redactions", &redactions)
        .field("codes", &codes)
        .field("gh", reach)
        .field("similar", &similar)
        .diagnostics(checkout.warnings())
        .next(format!("fastgate report send {}", path.display())))
}

/// What happened in fastgate's own words, then in the user's, then the line for [`about`].
fn told(found: &Found, what: &str) -> String {
    let about = format!("{ABOUT}{}", found.kind.name());
    let parts = [found.happened.as_str(), what.trim(), &about];
    let parts: Vec<&str> = parts.into_iter().filter(|part| !part.is_empty()).collect();
    parts.join("\n\n")
}

/// The fault that a drafted report is about, by what it says happened.
pub(super) fn about(happened: &str) -> Option<Kind> {
    let last = happened
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())?;
    Kind::of(last.strip_prefix(ABOUT)?.trim())
}

fn one_line<'a>(m: &'a ArgMatches, name: &str) -> Result<&'a str, Failure> {
    let text = m.get_one::<String>(name).map_or("", |t| t.trim());
    if text.is_empty() || text.contains(['\n', '\r']) {
        return Err(Diagnostic::error(
            &cli_code::USAGE,
            format!("--{name} must be one line of text"),
        )
        .into());
    }
    Ok(text)
}

/// The checkout the report is about: its config and its run, or why its config could not be
/// read, and where it is and what it is called, for the redaction.
struct Checkout {
    loaded: Result<Loaded, Failure>,
    saved: Option<Saved>,
    older: bool,
    root: Option<PathBuf>,
    projects: Vec<String>,
}

impl Checkout {
    /// A report about a config that does not load still holds that config's errors; only a
    /// named run needs the config. Its place and names then come from the working folder's
    /// repository, so the errors and `--what` still lose them.
    fn read(m: &ArgMatches) -> Result<Self, Failure> {
        let id = m.get_one::<String>("run");
        let loaded = crate::selection::load(m);
        let saved = match (&loaded, id) {
            (Ok(loaded), _) => run_of(loaded, id)?,
            (Err(_), None) => Lookup::Missing,
            (Err(_), Some(_)) => return Err(loaded.err().unwrap_or(Failure(Vec::new()))),
        };
        let (root, projects) = match &loaded {
            Ok(loaded) => (
                Some(loaded.root.clone()),
                names(&loaded.root, crate::runview::project_id(loaded).ok()),
            ),
            Err(_) => working_folder(),
        };
        Ok(Self {
            loaded,
            older: matches!(saved, Lookup::Older),
            saved: match saved {
                Lookup::Current(report) => Some(report),
                _ => None,
            },
            root,
            projects,
        })
    }

    /// What the run's own report says of the fault `kind`. An internal error can keep no report, so
    /// one that was not `named` is told without a run, and not beside another one.
    fn fault(&mut self, kind: Kind, named: bool) -> Result<Found, Failure> {
        let report = self.saved.as_ref().map(Saved::report);
        if let Some(found) = report.and_then(|report| Found::in_report(report, kind)) {
            return Ok(found);
        }
        if kind == Kind::InternalError && !named {
            self.saved = None;
            return Ok(Found::of_no_report());
        }
        let run = if named { "that run" } else { "the last run" };
        Err(Diagnostic::error(
            &cli_code::USAGE,
            format!(
                "{run} has no fault `{}` in its report, so there is nothing to write; `--run` \
                 names the run whose end told of it",
                kind.name()
            ),
        )
        .into())
    }

    /// What the project calls its checks, parts and services.
    fn given_names(&self) -> redact::general::Names {
        let project = self.loaded.as_ref().ok().map(|loaded| &loaded.project);
        redact::general::Names::of(project, self.saved.as_ref().map(Saved::report))
    }

    fn warnings(&self) -> Vec<Diagnostic> {
        self.loaded
            .as_ref()
            .map(|l| l.warnings.clone())
            .unwrap_or_default()
    }
}

fn names(root: &Path, id: Option<ProjectId>) -> Vec<String> {
    redact::project_names(Some(root), id.as_ref().map(ProjectId::as_str))
}

/// The working folder's repository, or the folder itself outside one.
fn working_folder() -> (Option<PathBuf>, Vec<String>) {
    let Ok(cwd) = std::env::current_dir() else {
        return (None, Vec::new());
    };
    match fastgate_workspace::git::Repo::open(&cwd) {
        Ok(repo) => {
            let id = repo
                .common_dir()
                .ok()
                .map(|dir| ProjectId::from_git_common_dir(&dir));
            let names = names(&repo.top, id);
            (Some(repo.top), names)
        }
        Err(_) => {
            let names = names(&cwd, None);
            (Some(cwd), names)
        }
    }
}

fn run_of(loaded: &Loaded, id: Option<&String>) -> Result<Lookup, Failure> {
    let history = History::of(loaded)?;
    let Some(id) = id else {
        return history.last(false);
    };
    let named = named_run::of_project(loaded, id)?;
    let ids = named.map_or_else(
        || vec![id.clone()],
        |run| std::iter::once(run.id).chain(run.short_id).collect(),
    );
    match history.by_id(&ids)? {
        found @ (Lookup::Current(_) | Lookup::Older) => Ok(found),
        Lookup::Missing => Err(Diagnostic::error(
            &cli_code::REPORT_NO_RUN,
            format!("this checkout kept no run {id}, so the report was not written"),
        )
        .into()),
    }
}

/// Every FG code the run's report names, once each, in order.
fn codes_of(saved: &Saved) -> Vec<String> {
    let mut codes = Vec::new();
    collect_codes(saved.report(), &mut codes);
    codes
}

fn collect_codes(value: &Value, codes: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(code) = map.get("code").and_then(Value::as_str)
                && (codes::find(code).is_some() || codes::is_retired(code))
                && !codes.iter().any(|c| c == code)
            {
                codes.push(code.to_owned());
            }
            map.values().for_each(|v| collect_codes(v, codes));
        }
        Value::Array(items) => items.iter().for_each(|v| collect_codes(v, codes)),
        _ => {}
    }
}

/// The report before redaction.
fn document(title: &str, what: &str, checkout: &Checkout, codes: &[String]) -> String {
    let mut text = format!("# {title}\n\n## What happened\n\n{}\n\n", what.trim());
    text.push_str(&facts());
    text.push_str("\n## The run\n\n");
    match &checkout.saved {
        Some(saved) => {
            if !codes.is_empty() {
                let _ = writeln!(text, "FG codes: {}\n", codes.join(", "));
            }
            fenced(&mut text, &super::run::text(saved.report()));
        }
        None => text.push_str("No run was kept in this checkout.\n"),
    }
    text.push_str("\n## Doctor\n\n");
    fenced(&mut text, &crate::commands::doctor::findings());
    text.push_str("\n## Config\n\n");
    fenced(&mut text, &super::config::text(&checkout.loaded));
    text
}

/// `text` with the marks in the person's own words written so that GitHub shows them: outside a
/// fence it takes `<path>` for HTML and drops it. The title is no Markdown and stays.
fn visible(text: &str) -> String {
    let Some((title, rest)) = text.split_once('\n') else {
        return text.to_owned();
    };
    let (words, facts) = rest.split_once(FACTS).unwrap_or((rest, ""));
    let mut words = words.to_owned();
    for mark in ["<path>", "<file>", "<project>", "<host>", "<user>"] {
        words = words.replace(mark, &format!("\\{mark}"));
    }
    let facts = if facts.is_empty() {
        String::new()
    } else {
        format!("{FACTS}{facts}")
    };
    format!("{title}\n{words}{facts}")
}

/// The heading after the person's own words.
const FACTS: &str = "\n## fastgate\n";

/// fastgate's version and build, and the system it runs on.
fn facts() -> String {
    let mut text = format!(
        "## fastgate\n\n- version: {} ({})\n- system: {} {}\n",
        crate::version::shown(),
        crate::version::BUILD,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    if let Some(kernel) = kernel() {
        let _ = writeln!(text, "- kernel: {kernel}");
    }
    text
}

/// The kernel's release, where the system says it; a system that does not is left out.
fn kernel() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|release| release.trim().to_owned())
        .filter(|release| !release.is_empty())
        .or_else(|| super::uname("-r"))
}

/// `body` inside a fence longer than any run of backticks it holds, so it cannot end the fence.
fn fenced(text: &mut String, body: &str) {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let _ = writeln!(text, "{fence}text\n{}\n{fence}", body.trim_end());
}

/// Writes the report under a new name in the home's `reports/`, never over another. The name
/// comes from the redacted title, because the path is printed.
fn write(text: &str) -> Result<PathBuf, Failure> {
    let home = fastgate_store::Home::open(&fastgate_store::locate()?)?;
    let folder = home.path(Area::Reports);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let title = text.lines().next().unwrap_or("").trim_start_matches("# ");
    let slug = slug(title);
    for n in 0.. {
        let suffix = if n == 0 {
            String::new()
        } else {
            format!("-{n}")
        };
        let path = folder.join(format!("{stamp}-{slug}{suffix}.md"));
        if fastgate_base::fs::atomic::create_new(&path, text.as_bytes())?.0 {
            return Ok(path);
        }
    }
    unreachable!("an unbounded range ends only by returning")
}

/// The title in lower case, with each run of other characters as one dash, at most 40 long.
fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    if slug.is_empty() {
        "report".into()
    } else {
        slug
    }
}

fn summary(
    path: &Path,
    bytes: usize,
    redactions: &[redact::Redaction],
    reach: gh::Reach,
    similar: &[gh::Issue],
) -> String {
    let mut text = format!(
        "Wrote {} ({bytes} bytes). Nothing was sent.\n",
        path.display()
    );
    if redactions.is_empty() {
        text.push_str("Redacted: nothing matched a rule.\n");
    } else {
        let rules: Vec<String> = redactions
            .iter()
            .map(|r| format!("{} {}", r.rule, r.count))
            .collect();
        let _ = writeln!(text, "Redacted: {}.", rules.join(", "));
    }
    match reach {
        gh::Reach::LoggedIn if similar.is_empty() => {
            text.push_str("No open issue names this run's FG codes.\n");
        }
        gh::Reach::LoggedIn => {
            text.push_str("Open issues that may be the same; add to one instead:\n");
            for issue in similar {
                let _ = writeln!(text, "  #{} {}  {}", issue.number, issue.title, issue.url);
            }
        }
        gh::Reach::LoggedOut => {
            text.push_str("gh is not logged in to github.com, so no open issues were searched.\n");
        }
        gh::Reach::Missing => {
            text.push_str("gh is not on PATH, so no open issues were searched.\n");
        }
    }
    text.push_str("Read the whole file before it is sent.\n");
    text
}
