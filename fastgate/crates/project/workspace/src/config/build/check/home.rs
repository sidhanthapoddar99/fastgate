//! The settings of this computer: each section's keys and types, then the values with a fixed form.
//! The keys beside the sections are checked where the file is read.

use super::{check_duration, check_table};
use crate::config::build::amount;
use crate::config::de::{Sink, Sourced, read};
use crate::config::keys::global::{
    CACHE_DAYS, HISTORY_DAYS, LISTED_RUNS, OLD_BUILDS_AFTER_DAYS, OLD_BUILDS_KEEP, RamSection,
    Reserve, RetentionSection,
};
use crate::config::keys::project::LogSection;
use crate::config::keys::resource::{Limits, memory};
use crate::config::keys::vulnerabilities::{GlobalVulnerabilitiesSection, REFRESH_DAYS};
use crate::config::tree::{Node, Value, join_key};
use fastgate_base::amount::Unit;
use fastgate_diag::{Diagnostic, codes};
use std::ops::RangeInclusive;

type Check = fn(&Node, &mut Vec<Diagnostic>);

/// Every fault in the sections of the computer's settings, or in a reserve that a flag sets.
pub fn global_layer(tree: &Node) -> Vec<Diagnostic> {
    let sink = Sink::default();
    check_table::<LogSection>(tree, "log", &sink);
    check_table::<RamSection>(tree, "ram", &sink);
    check_table::<Reserve>(tree, "reserve", &sink);
    check_table::<RetentionSection>(tree, "retention", &sink);
    check_table::<GlobalVulnerabilitiesSection>(tree, "vulnerabilities", &sink);
    check_table::<Limits>(tree, "resources", &sink);
    let mut faults = sink.into_diagnostics();
    let sections: [(&str, Check); 5] = [
        ("ram", ram),
        ("reserve", reserve),
        ("retention", retention),
        ("vulnerabilities", vulnerabilities),
        ("resources", resources),
    ];
    for (name, check) in sections {
        if let Some(node) = tree.at(&[name]) {
            check(node, &mut faults);
        }
    }
    faults
}

fn reserve(node: &Node, faults: &mut Vec<Diagnostic>) {
    let forms = [
        ("cpu", Unit::Threads),
        ("memory", Unit::Memory),
        ("memory-floor", Unit::Memory),
        ("disk-floor", Unit::Memory),
    ];
    amounts(node, "reserve", &forms, faults);
    check_duration(node, "reserve", "starve-after", faults);
}

fn ram(node: &Node, faults: &mut Vec<Diagnostic>) {
    amounts(node, "ram", &[("budget", Unit::Memory)], faults);
    if node.at(&["empty-after"]).and_then(Node::text) != Some("never") {
        check_duration(node, "ram", "empty-after", faults);
    }
}

fn vulnerabilities(node: &Node, faults: &mut Vec<Diagnostic>) {
    let each = [("refresh-days", REFRESH_DAYS)];
    ranges(node, "vulnerabilities", &each, faults);
}

fn resources(node: &Node, faults: &mut Vec<Diagnostic>) {
    let quiet = Sink::default();
    if let Some(value) = node.at(&["container-memory"])
        && let Some(size) = read::<Sourced<String>>(value, "resources.container-memory", &quiet)
        && memory(&size.value).is_none()
    {
        faults.push(size.diagnostic(
            &codes::config::BAD_VALUE,
            "use a positive size such as 1GiB for container-memory",
        ));
    }
}

/// The form of each amount in a section. A value of the wrong type was reported already.
fn amounts(node: &Node, section: &str, forms: &[(&str, Unit)], faults: &mut Vec<Diagnostic>) {
    for (name, unit) in forms {
        if let Some(value) = node.at(&[name])
            && let Some(text) = value.text()
        {
            let key = join_key(section, name);
            faults.extend(amount::fault(text, *unit, &value.source, &key));
        }
    }
}

/// The days, the numbers of the cleanup of old Rust builds and the listed runs are in their ranges.
fn retention(node: &Node, faults: &mut Vec<Diagnostic>) {
    let each = [
        ("history-days", HISTORY_DAYS),
        ("old-builds-after-days", OLD_BUILDS_AFTER_DAYS),
        ("old-builds-keep", OLD_BUILDS_KEEP),
        ("listed-runs", LISTED_RUNS),
    ];
    ranges(node, "retention", &each, faults);
    let mut too_long = Vec::new();
    let days = [("cache-days", CACHE_DAYS)];
    ranges(node, "retention", &days, &mut too_long);
    let why = "a stored pass answers for 30 days at most, and the failure that ended it is forgotten \
               a day later, so one that is kept for longer could answer again";
    faults.extend(too_long.into_iter().map(|fault| fault.note(why)));
}

/// Each number of a section is in its range. A value of the wrong type was reported already.
fn ranges(
    node: &Node,
    section: &str,
    each: &[(&str, RangeInclusive<u32>)],
    faults: &mut Vec<Diagnostic>,
) {
    for (name, range) in each {
        if let Some(value) = node.at(&[name])
            && let Value::Integer(n) = value.value
            && !u32::try_from(n).is_ok_and(|n| range.contains(&n))
        {
            let (low, high) = (range.start(), range.end());
            faults.push(value.source.place(
                Diagnostic::error(
                    &codes::config::BAD_VALUE,
                    format!("{n} is out of range; use {low} to {high}"),
                ),
                &join_key(section, name),
            ));
        }
    }
}
