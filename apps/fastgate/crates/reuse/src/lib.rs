//! The one reuse protocol that every unit kind follows: a test target, a lint or typecheck unit,
//! a version probe and an opted-in hook.
//!
//! A hit reads the checkout's seal, takes the candidate question trees, checks them against the
//! live tree so that every answer holds at one instant, folds the answers into X, builds K and
//! looks the pass up, with no write. A miss runs the attempt lifecycle: a pending begin before the
//! run, then a credited publication or a refusal, then the end mark, and a new seal only after a
//! run. Whether to sample a hit stays with the caller.

// Each dependency the crate declares but no code calls yet is held here, so Cargo's
// unused-dependency lint stays quiet. Remove a line once code uses the crate.
use fastgate_answer as _;
use fastgate_diag as _;
use fastgate_home as _;
use fastgate_passes as _;
use fastgate_segment as _;
use fastgate_tree as _;
use fastgate_walk as _;

#[cfg(test)]
mod tests {
    use fastgate_home::{CaseKeys, Home, Located, Source};
    use std::path::Path;

    /// The key that signs a pass is the home's own, and a fault reading it is the home's error,
    /// which this crate passes on as its own.
    fn keys(home: &Path) -> fastgate_diag::Result<CaseKeys> {
        Home::open(&Located {
            path: home.to_path_buf(),
            source: Source::Variable,
        })?
        .case_keys()
    }

    #[test]
    fn a_pass_signed_in_one_home_is_never_valid_in_another() {
        let place = tempfile::tempdir().expect("place");
        let (one, other) = (place.path().join("one"), place.path().join("other"));
        let digest = [7; 32];
        let first = keys(&one).expect("case key").for_result(&digest);
        assert_eq!(keys(&one).expect("case key").for_result(&digest), first);
        assert_ne!(keys(&other).expect("case key").for_result(&digest), first);
    }
}
