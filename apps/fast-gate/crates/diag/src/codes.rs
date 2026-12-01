//! The code registry. Each area owns one file and one range of four-digit codes, so two areas never
//! edit the same file: cli `FG1xxx`, config `FG2xxx`, git `FG3xxx`, select `FG4xxx`, home `FG5xxx`,
//! run `FG6xxx`, db `FG7xxx`, queue `FG8xxx`, lint `FG9xxx`.
//! A code is never reused or renumbered once it ships, because agents and scripts match on it.

pub mod cli;
pub mod config;
pub mod db;
pub mod git;
pub mod home;
pub mod lint;
pub mod queue;
pub mod run;
pub mod select;

use crate::Code;

/// Every registered code, in id order.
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

/// The registered code with this id.
pub fn find(id: &str) -> Option<&'static Code> {
    all().into_iter().find(|c| c.id.eq_ignore_ascii_case(id))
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
}
