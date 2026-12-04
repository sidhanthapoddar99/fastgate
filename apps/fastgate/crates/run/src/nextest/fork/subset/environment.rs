//! The current case environments of the certified native producer.

use super::super::{collector::case_environment, native::Setup, results::case_id};
use crate::CaseId;
use nextest_runner::list::TestList;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::Instant;

pub(in crate::nextest::fork) struct Environments {
    pub(in crate::nextest::fork) cases: BTreeMap<CaseId, [u8; 32]>,
    pub(super) groups: BTreeMap<String, [u8; 32]>,
    pub(super) runtime_policy: Option<[u8; 32]>,
}

impl Environments {
    pub(in crate::nextest::fork) fn predict(
        setup: &Setup<'_>,
        tests: &TestList<'_>,
        lease: Option<&str>,
        until: Instant,
    ) -> Option<Self> {
        let mut cases = BTreeMap::new();
        let mut groups = BTreeMap::<String, Option<Sha256>>::new();
        for test in tests
            .iter_tests()
            .filter(|test| test.test_info.filter_match.is_match())
        {
            if Instant::now() >= until {
                return None;
            }
            let group = groups
                .entry(test.suite_info.binary_id.to_string())
                .or_insert_with(|| Some(Sha256::new()));
            let Some(facts) = case_environment::predict(setup, tests, &test, lease) else {
                *group = None;
                continue;
            };
            let id = case_id(test.id());
            if cases.insert(id.clone(), facts).is_some() {
                return None;
            }
            if let Some(hash) = group {
                hash.update((id.0.len() as u64).to_le_bytes());
                hash.update(id.0.as_bytes());
                hash.update(facts);
            }
        }
        let groups = groups
            .into_iter()
            .filter_map(|(name, hash)| Some((name, hash?.finalize().into())))
            .collect();
        Some(Self {
            cases,
            groups,
            runtime_policy: setup.runtime_policy,
        })
    }
}
