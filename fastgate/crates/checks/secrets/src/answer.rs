//! Keep matched text and its surroundings private. Even a parser error can quote the input.

use crate::change::{Change, Names, Origin};
use crate::{Accepted, Finding, Level, Report, Secrets, Sure, Unknown, Verdict, clean};
use fastgate_workspace::config::keys::secrets::valid_fingerprint;
use serde::{Deserialize, Deserializer};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
pub(super) struct Output {
    schema_version: String,
    scan: Scan,
    findings: Vec<Hit>,
}

#[derive(Deserialize)]
struct Scan {
    state: String,
    num_findings: usize,
    betterleaks_version: String,
    bytes_scanned: u64,
}

#[derive(Deserialize)]
struct Hit {
    rule_id: String,
    description: String,
    #[serde(default)]
    confidence: String,
    location: Location,
    #[serde(default)]
    attributes: Attributes,
    #[serde(rename = "match")]
    matched: Matched,
}

#[derive(Deserialize)]
struct Location {
    path: String,
    start_line: Option<u32>,
}

#[derive(Default, Deserialize)]
struct Attributes {
    #[serde(rename = "git.sha")]
    sha: Option<String>,
}

#[derive(Deserialize)]
struct Matched {
    #[serde(default)]
    value: String,
    #[serde(default)]
    context: String,
    #[serde(default, deserialize_with = "fingerprint")]
    fingerprint: Option<String>,
}

// A path-only rule has no fingerprint. A malformed one must never become a path-only finding.
fn fingerprint<'de, D: Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(input)?;
    if !valid_fingerprint(&value) {
        return Err(serde::de::Error::custom("invalid fingerprint"));
    }
    Ok(Some(value))
}

impl Hit {
    fn commit(&self) -> Option<&str> {
        self.attributes.sha.as_deref().filter(|id| !id.is_empty())
    }

    fn sure(&self) -> Sure {
        match self.confidence.as_str() {
            "high" => Sure::High,
            "medium" => Sure::Medium,
            _ => Sure::Low,
        }
    }
}

pub(super) fn verdict(report: &Report) -> Verdict {
    match report.level {
        Level::Fail if !report.findings.is_empty() => Verdict::Red,
        _ if report.unknown.is_some() => Verdict::Unknown,
        _ => Verdict::Passed,
    }
}

pub(super) fn parse(bytes: &[u8]) -> Result<Output, Unknown> {
    let output: Output = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if output.schema_version != "1"
        || output.scan.state != "complete"
        || output.scan.num_findings != output.findings.len()
        || output
            .findings
            .iter()
            .any(|hit| hit.location.start_line == Some(0) || hit.rule_id.is_empty())
    {
        return Err(invalid());
    }
    Ok(output)
}

impl Output {
    pub(super) fn bytes(&self) -> u64 {
        self.scan.bytes_scanned
    }

    pub(super) fn seen(&self, sample: &str) -> BTreeSet<&str> {
        self.findings
            .iter()
            .filter(|hit| hit.matched.value == sample)
            .map(|hit| hit.location.path.as_str())
            .collect()
    }

    pub(super) fn append(
        &mut self,
        mut next: Self,
        names: &Names,
        change: &Change,
    ) -> Result<(), Unknown> {
        if next.findings.is_empty() {
            return Ok(());
        }
        let paths: BTreeMap<_, _> = names.iter().map(|(path, plain)| (plain, path)).collect();
        for hit in &mut next.findings {
            let path = paths.get(&hit.location.path).copied().ok_or_else(invalid)?;
            change.origin(path, hit.commit()).ok_or_else(invalid)?;
            hit.location.path.clone_from(path);
        }
        self.findings.extend(next.findings);
        Ok(())
    }
}

pub(super) fn read(
    output: Output,
    change: &mut Change,
    rules: &Secrets,
    report: &mut Report,
) -> Result<(), Unknown> {
    report.tool = Some(clean(output.scan.betterleaks_version));
    let mut found = joined(&output.findings, change, rules, report)?;
    found.sort_by(|a, b| order(a).cmp(&order(b)));
    for finding in found {
        place(finding, rules, report);
    }
    Ok(())
}

fn invalid() -> Unknown {
    Unknown {
        why: "Betterleaks did not return a complete, readable report.".into(),
        way_out: "Use Betterleaks version 2.0.2 or newer and check the change again.".into(),
    }
}

fn joined(
    hits: &[Hit],
    change: &mut Change,
    rules: &Secrets,
    report: &mut Report,
) -> Result<Vec<Finding>, Unknown> {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let mut masked = BTreeMap::new();
    for hit in hits {
        let origin = change
            .origin(&hit.location.path, hit.commit())
            .ok_or_else(invalid)?;
        let fingerprint = &hit.matched.fingerprint;
        // Other findings on this file must show the same masked name, even path-only ones.
        let value = &hit.matched.value;
        if value.len() >= 16 && origin.path.contains(value) {
            let shown = masked
                .entry(origin.path)
                .or_insert_with(|| origin.path.to_owned());
            *shown = shown.replace(value, "…");
        }
        let key = (fingerprint, &hit.rule_id, origin.path);
        groups.entry(key).or_default().push((origin, hit));
    }
    mask_coverage(report, &masked);
    let mut found = Vec::with_capacity(groups.len());
    for ((_, _, path), group) in groups {
        if !path.is_empty() && rules.excludes(path) {
            report.excluded += 1;
            continue;
        }
        let shown = masked.get(path).map_or(path, String::as_str);
        found.push(one(change, &group, shown)?);
    }
    Ok(found)
}

// A file can be text in one commit and binary or too large in another.
fn mask_coverage(report: &mut Report, masked: &BTreeMap<&str, String>) {
    if masked.is_empty() {
        return;
    }
    for path in report
        .binary
        .iter_mut()
        .chain(&mut report.large)
        .chain(&mut report.left_out)
    {
        if let Some(shown) = masked.get(path.as_str()) {
            path.clone_from(shown);
        }
    }
}

fn one(
    change: &mut Change,
    group: &[(Origin<'_>, &Hit)],
    shown_path: &str,
) -> Result<Finding, Unknown> {
    // The first current line wins, otherwise use the first line in the oldest commit.
    let (origin, hit) = group
        .iter()
        .min_by_key(|(place, hit)| (place.order.map(Reverse), hit.location.start_line))
        .expect("a group has a finding");
    let oldest = group.iter().max_by_key(|(place, _)| place.order);
    let id = oldest.and_then(|(place, _)| place.id);
    let place = change.place(origin.path, id, origin.id.is_some())?;
    let sure = group.iter().map(|(_, hit)| hit.sure()).max();
    let mut finding = Finding {
        rule: clean(hit.rule_id.clone()),
        what: clean(hit.description.clone()),
        path: clean(shown_path.to_owned()),
        line: hit.location.start_line,
        sure: sure.unwrap_or(Sure::Low),
        fingerprint: hit.matched.fingerprint.clone(),
        place,
    };
    let whole = |hit: &Matched| crate::whole::possible(&hit.value, &hit.context);
    if finding.sure > Sure::Low && !group.iter().any(|(_, hit)| whole(&hit.matched)) {
        finding.sure = Sure::Low;
        finding.what.push_str(crate::NO_KEY);
    }
    Ok(finding)
}

fn order(finding: &Finding) -> impl Ord + '_ {
    (Reverse(finding.sure), &finding.path, finding.line)
}

fn place(finding: Finding, rules: &Secrets, report: &mut Report) {
    let accepts = |entry: &&fastgate_workspace::config::AcceptedSecret| {
        !entry.over && Some(&entry.fingerprint) == finding.fingerprint.as_ref()
    };
    match rules.accept.iter().find(accepts) {
        Some(entry) => report.accepted.push(Accepted {
            finding,
            reason: clean(entry.reason.clone()),
            until: entry.until.clone(),
        }),
        None if finding.sure < rules.sure => report.less_sure.push(finding),
        None => report.findings.push(finding),
    }
}
