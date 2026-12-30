//! Only a short count needs a second process. Keep the first findings even if a later
//! answer cannot explain the missing bytes.

use crate::answer::{self, Output};
use crate::change::{self, Change, Names};
use crate::coverage::{self, Sizes};
use crate::{Base, Report, Secrets, Unknown, tool};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const CONTROL: &str = "../control.txt";

pub(super) fn check(
    root: &Path,
    rules: &Secrets,
    base: Base<'_>,
    path: &OsStr,
    limit: Duration,
    report: &mut Report,
) -> Result<(), Unknown> {
    let mut check = Check {
        cmd: tool::program(root, path)?,
        change: Change::open(root, base, report)?,
        deadline: Instant::now() + limit,
        rules,
        report,
    };
    let (mut first, sizes) = check.look(None)?;
    let proof = check.verify(&mut first, &sizes);
    answer::read(first, &mut check.change, rules, check.report)?;
    if let Err(unknown) = proof {
        check.report.also(unknown);
    }
    Ok(())
}

struct Check<'a> {
    cmd: Command,
    change: Change,
    deadline: Instant,
    rules: &'a Secrets,
    report: &'a mut Report,
}

impl Check<'_> {
    fn look(&mut self, only: Option<&Names>) -> Result<(Output, Sizes), Unknown> {
        let (bytes, sizes) = tool::scan(&mut self.cmd, self.deadline, |out| {
            self.change
                .write(self.deadline, out, self.rules, self.report, only)
        })?;
        Ok((answer::parse(&bytes)?, sizes))
    }

    fn verify(&mut self, first: &mut Output, sizes: &Sizes) -> Result<(), Unknown> {
        let read = first.bytes();
        let sent = sizes.values().sum();
        if read == sent {
            return Ok(());
        }
        if read > sent {
            return Err(unexplained(read, sent));
        }
        let names = self.probe(sizes, read, sent)?;
        if names.is_empty() {
            return Ok(());
        }
        let (second, again) = self.look(Some(&names))?;
        let read = second.bytes();
        first.append(second, &names, &self.change)?;
        // The checkout may have changed between looks.
        if names.keys().any(|path| sizes.get(path) != again.get(path)) {
            return Err(Unknown::git());
        }
        let sent = again.values().sum();
        if read > sent {
            return Err(unexplained(read, sent));
        }
        if read < sent {
            for path in names.keys() {
                let origin = self.change.origin(path, None).ok_or_else(Unknown::git)?;
                self.report.left_out.push(match origin.id {
                    Some(id) => format!("message of {id}"),
                    None => origin.path.to_owned(),
                });
            }
        }
        Ok(())
    }

    fn probe(&mut self, sizes: &Sizes, read: u64, sent: u64) -> Result<Names, Unknown> {
        let line = tool::sample()?;
        let (bytes, ()) = tool::scan(&mut self.cmd, self.deadline, |out| {
            change::samples(out, sizes, CONTROL, &line)
        })?;
        let probe = answer::parse(&bytes)?;
        let missing = coverage::missing(sizes, read, &probe.seen(&line), CONTROL)
            .ok_or_else(|| unexplained(read, sent))?;
        let mut names = Names::new();
        for path in missing {
            let origin = self.change.origin(path, None).ok_or_else(Unknown::git)?;
            if !origin.path.is_empty() && self.rules.excludes(origin.path) {
                continue;
            }
            let plain = format!("../left-out/{}.txt", names.len());
            names.insert(path.to_owned(), plain);
        }
        Ok(names)
    }
}

fn unexplained(read: u64, sent: u64) -> Unknown {
    let why = if read > sent {
        format!("Betterleaks counted {read} bytes, but fastgate sent {sent}.")
    } else {
        format!("Betterleaks read {read} of {sent} bytes and didn't say what it left out.")
    };
    Unknown {
        why,
        way_out: "Check the change in smaller parts and try again.".into(),
    }
}
