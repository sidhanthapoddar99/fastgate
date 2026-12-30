//! Where large files change often, from the current checkout and its Git history.

#[cfg(test)]
mod tests;

use super::args;
use super::page::{Column, Page, count, maybe, moment};
use super::period::{CALENDAR, Period};
use crate::commands::load_args::process_options;
use crate::frame::spec::{Doc, Example, Failure, Outcome};
use clap::{Arg, ArgMatches, Command};
use fastgate_analytics::{commands, timings};
use fastgate_base::{format::duration, path::slashes_cow, time::now_ms};
use fastgate_diag::codes::config::NOT_FOUND;
use fastgate_quality::{Amount, Code, Pair, Place};
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, LoadOptions, load};
use fastgate_workspace::git::Repo;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) const DOC: Doc = Doc {
    path: "analyze code",
    examples: &[
        Example {
            run: "fastgate analyze code",
            does: "The ten large files that changed most often over the last 30 days, and how code and tests grew",
        },
        Example {
            run: "fastgate analyze code --since 90d --until 7d --top 5",
            does: "The first five files and pairs from 90 days ago to a week ago",
        },
    ],
    failing: &[Example {
        run: "fastgate analyze code --since 0.7.0",
        does: "Exit 2: give a length or a local day instead of a release",
    }],
    related: &["analyze", "analyze time", "drift"],
    exit_codes: &[
        (0, "the checkout was read, even if no file changed"),
        (2, "a wrong period, count or config, or no Git checkout"),
        (3, "Git history or the kept runs could not be read"),
    ],
    schema: Some(include_str!(
        "../../../../../../schemas/commands/analyze-code.json"
    )),
    ..Doc::EMPTY
};

pub(super) fn command() -> Command {
    let when = |name: &'static str| Arg::new(name).long(name).value_name("WHEN");
    let since = when("since").help(format!("Count from {CALENDAR}"));
    let until = "Stop before then, including a named day in full [default: now]";
    Command::new("code")
        .about(
            "Show large files that change often, how the code grew and which files change together",
        )
        .long_about(
            "Rank code files by lines now times commits that changed them. Count tests separately \
             and leave out merges, generated files and vendored code. Show pairs in different \
             parts of the project that often change together. The ranking comes from this \
             checkout, so it takes no export or run filters. Without a fastgate config, it \
             reads the whole Git checkout and leaves waits unknown. The wait after an edit is the \
             middle time to a verdict, without queue time, for at least five runs that changed \
             only that part. It never changes a file.",
        )
        .arg(since.default_value("30d"))
        .arg(when("until").help(until))
        .arg(args::top_arg())
}

/// The live view needs all the pairs, including those below the cutoff for the printed list.
#[derive(Debug)]
pub(super) struct Told {
    pub period: (i64, i64),
    pub code: Code,
    pub waits: BTreeMap<String, u64>,
    project: String,
    configured: bool,
}

pub(super) fn read(m: &ArgMatches) -> Result<Told, Failure> {
    from_options(m, process_options()?.0)
}

pub(super) fn read_in(m: &ArgMatches, folder: &Path) -> Result<Told, Failure> {
    let options = LoadOptions::files_only(Find::Upward(folder.to_owned()));
    from_options(m, options)
}

fn from_options(m: &ArgMatches, options: LoadOptions) -> Result<Told, Failure> {
    let now = i64::try_from(now_ms().saturating_add(1)).unwrap_or(i64::MAX);
    let since = m.get_one::<String>("since").expect("a default period");
    let until = m.get_one::<String>("until").map(String::as_str);
    let Period { since_ms, until_ms } = Period::calendar(now, since, until)?;
    let (repo, id) = checkout(&options)?;
    let code = fastgate_quality::read(&repo, fastgate_quality::Period { since_ms, until_ms })?;
    let period = (since_ms, until_ms);
    let (project, waits) = match &id {
        Some(id) => (
            id.to_string(),
            waits(&code, &repo.prefix, id.as_str(), period, options.home)?,
        ),
        None => {
            let name = repo.top.file_name().unwrap_or(repo.top.as_os_str());
            (name.to_string_lossy().into_owned(), BTreeMap::new())
        }
    };
    Ok(Told {
        period,
        code,
        waits,
        project,
        configured: id.is_some(),
    })
}

fn checkout(options: &LoadOptions) -> Result<(Repo, Option<ProjectId>), Failure> {
    match load(options) {
        Ok(loaded) => {
            let repo = Repo::open(&loaded.root)?;
            let id = crate::runview::project_id_with(&loaded, || Ok(repo.common_dir()?))?;
            Ok((repo, Some(id)))
        }
        Err(faults) => {
            if let (Find::Upward(start), [fault]) = (&options.find, faults.as_slice())
                && fault.code.id == NOT_FOUND.id
            {
                let mut repo = Repo::open(start)?;
                // Git already gave the checkout root. Drop the subfolder restriction.
                repo.prefix.clear();
                return Ok((repo, None));
            }
            Err(Failure(faults))
        }
    }
}

fn waits(
    code: &Code,
    prefix: &str,
    project: &str,
    period: (i64, i64),
    home: Option<PathBuf>,
) -> Result<BTreeMap<String, u64>, Failure> {
    if code.places.is_empty() {
        return Ok(BTreeMap::new());
    }
    let home = match home {
        Some(home) => home,
        None => fastgate_store::locate()?.path,
    };
    let Some(reader) = timings::open_reader_at(&home)? else {
        return Ok(BTreeMap::new());
    };
    let edits = commands::edits_in(&reader, project, period)?;
    // Saved paths start at the checkout root, which may hold more than one project.
    Ok(fastgate_analyze::edit_waits(edits, |name| {
        let path = slashes_cow(Path::new(name))?;
        Some(code.part_of(path.strip_prefix(prefix)?))
    }))
}

pub(super) fn run(m: &ArgMatches) -> Result<Outcome, Failure> {
    Ok(answer(&read(m)?, args::top(m)))
}

#[derive(Serialize)]
struct Total<'a> {
    #[serde(flatten)]
    amount: &'a Amount,
    grew: i64,
    last_week: i64,
}

#[derive(Serialize)]
struct Row<'a> {
    #[serde(flatten)]
    place: &'a Place,
    grew: Option<i64>,
    wait_ms: Option<u64>,
}

fn listed(told: &Told, top: usize) -> Vec<Row<'_>> {
    told.code
        .places
        .iter()
        .take(top)
        .map(|place| Row {
            place,
            grew: place.grew(),
            wait_ms: told.waits.get(&place.part).copied(),
        })
        .collect()
}

fn answer(told: &Told, top: usize) -> Outcome {
    let code = &told.code;
    let (since_ms, until_ms) = told.period;
    let held = code.held(top);
    let places = listed(told, top);
    let pairs = &code.pairs[..top.min(code.pairs.len())];
    let [source, tests] = [&code.code, &code.tests].map(|amount| Total {
        amount,
        grew: amount.grew(),
        last_week: amount.last_week(),
    });
    let mut page = heading(told);
    totals(&mut page, &source, &tests);
    if places.is_empty() {
        page.part("No readable code file changed in this period.");
    } else {
        ranking(&mut page, &places, held.lines, held.changes);
        together(&mut page, pairs);
        page.part(
            "Start with the first file, split off what changes most and check again in a week.",
        );
    }
    Outcome::new()
        .text(page.into_text())
        .field("project", &told.project)
        .field("period", Period { since_ms, until_ms })
        .field("commits", code.commits)
        .field("history_since_ms", code.history_since_ms)
        .field("unread", &code.unread)
        .field("code", source)
        .field("tests", tests)
        .field("line_share", held.lines)
        .field("change_share", held.changes)
        .field("places", places)
        .field("pairs", pairs)
}

fn heading(told: &Told) -> Page {
    let mut page = Page::default();
    let (from, to) = told.period;
    let commits = count(told.code.commits, "commit");
    page.line(format!(
        "Code of {}   {} to {}   {commits}",
        tail(&told.project, 24),
        moment(from),
        moment(to),
    ));
    if let Some(start) = told.code.history_since_ms.map(moment) {
        page.line(format!("Shallow clone. History starts at {start}."));
    }
    if !told.configured {
        page.line("Edit waits need recorded fastgate runs. Start with `fastgate init`.");
    }
    if told.code.commits < 10 {
        let days = (to - from) / 86_400_000;
        let longer = 90.max(days * 2);
        page.line(format!(
            "Fewer than 10 commits. Try fastgate analyze code --since {longer}d."
        ));
    }
    let unread = &told.code.unread;
    if !unread.is_empty() {
        page.line("Growth leaves out changes that could not be counted in these files.");
        for path in unread.iter().take(3) {
            page.line(format!("  {}", tail(path, 98)));
        }
        if unread.len() > 3 {
            page.line(format!("  and {} more, see --json", unread.len() - 3));
        }
    }
    page
}

fn totals(page: &mut Page, code: &Total<'_>, tests: &Total<'_>) {
    let row = |kind: &str, total: &Total<'_>| {
        vec![
            kind.to_owned(),
            total.amount.files.to_string(),
            total.amount.lines.to_string(),
            format!("{:+}", total.last_week),
            format!("{:+}", total.grew),
        ]
    };
    let columns = [
        Column::Words(""),
        Column::Number("files"),
        Column::Number("lines"),
        Column::Number("last 7 days"),
        Column::Number("period"),
    ];
    let rows = [row("code", code), row("tests", tests)];
    page.table("Lines now and net growth", &columns, &rows);
}

fn ranking(page: &mut Page, places: &[Row<'_>], lines: f64, changes: f64) {
    let title = format!(
        "Hard to change   {}   {:.1}% of the code and {:.1}% of its changes",
        count(places.len(), "file"),
        lines * 100.0,
        changes * 100.0,
    );
    page.part(title);
    page.line("     lines  changed        grew  an edit waits  file");
    for row in places {
        let place = row.place;
        let prefix = format!(
            "  {:>8}  {:>7}  {:>10}  {:>13}  ",
            place.lines,
            place.changes,
            maybe(row.grew, |lines| format!("{lines:+}")),
            maybe(row.wait_ms, duration),
        );
        page.line(format!("{prefix}{}", tail(&place.path, 100 - prefix.len())));
    }
}

fn together(page: &mut Page, pairs: &[Pair]) {
    if pairs.is_empty() {
        return;
    }
    page.part("Far apart, but changed together");
    for pair in pairs {
        let prefix = format!("  {} of {} times  ", pair.together, pair.of());
        let room = (100 - prefix.len() - "  and  ".len()) / 2;
        let [left, right] = pair.paths.each_ref().map(|path| tail(path, room));
        page.line(format!("{prefix}{left}  and  {right}"));
    }
}

/// Keep the file name. A UTF-8 byte budget also covers wide terminal characters.
fn tail(path: &str, room: usize) -> String {
    let path = path.escape_debug().to_string();
    if path.len() <= room {
        return path;
    }
    let from = path.ceil_char_boundary(path.len() - room + 1);
    format!("…{}", &path[from..])
}
