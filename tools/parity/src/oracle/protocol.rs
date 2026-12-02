//! The oracle's declaration catalog, selected records and fixed status markers.

use super::{Answer, Output, Status, path_field};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug)]
pub(super) enum Failure {
    Invalid(String),
    Incomplete(String),
}

impl From<String> for Failure {
    fn from(reason: String) -> Self {
        Self::Invalid(reason)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(reason) | Self::Incomplete(reason) => f.write_str(reason),
        }
    }
}

pub(super) fn tests(
    output: &Output,
    case: usize,
    repo: bool,
) -> Result<(Answer, Vec<String>), Failure> {
    let (body, count) = terminal(&output.stdout, case)?;
    let status = status(&output.stderr, output.code, case)?;
    let (catalog, body) = test_catalog(body, case)?;
    let (selected, paths) = if repo {
        body.split_once('\0')
            .ok_or_else(|| malformed(case, "path boundary"))?
    } else {
        (body, "")
    };
    let answer = test_targets(&catalog, selected, status, case)?;
    let paths = path_records(paths, case)?;
    verify_count(count, answer.targets.len() + paths.len(), case)?;
    Ok((answer, paths))
}

pub(super) fn test_catalog(data: &str, case: usize) -> Result<(Vec<&str>, &str), String> {
    catalog(data, "targets", case, target_field)
}

pub(super) fn test_targets(
    catalog: &[&str],
    selected: &str,
    status: Status,
    case: usize,
) -> Result<Answer, String> {
    let targets = records(selected, case, |word| {
        catalog.contains(&word).then(|| word.to_owned())
    })?;
    if targets.is_empty() != matches!(status, Status::Docs | Status::Empty) {
        return Err(malformed(case, "status and target count"));
    }
    Ok(Answer { status, targets })
}

pub(super) fn checks(output: &Output, case: usize) -> Result<BTreeSet<String>, Failure> {
    let (body, count) = terminal(&output.stdout, case)?;
    status(&output.stderr, output.code, case)?;
    if output.code != Some(0) {
        return Err(native_exit(case, output.code).into());
    }
    let (catalog, body) = catalog(body, "units", case, check_unit)?;
    let units = records(body, case, |unit| {
        catalog.contains(&unit).then(|| unit.to_owned())
    })?;
    verify_count(count, units.len(), case)?;
    Ok(units)
}

fn terminal(body: &str, case: usize) -> Result<(&str, usize), Failure> {
    let invalid = || Failure::Incomplete(malformed(case, "completion receipt"));
    let (body, receipt) = body.rsplit_once('\0').ok_or_else(invalid)?;
    let count = receipt
        .strip_prefix("done ")
        .and_then(|count| count.strip_suffix('\n'))
        .filter(|count| count.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|count| count.parse().ok())
        .ok_or_else(invalid)?;
    Ok((body, count))
}

pub(super) fn verify_count(reported: usize, observed: usize, case: usize) -> Result<(), Failure> {
    if reported != observed {
        return Err(Failure::Incomplete(malformed(
            case,
            "completion record count",
        )));
    }
    Ok(())
}

fn catalog<'a>(
    data: &'a str,
    header: &str,
    case: usize,
    valid: impl Fn(&str) -> bool,
) -> Result<(Vec<&'a str>, &'a str), String> {
    let (head, body) = data
        .split_once("\0\0")
        .ok_or_else(|| malformed(case, "catalog boundary"))?;
    let (tag, declarations) = head
        .split_once('\0')
        .ok_or_else(|| malformed(case, "catalog header"))?;
    if tag != header {
        return Err(malformed(case, "catalog tag"));
    }
    let values: Vec<_> = declarations.split('\0').collect();
    let unknown = values.iter().filter(|field| !valid(field)).count();
    if unknown > 0 {
        return Err(unknown_fields(case, unknown, "catalog"));
    }
    if values.iter().collect::<BTreeSet<_>>().len() != values.len() {
        return Err(malformed(case, "duplicate declarations"));
    }
    Ok((values, body))
}

fn target_field(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

fn check_unit(unit: &str) -> bool {
    let parts: Vec<_> = unit.split(' ').collect();
    let [target, dir, kind, options @ ..] = parts.as_slice() else {
        return false;
    };
    target_field(target)
        && path_field(dir)
        && matches!(*kind, "py" | "rs" | "js" | "fmt")
        && options.iter().all(|word| {
            !word.contains(char::is_whitespace)
                && word.split_once('=').is_some_and(|(name, value)| {
                    matches!(name, "scope" | "cargo" | "only") && !value.is_empty()
                })
        })
}

fn records<T: Ord>(
    body: &str,
    case: usize,
    read: impl Fn(&str) -> Option<T>,
) -> Result<BTreeSet<T>, String> {
    if !body.is_empty() && !body.ends_with('\n') {
        return Err(malformed(case, "unterminated selection"));
    }
    let mut selected = BTreeSet::new();
    let mut unknown = 0;
    for field in body.split_terminator('\n') {
        match read(field) {
            Some(value) if !selected.contains(&value) => {
                selected.insert(value);
            }
            Some(_) => return Err(malformed(case, "duplicate selections")),
            None => unknown += 1,
        }
    }
    if unknown > 0 {
        return Err(unknown_fields(case, unknown, "selection"));
    }
    Ok(selected)
}

fn path_records(body: &str, case: usize) -> Result<Vec<String>, String> {
    if !body.is_empty() && !body.ends_with('\0') {
        return Err(malformed(case, "unterminated path"));
    }
    let fields: Vec<_> = body.split_terminator('\0').collect();
    let unknown = fields.iter().filter(|path| !path_field(path)).count();
    if unknown > 0 {
        return Err(unknown_fields(case, unknown, "repository paths"));
    }
    Ok(fields.into_iter().map(str::to_owned).collect())
}

pub(super) fn status(stderr: &str, code: Option<i32>, case: usize) -> Result<Status, String> {
    let mut status = Status::Selected;
    let mut unknown = 0;
    for line in stderr.lines() {
        let next = match line.split_once('\t') {
            Some(("die", text)) if text.starts_with("no Studio source differs") => Status::Empty,
            Some(("warn", text)) if text.contains(" has no owner rule") => Status::Unowned,
            Some(("warn", text)) if text.starts_with("the change reaches no suite") => {
                Status::NoReach
            }
            Some(("say", text)) if text.starts_with("  suites: none") => Status::Docs,
            Some(("say" | "step" | "warn" | "err" | "die", _)) => continue,
            _ => {
                unknown += 1;
                continue;
            }
        };
        if status != Status::Selected && status != next {
            return Err(malformed(case, "conflicting status markers"));
        }
        status = next;
    }
    if unknown > 0 {
        return Err(unknown_fields(case, unknown, "diagnostics"));
    }
    match (code, status) {
        (Some(1), Status::Empty) => Ok(status),
        (Some(0), status) if status != Status::Empty => Ok(status),
        _ => Err(native_exit(case, code)),
    }
}

fn malformed(case: usize, field: &str) -> String {
    format!("Studio oracle case {case} returned an invalid {field}")
}

fn unknown_fields(case: usize, count: usize, field: &str) -> String {
    format!("Studio oracle case {case} has {count} unknown field(s) in its {field}")
}

fn native_exit(case: usize, code: Option<i32>) -> String {
    format!("Studio oracle case {case} exited {code:?}")
}
