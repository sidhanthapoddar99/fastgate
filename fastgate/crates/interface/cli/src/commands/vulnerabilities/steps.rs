//! What to do about the open findings, in the order the report gives them.

use super::text::{count, stands_for};
use fastgate_vulnerabilities::{Act, Step};
use std::fmt::Write as _;

/// Only the findings an update ends count towards the line of a run or a gate.
pub(super) fn updates(out: &mut String, steps: &[Step]) {
    let n: usize = steps
        .iter()
        .filter(|step| step.act == Act::Update)
        .map(|step| step.findings)
        .sum();
    if n > 0 {
        let verb = if n == 1 { "ends" } else { "end" };
        let _ = write!(out, "; {n} {verb} with an update");
    }
}

pub(super) fn list(out: &mut String, steps: &[Step]) {
    out.push_str("\nWhat to do, the most urgent first:\n\n");
    let mut update = false;
    for (index, step) in steps.iter().enumerate() {
        update |= step.act == Act::Update;
        let lockfile = step.lockfile.escape_debug();
        let _ = write!(out, "{}. {} in {lockfile}: ", index + 1, action(step));
        impact(out, step);
        details(out, step);
    }
    if update {
        out.push_str(
            "\nAnother package's range can hold one back, so check again after the update.\n",
        );
    }
}

fn action(step: &Step) -> String {
    let first = &step.packages[0];
    let package = first.package.escape_debug();
    let version = first.version.escape_debug();
    match step.act {
        Act::Update => format!("Update {}", count(step.packages.len(), "package")),
        Act::Raise => match &step.parent {
            Some(parent) => format!("Raise {}", parent.escape_debug()),
            None => format!("Raise the package that asks for {package}"),
        },
        Act::Remove => format!("Remove {package} {version}"),
        Act::Wait => format!("No fix yet for {package} {version}"),
    }
}

fn impact(out: &mut String, step: &Step) {
    if step.act != Act::Wait {
        out.push_str("ends ");
    }
    let n = step.findings;
    out.push_str(&count(n, "finding"));
    if let Some(severity) = step.severity {
        let worst = if n == 1 { "" } else { "the worst " };
        let _ = write!(out, ", {worst}{severity}");
    } else {
        out.push_str(" of unknown severity");
    }
    if step.red {
        out.push_str(", red");
    }
    if step.development {
        out.push_str(", only for development");
    }
    out.push('\n');
}

fn details(out: &mut String, step: &Step) {
    match (step.act, &step.command) {
        (Act::Remove, _) => out.push_str(
            "     it was published to do harm. Remove it, and treat every key this computer had \
             as known to others\n",
        ),
        (Act::Wait, _) => {
            out.push_str("     accept it with a reason and a day, or use another package\n");
        }
        (Act::Update, Some(command)) => {
            out.push_str("     ");
            if let Some((folder, _)) = step.lockfile.rsplit_once('/') {
                let _ = write!(out, "in {}: ", folder.escape_debug());
            }
            let _ = writeln!(out, "{command}");
        }
        (Act::Update, None) | (Act::Raise, _) => versions(out, step),
    }
}

fn versions(out: &mut String, step: &Step) {
    for item in &step.packages {
        let package = item.package.escape_debug();
        let version = stands_for(&item.version, item.named.stands_for(&item.version));
        let _ = write!(out, "     {package} {}", version.escape_debug());
        let _ = match &item.to {
            Some(to) if step.act == Act::Raise => {
                write!(out, " has to become {} or later", to.escape_debug())
            }
            Some(to) => write!(out, " → {}", to.escape_debug()),
            None => write!(out, ", target version unknown"),
        };
        if let Some(lines) = item.named.place() {
            let _ = write!(out, ", {lines}");
        }
        out.push('\n');
    }
}
