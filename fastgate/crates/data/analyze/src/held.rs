//! The findings as entries of the project's list. Each has a key that stays the same from one look
//! to the next, so a person can say where it stands.

use crate::{CacheAmount, CacheBrief, MissAdvice, RamAdvice, RebuildAdvice, WriteAdvice};
use fastgate_analytics::insights::track::{FINDING, Held, Told, key_of};
use fastgate_diag::Cost;

/// The findings of one project.
#[derive(Clone, Copy, Default)]
pub struct OfOneProject<'a> {
    pub writes: &'a [WriteAdvice],
    pub rebuilds: &'a [RebuildAdvice],
    pub misses: &'a [MissAdvice],
    pub ram: &'a [RamAdvice],
}

impl OfOneProject<'_> {
    /// An entry for each of them.
    pub fn held(&self) -> Vec<Held> {
        let writes = WriteAdvice::briefs(self.writes).into_iter();
        let writes = writes.map(|(row, brief)| entry(row.key(), &row.target, brief));
        let rebuilds = self.rebuilds.iter();
        let rebuilds = rebuilds.map(|row| entry(row.key(), &row.package, row.brief()));
        let misses = MissAdvice::briefs(self.misses).into_iter();
        let misses = misses.map(|(row, brief)| entry(row.key(), row.cause_name(), brief));
        let ram = self.ram.iter();
        let ram = ram.map(|row| entry(row.key(), "RAM cache for Rust builds", row.brief()));
        writes.chain(rebuilds).chain(misses).chain(ram).collect()
    }
}

impl WriteAdvice {
    /// The key of its entry, one for a check whatever its runs ended in.
    pub fn key(&self) -> String {
        key_of(self.code, FINDING, &self.target, None)
    }
}

impl RebuildAdvice {
    /// The key of its entry, one for a package.
    pub fn key(&self) -> String {
        key_of(self.code, FINDING, &self.package, None)
    }
}

impl MissAdvice {
    /// The key of its entry, one for what changed, however many checks missed a pass by it.
    pub fn key(&self) -> String {
        let (_, input, first) = self.cause();
        let subject = [Some(input), first].into_iter().flatten();
        let subject = subject.collect::<Vec<_>>().join(":");
        key_of(self.code, FINDING, "", Some(&subject))
    }

    /// What changed, by the name a person knows it by.
    fn cause_name(&self) -> &str {
        self.first_name.as_deref().unwrap_or(&self.input)
    }
}

impl RamAdvice {
    /// The key of its entry, one for the project.
    pub fn key(&self) -> String {
        key_of(self.code, FINDING, "", None)
    }
}

fn entry(key: String, subject: &str, brief: CacheBrief) -> Held {
    let cost = match brief.amount {
        CacheAmount::Written(n) | CacheAmount::Output(n) => Cost::Bytes(n),
        CacheAmount::Check(n) => Cost::Ms(n),
    };
    // The title starts with the code, which the entry has on its own.
    let cause = brief.title.split_once("  ");
    let cause = cause.map_or(brief.title.as_str(), |(_, cause)| cause);
    Held {
        key,
        told: Some(Told {
            check: None,
            subject: subject.to_owned(),
            cost: Some(cost),
            cause: cause.to_owned(),
            next: brief.action,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn miss(target: &str, check_ms: u64) -> MissAdvice {
        MissAdvice {
            code: "FG6923",
            project: "p".into(),
            kind: "test".into(),
            target: target.into(),
            input: "environment".into(),
            first_name: Some("TOKEN".into()),
            misses: 3,
            check_ms,
            group_checks: 2,
            group_misses: 6,
            group_check_ms: 60_000,
            message: String::new(),
            next: Vec::new(),
        }
    }

    /// The check that missed the most is another one next week, and the entry is still the same.
    #[test]
    fn what_changed_is_one_entry_whichever_check_it_cost_the_most() {
        let keys = |rows: [MissAdvice; 2]| {
            let found = OfOneProject {
                misses: &rows,
                ..Default::default()
            };
            found
                .held()
                .into_iter()
                .map(|held| held.key)
                .collect::<Vec<_>>()
        };
        let one = keys([miss("api", 40_000), miss("web", 20_000)]);
        assert_eq!(one, ["FG6923:finding::environment:TOKEN"]);
        assert_eq!(keys([miss("web", 40_000), miss("api", 20_000)]), one);
    }

    #[test]
    fn an_entry_says_what_the_finding_says_without_its_code() {
        let rows = [miss("api", 40_000)];
        let found = OfOneProject {
            misses: &rows,
            ..Default::default()
        };
        let held = found.held().remove(0);
        let told = held.told.expect("it says something");
        assert_eq!(told.cost, Some(Cost::Ms(60_000)));
        assert!(told.cause.starts_with("TOKEN changed"), "{}", told.cause);
        assert!(told.next.contains("Check which shell"), "{}", told.next);
    }
}
