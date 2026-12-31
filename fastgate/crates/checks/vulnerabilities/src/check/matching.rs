//! Holds each version against the records that name it, and makes one finding of the records that
//! are about the same fault.

use super::Match;
use crate::language::Language;
use crate::list::{Detail, Kind, Table, Versions};
use crate::lockfile::{Lock, Package};
use crate::named::Meant;
use crate::version::{Version, Within, later, within};

/// Every finding about the packages of one lockfile.
pub(crate) fn matches(
    table: &Table,
    language: Language,
    lock: &Lock,
) -> Result<Vec<Match>, String> {
    let mut all = Vec::new();
    for package in &lock.packages {
        let mut hits = Vec::new();
        for name in language.names(&package.name) {
            for (detail, versions) in table.about(language, &name)? {
                hits.extend(hit(language, package, detail, &versions));
            }
        }
        for group in grouped(hits) {
            all.push(one_finding(table, language, package, group)?);
        }
    }
    Ok(all)
}

/// One advisory that is about a package's version, or may be.
struct Hit {
    detail: Detail,
    fixed: Option<String>,
    certain: bool,
}

fn hit(language: Language, package: &Package, detail: Detail, versions: &Versions) -> Option<Hit> {
    let meant = Meant::read(language, &package.version, package.named.given);
    let single = versions.single.iter().map(|listed| match package.wrote(listed) {
        true => Within::Yes(None),
        false => meant.is(language, listed),
    });
    let ranges = (versions.ranges.iter()).map(|range| meant.within(language, range));
    let (mut affected, mut certain) = (false, true);
    let mut fixes = Vec::new();
    for within in single.chain(ranges) {
        match within {
            Within::Yes(fixed) => {
                affected = true;
                fixes.extend(fixed);
            }
            Within::Unknown => certain = false,
            Within::No => {}
        }
    }
    if !affected && certain {
        return None;
    }
    // A version that ends one range may still be in another.
    let still = |fix: &String| {
        let fix = Version::read(language, fix);
        fix.is_none_or(|fix| {
            let mut each = versions.ranges.iter().map(|r| within(language, &fix, r));
            each.any(|within| within != Within::No)
        })
    };
    let fixed = (fixes.into_iter())
        .reduce(|a, b| later(language, a, b))
        .filter(|fix| affected && !still(fix));
    Some(Hit {
        detail,
        fixed,
        certain: affected,
    })
}

/// Puts the records that share an ID or another name together.
fn grouped(hits: Vec<Hit>) -> Vec<Vec<Hit>> {
    let mut groups: Vec<Vec<Hit>> = Vec::new();
    for hit in hits {
        let names = |detail: &Detail| -> Vec<String> {
            let aliases = detail.aliases.iter().cloned();
            std::iter::once(detail.id.clone()).chain(aliases).collect()
        };
        let own = names(&hit.detail);
        let shares = |group: &Vec<Hit>| {
            group
                .iter()
                .any(|other| names(&other.detail).iter().any(|name| own.contains(name)))
        };
        let (same, others): (Vec<_>, Vec<_>) = groups.into_iter().partition(shares);
        groups = others;
        groups.push(same.into_iter().flatten().chain([hit]).collect());
    }
    groups
}

fn one_finding(
    table: &Table,
    language: Language,
    package: &Package,
    group: Vec<Hit>,
) -> Result<Match, String> {
    let mut ids: Vec<String> = group.iter().map(|hit| hit.detail.id.clone()).collect();
    ids.sort();
    // One record can name both a repository and a folder in it.
    ids.dedup();
    let mut aliases: Vec<String> = (group.iter())
        .flat_map(|hit| hit.detail.aliases.iter().cloned())
        .filter(|alias| !ids.contains(alias))
        .collect();
    aliases.sort();
    aliases.dedup();
    let mut severity = group.iter().filter_map(|hit| hit.detail.severity).max();
    if severity.is_none() {
        for alias in &aliases {
            severity = severity.max(table.severity(language, alias)?);
        }
    }
    let kind = group.iter().map(|hit| hit.detail.kind).max();
    let title = group
        .iter()
        .map(|hit| &hit.detail.title)
        .find(|title| !title.is_empty());
    Ok(Match {
        package: package.name.clone(),
        version: package.version.clone(),
        kind: kind.unwrap_or(Kind::Vulnerability),
        severity,
        title: title.cloned().unwrap_or_default(),
        certain: group.iter().any(|hit| hit.certain),
        development: package.development,
        by: package.by.clone(),
        fixed: (group.into_iter().filter_map(|hit| hit.fixed))
            .reduce(|a, b| later(language, a, b))
            .map(|fixed| language.spelled(fixed, &package.version)),
        named: package.named.clone(),
        ids: ids.into_iter().chain(aliases).collect(),
    })
}
