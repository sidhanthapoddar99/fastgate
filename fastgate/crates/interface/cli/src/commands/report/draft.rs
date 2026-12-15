//! `fastgate report draft`: one Markdown report in the home's `reports/`, with every private name,
//! path and secret taken out before it is written, for the person to read. Nothing is sent; with
//! `gh` logged in, only the run's FG codes go out, to find open issues that may be the same.

use super::{gh, redact};
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use crate::runview::retained::{History, Saved};
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::{Diagnostic, codes::cli as cli_code};
use fastgate_store::Area;
use fastgate_workspace::config::Loaded;
use serde_json::Value;
use std::fmt::Write;
use std::path::{Path, PathBuf};

pub(super) const DOC: Doc = Doc {
    path: "report draft",
    examples: &[
        Example {
            run: "fastgate report draft --help",
            does: "Show what a draft holds and what it leaves out",
        },
        Example {
            run: "fastgate report draft --title t --what w --run 1-1 --help",
            does: "The same help; --run names the run the report is about",
        },
        Example {
            run: "fastgate report draft --title t --what w --config fastgate.toml --tier fast --budget 30s --worktree main --help",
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
             and the account's names become <project>, <host> and <user>. It prints the file's \
             path and every rule it applied. Nothing is sent: when gh is logged in, only the \
             run's FG codes go to GitHub, to list open issues that may be the same.",
        )
        .arg(super::text_arg(
            "title",
            "TEXT",
            "The issue's title: one line that names the problem",
        ))
        .arg(super::text_arg(
            "what",
            "TEXT",
            "What happened, what you expected, and how to make it happen again",
        ))
        .arg(
            Arg::new("run")
                .long("run")
                .value_name("ID")
                .help("The run the report is about [default: the last run in this checkout]"),
        )
        .args(crate::commands::load_args::load_args())
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    let title = one_line(m, "title")?;
    let what = m.get_one::<String>("what").map_or("", String::as_str);
    let checkout = Checkout::read(m)?;
    let codes = checkout.saved.as_ref().map(codes_of).unwrap_or_default();
    let body = document(title, what, &checkout, &codes)?;
    let (text, redactions) = redact::of_machine(checkout.root(), checkout.projects()).apply(&body);
    let path = write(&text, title)?;
    let reach = gh::reach();
    let similar = match reach {
        gh::Reach::LoggedIn => gh::similar(&codes),
        gh::Reach::LoggedOut | gh::Reach::Missing => Vec::new(),
    };
    Ok(Outcome::new()
        .text(summary(&path, text.len(), &redactions, reach, &similar))
        .field("path", &path)
        .field("bytes", text.len())
        .field("redactions", &redactions)
        .field("codes", &codes)
        .field("gh", reach)
        .field("similar", &similar)
        .diagnostics(checkout.warnings())
        .next(format!("fastgate report send {}", path.display())))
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

/// The checkout the report is about: its config and its run, or why its config could not be read.
struct Checkout {
    loaded: Result<Loaded, Failure>,
    saved: Option<Saved>,
}

impl Checkout {
    /// A report about a config that does not load still holds that config's errors; only a
    /// named run needs the config.
    fn read(m: &ArgMatches) -> Result<Self, Failure> {
        let id = m.get_one::<String>("run");
        let loaded = crate::selection::load(m);
        let saved = match (&loaded, id) {
            (Ok(loaded), _) => run_of(loaded, id)?,
            (Err(_), None) => None,
            (Err(_), Some(_)) => return Err(loaded.err().unwrap_or(Failure(Vec::new()))),
        };
        Ok(Self { loaded, saved })
    }

    fn root(&self) -> Option<&Path> {
        self.loaded.as_ref().ok().map(|l| l.root.as_path())
    }

    /// Every spelling of the project's name: its folder, and its ID with and without the hex
    /// part fastgate adds.
    fn projects(&self) -> Vec<String> {
        let Ok(loaded) = &self.loaded else {
            return Vec::new();
        };
        let mut names: Vec<String> = loaded
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .into_iter()
            .collect();
        if let Ok(id) = crate::runview::project_id(loaded) {
            let id = id.as_str().to_owned();
            names.extend(id.rsplit_once('-').map(|(name, _)| name.to_owned()));
            names.push(id);
        }
        names
    }

    fn warnings(&self) -> Vec<Diagnostic> {
        self.loaded
            .as_ref()
            .map(|l| l.warnings.clone())
            .unwrap_or_default()
    }
}

fn run_of(loaded: &Loaded, id: Option<&String>) -> Result<Option<Saved>, Failure> {
    let history = History::of(loaded)?;
    let Some(id) = id else {
        return history.last(false);
    };
    match history.by_id(id)? {
        Some(saved) => Ok(Some(saved)),
        None => Err(Diagnostic::error(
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
                && fastgate_diag::codes::find(code).is_some()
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
fn document(
    title: &str,
    what: &str,
    checkout: &Checkout,
    codes: &[String],
) -> Result<String, Failure> {
    let mut text = format!("# {title}\n\n## What happened\n\n{}\n\n", what.trim());
    text.push_str(&facts());
    text.push_str("\n## The run\n\n");
    match &checkout.saved {
        Some(saved) => {
            if !codes.is_empty() {
                let _ = writeln!(text, "FG codes: {}\n", codes.join(", "));
            }
            fenced(&mut text, &saved.text());
        }
        None => text.push_str("No run was kept in this checkout.\n"),
    }
    text.push_str("\n## Doctor\n\n");
    fenced(&mut text, &crate::commands::doctor::findings()?);
    text.push_str("\n## Config\n\n");
    fenced(&mut text, &config(&checkout.loaded));
    Ok(text)
}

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
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .or_else(|| {
            let out = fastgate_base::launch::output(std::process::Command::new("uname").arg("-r"));
            out.ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
        })?;
    Some(release.trim().to_owned()).filter(|r| !r.is_empty())
}

/// The set config values with secrets masked, as `config show` lists them. A value under an
/// `env` table is left out, because a variable's value may be private even when its name is not.
fn config(loaded: &Result<Loaded, Failure>) -> String {
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(Failure(errors)) => {
            let mut text = String::from("The config could not be read:\n");
            for e in errors {
                let _ = writeln!(text, "{} {}", e.code.id, e.cause);
            }
            return text;
        }
    };
    let mut text = String::new();
    for row in fastgate_workspace::config::show::set_values(loaded) {
        let value = if row.key.split('.').any(|part| part == "env") {
            Value::String("(left out)".into())
        } else {
            row.value
        };
        let _ = writeln!(text, "{} = {value}", row.key);
    }
    if text.is_empty() {
        text.push_str("(nothing set)\n");
    }
    text
}

/// `body` inside a fence longer than any run of backticks it holds, so it cannot end the fence.
fn fenced(text: &mut String, body: &str) {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let _ = writeln!(text, "{fence}text\n{}\n{fence}", body.trim_end());
}

/// Writes the report under a new name in the home's `reports/`, never over another.
fn write(text: &str, title: &str) -> Result<PathBuf, Failure> {
    let home = fastgate_store::Home::open(&fastgate_store::locate()?)?;
    let folder = home.path(Area::Reports);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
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
