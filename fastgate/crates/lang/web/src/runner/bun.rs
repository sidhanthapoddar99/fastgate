//! Bun: its own JUnit file names the cases. That file says nothing of a second try or of an error
//! outside the cases, so those are read from what Bun prints.

use super::Start;
use super::report::Results;
use fastgate_run::case::junit;
use fastgate_run::process::Ended;
use fastgate_run::{CaseId, CaseResult, Reported};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

const OUTSIDE: &str = "# Unhandled error between tests";
/// What comes between an error and the first place Bun gives it.
const AT: &str = " at ";

pub(super) fn run(
    start: &Start<'_>,
    isolate: bool,
    bunfig: Option<&str>,
    results: &mut Results<'_>,
) -> fastgate_diag::Result<Ended> {
    let Start { ctx, .. } = start;
    let report = start.folder.join("junit.xml");
    let mut ours = vec![
        "--reporter=junit".to_owned(),
        format!("--reporter-outfile={}", report.display()),
    ];
    if start.unrestricted() {
        ours.push("--pass-with-no-tests".to_owned());
    }
    // Bun's parallel workers load the default config beside a named one, and it can import modules
    // that the named one leaves out.
    if let Some(file) = bunfig {
        if fastgate_base::fs::Beneath::open(start.cwd)
            .and_then(|dir| dir.regular(Path::new(file)))
            .ok()
            .flatten()
            != Some(true)
        {
            return Err(super::stopped(
                ctx,
                &format!("cannot open bunfig {file} as a regular file"),
            ));
        }
        ours.push(format!("--config=./{file}"));
    }
    let parallel = bunfig.is_none()
        && !start
            .suite
            .args
            .iter()
            .any(|arg| arg == "--config" || arg.starts_with("--config="));
    if parallel {
        ours.push(format!("--parallel={}", start.width));
        ours.extend((!isolate).then(|| "--no-isolate".to_owned()));
    } else if isolate {
        ours.push("--isolate".to_owned());
    }
    let own = start.executable().unwrap_or_else(|| "bun".to_owned());
    let program = [own, "test".to_owned()];
    let files = super::exact::bun(&start.selected_paths());
    let mut printed = Printed::default();
    let mut header = None;
    let ended = ctx.launcher.run_observed(
        &start.argv(&program, files, ours),
        &ENVIRONMENT.map(|(name, value)| (name.to_owned(), value.to_owned())),
        ctx.target_cap(),
        &mut |line| {
            if header.is_none() && line.starts_with("bun test v") {
                header = Some(line.to_owned());
            }
            true
        },
        &mut |line| printed.line(line),
    )?;
    if let Some(header) = header {
        told_by(&header, parallel, results);
    }
    let retired = ctx.launcher.freeze().map(drop);
    let empty = results.tool.is_some()
        && printed.empty()
        && start.unrestricted()
        && ended.exit == Some(0)
        && whole_folder(start.cwd, bunfig);
    let rows = retired
        .map_err(|fault| fault.cause)
        .and_then(|()| rows(&report, empty));
    take(start, rows, printed, &ended, results);
    Ok(ended)
}

/// Without a report, an empty search below a configured test root says
/// nothing about tests elsewhere in the project.
fn whole_folder(cwd: &Path, bunfig: Option<&str>) -> bool {
    let file = cwd.join(bunfig.unwrap_or("bunfig.toml"));
    let bytes = match fastgate_base::fs::regular::read(&file, 1 << 20) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return bunfig.is_none(),
        Err(_) => return false,
    };
    let Some(config) = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.parse::<toml::Table>().ok())
    else {
        return false;
    };
    let Some(test) = config.get("test") else {
        return true;
    };
    test.get("root").is_none() && test.get("pathIgnorePatterns").is_none()
}

/// The variables that every start of Bun gets.
pub(crate) const ENVIRONMENT: [(&str, &str); 2] = [
    // A missing snapshot fails, and none is written. Bun has no flag for it.
    ("CI", "true"),
    // Bun prints no passed case to an agent, and only that line tells of a second try.
    ("AGENT", "0"),
];

/// Reads Bun's first line: its version, and whether it spread the files, which it then names.
fn told_by(header: &str, parallel: bool, results: &mut Results<'_>) {
    let version = header.split_whitespace().nth(2).unwrap_or_default();
    results.tool = Some(format!("bun {}", version.trim_start_matches('v')));
    // Bun takes any flag it does not know without a word.
    if parallel && !header.ends_with("PARALLEL") {
        results.warning = Some(
            "this Bun has no `--parallel`, so `parallel` and `isolate` do nothing: its files ran \
             one after another and shared their globals"
                .to_owned(),
        );
    }
}

fn take(
    start: &Start<'_>,
    rows: Result<Vec<CaseResult>, String>,
    printed: Printed,
    ended: &Ended,
    results: &mut Results<'_>,
) {
    match rows {
        Ok(mut rows) => {
            printed.count_tries(&mut rows);
            in_project(start.ctx.root, start.cwd, &mut rows);
            rows.into_iter().for_each(|row| results.case(row));
        }
        // Bun writes no file when every test file failed to load.
        Err(_) if !ended.killed && ended.exit == Some(1) && !printed.errors.is_empty() => {}
        Err(why) => {
            let file = printed.last_file(start.cwd).filter(|_| !printed.own_crash);
            let mut row = file.map(|file| CaseResult::new(CaseId(file), Reported::Failed, None));
            in_project(start.ctx.root, start.cwd, row.as_mut_slice());
            if !row.is_some_and(|row| results.died(row.id, "Bun", ended)) {
                results.fault = Some(why);
            }
        }
    }
    if ended.exit != Some(0) {
        results.errors = printed.errors;
    }
}

/// Each case by its file, as Bun names it, with two of one name told apart by `#2`.
fn rows(report: &Path, empty: bool) -> Result<Vec<CaseResult>, String> {
    // Bun prints its empty inventory instead of writing a JUnit file.
    let text = match std::fs::read_to_string(report) {
        Ok(text) => text,
        Err(e) if empty && e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Bun ended without its JUnit file: {e}")),
    };
    junit::parse_by_suite(&text)
}

/// Puts the folder Bun started in before each file, and numbers the cases that share a name.
fn in_project(root: &Path, cwd: &Path, rows: &mut [CaseResult]) {
    let prefix = cwd
        .strip_prefix(root)
        .ok()
        .and_then(fastgate_base::path::slashes);
    let prefix = prefix.filter(|prefix| !prefix.is_empty());
    let mut seen = BTreeMap::<String, usize>::new();
    for row in rows {
        if let Some(prefix) = &prefix {
            row.id.0 = format!("{prefix}/{}", row.id.0);
        }
        let count = seen.entry(row.id.0.clone()).or_default();
        *count += 1;
        if *count > 1 {
            row.id.0.push_str(&format!("#{count}"));
        }
    }
}

/// What Bun printed of its files, its passed cases and the errors between them.
#[derive(Default)]
struct Printed {
    no_tests: bool,
    lines: Vec<Line>,
    errors: Vec<String>,
    /// Bun took the blame for its crash.
    own_crash: bool,
}

enum Line {
    /// Perhaps the name of the file whose cases follow.
    File(String),
    Passed(Passed),
}

/// A case that passed, under the first line of its name.
struct Passed {
    name: String,
    tries: usize,
    /// The next line that tells of a second try: the end of the name when it has a line break,
    /// and otherwise something that a test printed.
    more: Option<(String, usize)>,
}

impl Passed {
    /// How often the case `id` was tried.
    fn tries(&self, id: &str) -> usize {
        let end = id.rsplit_once('\n').map(|(_, end)| end);
        let more = self.more.as_ref();
        let more = more.filter(|(line, _)| Some(line.as_str()) == end);
        more.map_or(self.tries, |(_, tries)| *tries)
    }
}

impl Printed {
    /// The test file that Bun named last, which it does before it runs the file.
    fn last_file(&self, cwd: &Path) -> Option<String> {
        let named = |line: &Line| match line {
            Line::File(file) if cwd.join(file).is_file() => Some(file.clone()),
            _ => None,
        };
        self.lines.iter().rev().find_map(named)
    }

    fn empty(&self) -> bool {
        self.no_tests && self.lines.is_empty() && self.errors.is_empty() && !self.own_crash
    }

    fn line(&mut self, line: &str) {
        self.no_tests |= line == "No tests found!";
        self.own_crash |= line.starts_with("oh no: Bun has crashed");
        if line == OUTSIDE {
            self.errors.push(String::new());
        } else if line.starts_with("error: ")
            && let Some(error) = self.errors.last_mut()
            && error.is_empty()
        {
            error.push_str(line);
        } else if line.trim_start().starts_with("at ")
            && let Some(error) = self.errors.last_mut()
            && !error.is_empty()
            && !error.contains(AT)
        {
            error.push_str(AT);
            error.push_str(&line.trim_start()["at ".len()..]);
        } else if let Some(case) = line.strip_prefix("(pass) ") {
            let (name, tries) = tried(case);
            self.lines.push(Line::Passed(Passed {
                name: name.to_owned(),
                tries,
                more: None,
            }));
        } else if let (end, tries @ 2..) = tried(line) {
            if let Some(Line::Passed(case)) = self.lines.last_mut() {
                case.more.get_or_insert((end.to_owned(), tries));
            }
        } else if let Some(file) = line.strip_suffix(':') {
            self.lines.push(Line::File(file.to_owned()));
        }
    }

    /// Gives each passed case its number of retries. Unless Bun printed exactly the passed cases
    /// of its report, nothing proves that the others ran once, so they keep no number and their
    /// pass stands for this run alone.
    fn count_tries(&self, rows: &mut [CaseResult]) {
        let files: BTreeSet<_> = rows.iter().filter_map(|row| row.id.group()).collect();
        let (mut tries, mut file) = (BTreeMap::<_, VecDeque<_>>::new(), "");
        for line in &self.lines {
            match line {
                Line::File(name) if files.contains(name.as_str()) => file = name,
                Line::File(_) => {}
                Line::Passed(case) => {
                    let id = format!("{file} {}", case.name);
                    tries.entry(id).or_default().push_back(case);
                }
            }
        }
        let mut whole = true;
        for row in rows
            .iter_mut()
            .filter(|row| row.reported == Reported::Passed)
        {
            let id = &row.id.0;
            let first = id.split_once('\n').map_or(id.as_str(), |(first, _)| first);
            let printed = tries.get_mut(first).and_then(VecDeque::pop_front);
            whole &= printed.is_some();
            let count = printed.map(|case| case.tries(id));
            row.retries = count.map(|count| count - 1);
            row.earlier = vec![None; row.retries.unwrap_or(0)];
        }
        if !whole || tries.values().any(|left| !left.is_empty()) {
            for row in rows.iter_mut().filter(|row| row.retries == Some(0)) {
                row.retries = None;
            }
        }
    }
}

/// The name and the number of tries in `name (attempt 3) [1.20ms]`, where the last two parts can
/// be missing.
fn tried(line: &str) -> (&str, usize) {
    let timed = line
        .rsplit_once(" [")
        .filter(|(_, time)| time.ends_with("s]"));
    let case = timed.map_or(line, |(case, _)| case);
    let tried = case.strip_suffix(')').and_then(|case| {
        let (name, tries) = case.rsplit_once(" (attempt ")?;
        Some((name, tries.parse().ok().filter(|tries| *tries > 0)?))
    });
    tried.unwrap_or((case, 1))
}

#[cfg(test)]
mod tests;
