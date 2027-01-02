//! The code registry. Each area owns one file and one range of four-digit codes, so two areas never
//! edit the same file: cli `FG1xxx`, config `FG2xxx`, git `FG3xxx`, select `FG4xxx`, home `FG5xxx`,
//! run `FG6xxx`, db `FG7xxx`, queue `FG8xxx`, lint `FG9xxx`.
//! A code is never reused or renumbered once it ships, because agents and scripts match on it. A
//! code nothing raises any more leaves its area, and its id moves to the retired list.

pub mod cli;
pub mod config;
pub mod db;
pub mod git;
pub mod home;
pub mod lint;
pub mod queue;
mod retired;
pub mod run;
pub mod select;

use crate::Code;

/// Where an agent finds the fix for a code beyond its `explain` page: the skill and its page.
pub const SKILL_PAGE: &str = "the fastgate skill, page \"Fix a run from its FG code\"";

/// Every code fastgate can raise, in id order. Retired codes are not in it.
pub fn all() -> Vec<&'static Code> {
    let mut all: Vec<&'static Code> = each().collect();
    all.sort_by_key(|c| c.id);
    all
}

fn each() -> impl Iterator<Item = &'static Code> {
    [
        cli::ALL,
        config::ALL,
        git::ALL,
        select::ALL,
        home::ALL,
        run::ALL,
        db::ALL,
        queue::ALL,
        lint::ALL,
    ]
    .into_iter()
    .flatten()
    .copied()
}

/// The code with this id. A retired one has none.
pub fn find(id: &str) -> Option<&'static Code> {
    each().find(|c| c.id.eq_ignore_ascii_case(id))
}

/// Whether an earlier fastgate raised a code with this id and none does any more.
pub fn is_retired(id: &str) -> bool {
    retired::ALL.iter().any(|old| old.eq_ignore_ascii_case(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn ids_are_unique_well_formed_and_in_their_range() {
        let ranges = [
            (cli::ALL, '1'),
            (config::ALL, '2'),
            (git::ALL, '3'),
            (select::ALL, '4'),
            (home::ALL, '5'),
            (run::ALL, '6'),
            (db::ALL, '7'),
            (queue::ALL, '8'),
            (lint::ALL, '9'),
        ];
        let mut seen = BTreeSet::new();
        for (codes, digit) in ranges {
            for code in codes {
                assert!(seen.insert(code.id), "duplicate code {}", code.id);
                let digits = code.id.strip_prefix("FG").expect("an id starts with FG");
                assert!(
                    digits.len() == 4 && digits.chars().all(|c| c.is_ascii_digit()),
                    "bad id {}",
                    code.id
                );
                assert!(
                    digits.starts_with(digit),
                    "{} is outside its area's range",
                    code.id
                );
                assert!(
                    !code.title.is_empty() && !code.explain.is_empty(),
                    "{} needs a title and a long form",
                    code.id
                );
            }
        }
    }

    #[test]
    fn a_retired_id_is_never_defined_again() {
        let live: BTreeSet<&str> = all().iter().map(|c| c.id).collect();
        let mut seen = BTreeSet::new();
        for id in retired::ALL.iter().copied() {
            assert!(seen.insert(id), "{id} is retired twice");
            assert!(
                !live.contains(id),
                "{id} is retired and must not be defined again"
            );
            assert!(is_retired(&id.to_lowercase()) && find(id).is_none(), "{id}");
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            [
                "FG1014", "FG2003", "FG2004", "FG2015", "FG2016", "FG2017", "FG2019", "FG2021",
                "FG2025", "FG2028", "FG2031", "FG2032", "FG2033", "FG2034", "FG2040", "FG2050",
                "FG2053", "FG2065", "FG2066", "FG2067", "FG3011", "FG3013", "FG4002", "FG4003",
                "FG4004", "FG4005", "FG4006", "FG4011", "FG4012", "FG4013", "FG4016", "FG4021",
                "FG6003", "FG6028", "FG6040", "FG6043", "FG6044", "FG6046", "FG6914", "FG6919",
                "FG7001", "FG7002", "FG7003", "FG7004", "FG7005", "FG7006", "FG7007", "FG7008",
                "FG7009", "FG7010", "FG7011", "FG7012", "FG7013", "FG7015", "FG7016", "FG7017",
                "FG7018", "FG7019", "FG7020", "FG7021", "FG7022", "FG7023", "FG8009", "FG8017",
                "FG8025", "FG8026", "FG8028", "FG8031", "FG8033", "FG9009", "FG9021"
            ]
        );
        assert!(!is_retired("FG1001") && !is_retired("FG0000"));
    }
}
