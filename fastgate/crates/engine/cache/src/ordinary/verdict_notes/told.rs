//! What a decision knows of a target that a later look at the runs asks for. It decides nothing.

use crate::input::InputStamp;
use crate::ordinary::{Results, VerdictKey, feed};
use fastgate_base::path;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

/// `None` is always "not known", as for a target that runs each time and so has no key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Told {
    /// One number for its command, tools, settings, variables and input files as they were when its
    /// run began, the same whatever is asked of it, however it is built and whatever became of
    /// earlier runs.
    pub work: Option<i64>,
    /// One number for the files that its result rests on and that the work does not hold: those its
    /// build read or made, and those its tests opened. They are the ones that a pass checks beside
    /// its key. Known only when those of the work stood still until the run ended.
    pub evidence: Option<i64>,
    /// What became of the pass of a green run.
    pub kept: Option<Result<(), String>>,
    /// Whether the run graph got the result, or why not. `None` where there is no graph.
    pub graph: Option<Result<(), String>>,
}

impl Results {
    /// The number of the work that `failed` is keyed by, the key that a failure is remembered
    /// under. That key names neither a filter nor a build, and no mark ever stands in it.
    pub fn work(&self, failed: &VerdictKey) -> i64 {
        let mut hash = Sha256::new();
        feed(&mut hash, b"work", failed.selector.as_bytes());
        self.number(hash)
    }

    /// The number of what a run in the checkout at `root` rests on beside its key, where `stamps`
    /// are those of its pass, as the run made them or as the pass holds them.
    pub fn evidence<'s>(
        &self,
        root: &Path,
        stamps: impl IntoIterator<Item = &'s InputStamp>,
    ) -> i64 {
        let real = path::canonical(root).ok();
        let roots = || [Some(root), real.as_deref()].into_iter().flatten();
        let stamps = stamps.into_iter().filter_map(|stamp| {
            let (path, kind) = stamp.key();
            let own = roots().find_map(|root| path.strip_prefix(root).ok());
            let path = own.unwrap_or(path);
            // The report of a run is a file of that run alone.
            kind.is_compiled()
                .then(|| (path, kind.name(), stamp.digest()))
        });
        let mut hash = Sha256::new();
        for (path, kind, digest) in stamps.collect::<BTreeSet<_>>() {
            feed(&mut hash, b"path", path.as_os_str().as_encoded_bytes());
            feed(&mut hash, b"kind", kind.as_bytes());
            feed(&mut hash, b"digest", digest);
        }
        self.number(hash)
    }

    /// `hash` in the 63 bits that a store holds as one number and a report shows. It is keyed,
    /// because it can stand for a file that nobody else should learn about.
    fn number(&self, hash: Sha256) -> i64 {
        let keyed = self.keys.for_result(&hash.finalize().into());
        let first = keyed.first_chunk().expect("a digest has eight bytes");
        i64::from_be_bytes(*first) & i64::MAX
    }
}

#[cfg(test)]
mod tests {
    use crate::input::{InputKind, InputStamp, declared_input};
    use crate::ordinary::tests::Fixture;
    use std::fs;
    use std::path::Path;
    use std::slice::from_ref;

    fn stamp(root: &Path, name: &str, text: &str) -> InputStamp {
        let path = root.join(name);
        fs::write(&path, text).unwrap();
        InputStamp::compiled_file(path).unwrap().0
    }

    /// A pass names the files of its checkout from the checkout's root, and a run names them whole.
    #[test]
    fn a_pass_and_the_runs_that_made_it_rest_on_the_same_files_in_every_checkout() {
        let Fixture { store, root, .. } = &Fixture::new();
        let other = crate::test_temp::tempdir();
        let (one, two) = (root.path(), other.path());
        let both = |root: &Path| [stamp(root, "a", "1"), stamp(root, "b", "2")];
        let made = store.evidence(one, &both(one));
        let named = both(one).map(|stamp| stamp.relative_to(one));
        assert_eq!(store.evidence(one, &named), made);
        assert_eq!(store.evidence(two, both(two).iter().rev()), made);
        let twice = both(one).into_iter().chain(both(one));
        assert_eq!(store.evidence(one, &twice.collect::<Vec<_>>()), made);
        assert!(made >= 0);
    }

    #[test]
    fn other_files_have_another_number_and_the_report_of_a_run_counts_for_none() {
        let Fixture { store, root, .. } = &Fixture::new();
        let root = root.path();
        let (a, b) = (stamp(root, "a", "1"), stamp(root, "b", "1"));
        let edited = stamp(root, "a", "2");
        let report = declared_input(root, root.join("a"), InputKind::NativeContent).unwrap();
        let of = |stamps: &[InputStamp]| store.evidence(root, stamps);
        let mut numbers = [
            of(&[]),
            of(from_ref(&a)),
            of(from_ref(&b)),
            of(&[edited]),
            of(&[a.clone(), b]),
        ];
        assert_eq!(of(&[a.clone(), report]), of(&[a]));
        numbers.sort_unstable();
        assert!(numbers.windows(2).all(|two| two[0] != two[1]));
    }
}
