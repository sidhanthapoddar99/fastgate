//! The code registry. Each area owns one file and one range of four-digit codes, so two areas never
//! edit the same file: cli `FG1xxx`, config `FG2xxx`, git `FG3xxx`, select `FG4xxx`, home `FG5xxx`,
//! run `FG6xxx`, db `FG7xxx`, queue `FG8xxx`, lint `FG9xxx`.
//! A code is never reused or renumbered once it ships, because agents and scripts match on it. A
//! code nothing raises any more moves to the retired list, which `find` still answers from.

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
    let mut all: Vec<&'static Code> = [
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
    .collect();
    all.sort_by_key(|c| c.id);
    all
}

/// The code with this id, live or retired.
pub fn find(id: &str) -> Option<&'static Code> {
    all()
        .into_iter()
        .chain(retired::all())
        .find(|c| c.id.eq_ignore_ascii_case(id))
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
        for code in retired::all() {
            assert!(seen.insert(code.id), "{} is retired twice", code.id);
            assert!(
                !live.contains(code.id),
                "{} is retired and must not be defined again",
                code.id
            );
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            [
                "FG1014", "FG2003", "FG2004", "FG2015", "FG2016", "FG2017", "FG2019", "FG2021",
                "FG2025", "FG2028", "FG2029", "FG2031", "FG2032", "FG2033", "FG2034", "FG2050",
                "FG2053", "FG2061", "FG2065", "FG2066", "FG2067", "FG4002", "FG4003", "FG4004",
                "FG4005", "FG4006", "FG4011", "FG4012", "FG4013", "FG4015", "FG4016", "FG4021",
                "FG6003", "FG6028", "FG6040", "FG6043", "FG6044", "FG8009", "FG8025", "FG8026",
                "FG8028", "FG8031", "FG8033", "FG9009", "FG9021"
            ]
        );
    }

    #[test]
    fn a_retired_code_is_found_and_says_it_is_retired() {
        const LEAD: &str = "Retired. fastgate no longer reports this code, and its id is never \
                            given to another problem. Before it retired it meant this:\n\n";
        for code in retired::all() {
            let found = find(&code.id.to_lowercase()).expect("a retired code is still found");
            assert_eq!(found.id, code.id);
            assert_eq!(found.explain, code.explain);
            let before = found
                .explain
                .strip_prefix(LEAD)
                .unwrap_or_else(|| panic!("{} does not say it is retired", code.id));
            assert!(!before.is_empty(), "{} needs its old meaning", code.id);
            assert!(!code.title.is_empty(), "{} needs its title", code.id);
        }
    }
}
