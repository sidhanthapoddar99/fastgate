//! The answers of this command as the live view shows them. The view asks with the words that a
//! person would type, so what it shows and what the command prints are one answer.

use super::change::compare::{self, Told as OneSide};
use super::findings::{Told as Findings, View};
use super::many::Many;
use super::source::{Kind, Source};
use super::{code, failures, machine, reuse, summed};
use crate::commands::export::Place;
use crate::frame::spec::Failure;
use clap::ArgMatches;
use fastgate_analytics::commands::{Command, projects, versions};
use fastgate_diag::{Diagnostic, codes::cli::USAGE};
use fastgate_tui::analysis::{Analyzed, Improved, Others, Period, Says, Side, Temporary, Worth};
use std::collections::BTreeMap;
use std::path::Path;

/// Read a selected checkout without changing the folder of the other threads.
pub(in crate::commands) fn code_in(words: &[String], folder: &Path) -> Result<Analyzed, Failure> {
    let parsed = parsed(words)?;
    let m = parsed
        .subcommand_matches("code")
        .ok_or_else(|| Diagnostic::error(&USAGE, "Code quality needs `fastgate analyze code`"))?;
    Ok(quality(code::read_in(m, folder)?))
}

fn quality(told: code::Told) -> Analyzed {
    let code::Told {
        period,
        code,
        waits,
        ..
    } = told;
    Analyzed {
        says: Says::Code {
            period,
            code,
            waits,
        },
        skipped: Vec::new(),
        others: Others::default(),
    }
}

/// What `fastgate analyze` says with these `words` after it.
pub(in crate::commands) fn answer(words: &[String]) -> Result<Analyzed, Failure> {
    let m = parsed(words)?;
    let (source, says) = match m.subcommand() {
        Some(("code", m)) => return Ok(quality(code::read(m)?)),
        None => {
            let (many, findings) = summed(&m, View::Summary)?;
            let says = Says::Summary {
                period: period(&many),
                read: many.read,
                summary: Box::new(many.found),
                worth: worth(findings),
            };
            (many.source, says)
        }
        Some(("compare", m)) => {
            let source = Source::open(m)?;
            let held = compare::held(&source, m)?;
            let says = Says::Compare {
                before: side(held.before),
                after: side(held.after),
                found: Box::new(held.found),
            };
            (source, says)
        }
        Some(("machine", m)) => {
            let Many {
                source,
                read,
                found,
                ..
            } = machine::read(m)?;
            (
                source,
                Says::Machine {
                    read,
                    machine: found,
                },
            )
        }
        Some(("reuse", m)) => {
            let Many {
                source,
                read,
                found,
                ..
            } = reuse::read(m)?;
            (source, Says::Reuse { read, reuse: found })
        }
        Some(("failures", m)) => {
            let Many {
                source,
                read,
                found,
                ..
            } = failures::read(m)?;
            (
                source,
                Says::Failures {
                    read,
                    failures: found,
                },
            )
        }
        Some((word, _)) => {
            let why = format!("the live view shows no `fastgate analyze {word}`");
            return Err(Diagnostic::error(&USAGE, why).into());
        }
    };
    Ok(Analyzed {
        says,
        others: Others {
            export: matches!(source.told.kind, Kind::Export).then(|| source.told.path.clone()),
            projects: source.ask(projects)?,
            versions: source.ask(versions)?,
            // A folder that cannot be read offers none, because a person can still type a path.
            exports: Place::downloads().map_or_else(|_| Vec::new(), |place| place.exports()),
        },
        skipped: source.told.skipped,
    })
}

/// Every finding about the runs that these `words` ask for, those runs, oldest first, and their
/// period.
pub(in crate::commands) fn every_finding(
    words: &[String],
) -> Result<(Improved, Vec<Command>, Period), Failure> {
    let (many, mut findings) = summed(&parsed(words)?, View::Improve)?;
    let period = period(&many);
    let improved = Improved {
        read: many.read,
        cost: many.found.cost,
        writes: std::mem::take(&mut findings.writes),
        rebuilds: std::mem::take(&mut findings.rebuilds),
        misses: std::mem::take(&mut findings.misses),
        ram: std::mem::take(&mut findings.ram),
        worth: worth(findings),
        wins: BTreeMap::new(),
    };
    Ok((improved, many.asked.runs, period))
}

pub(super) fn parsed(words: &[String]) -> Result<ArgMatches, Failure> {
    let words = std::iter::once("analyze").chain(words.iter().map(String::as_str));
    let parsed = super::command().try_get_matches_from(words);
    Ok(parsed.map_err(|why| Diagnostic::error(&USAGE, why.to_string()))?)
}

fn period<T>(many: &Many<T>) -> Period {
    (many.asked.period.since_ms, many.asked.period.until_ms)
}

fn side(side: OneSide) -> Side {
    Side {
        period: (side.period.since_ms, side.period.until_ms),
        fastgate: side.fastgate,
        read: side.read,
    }
}

fn worth(told: Findings) -> Worth {
    let rows = told.first.into_iter();
    Worth {
        first: rows.map(|row| (row.finding, row.next)).collect(),
        more: told.more,
        temporary: told.temporary.map(|left_out| Temporary {
            projects: left_out.projects,
            runs: left_out.runs,
            time_ms: left_out.time_ms,
        }),
    }
}
