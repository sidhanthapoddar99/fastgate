use fastgate_home::{CaseKeys, Home, ProjectId};
use fastgate_passes::{Domain, Signer, Store};
use std::sync::Arc;

/// The home's key in each of the tree store's three authentication domains.
pub struct TreeSigner(CaseKeys);

impl TreeSigner {
    pub fn new(keys: CaseKeys) -> Self {
        Self(keys)
    }
}

impl Signer for TreeSigner {
    fn sign(&self, domain: Domain, digest: &[u8; 32]) -> [u8; 32] {
        match domain {
            Domain::PassKey => self.0.for_tree_pass(digest),
            Domain::Record => self.0.for_tree_record(digest),
            Domain::Seal => self.0.for_tree_seal(digest),
        }
    }
}

/// Opens a tree store with its home's signer, initializing it for the first writer if needed.
pub fn open_store(home: &Home, project: &ProjectId) -> fastgate_diag::Result<Store> {
    Store::open(home, project, Arc::new(TreeSigner::new(home.case_keys()?)))
}

/// Opens an initialized tree store without creating either the store or its key.
pub fn open_existing_store(
    home: &Home,
    project: &ProjectId,
) -> fastgate_diag::Result<Option<Store>> {
    Store::open_existing(home, project, || {
        let keys = home.existing_case_keys()?.ok_or_else(|| {
            fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::home::HOME_IO,
                "the tree store's home key is missing",
            )
            .at(fastgate_diag::Location::file(home.root()))
        })?;
        Ok(Arc::new(TreeSigner::new(keys)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_home::{Located, Source};
    use fastgate_tree::{Digest, Recipe, pass_digest};
    use std::path::{Path, PathBuf};

    #[test]
    fn the_same_pass_has_one_key_per_home() {
        let runtime =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
        std::fs::create_dir_all(&runtime).unwrap();
        let fixture = tempfile::tempdir_in(runtime).unwrap();
        let project = ProjectId::explicit("signer-fixture").unwrap();
        let checkout = fixture.path();
        let one = open_store(&home(checkout.join("one").as_path()), &project).unwrap();
        let reopened = open_store(&home(checkout.join("one").as_path()), &project).unwrap();
        let two = open_store(&home(checkout.join("two").as_path()), &project).unwrap();
        let digest = pass_digest(&Recipe::new().weak(), &Digest::of(b"answers"));
        assert_eq!(one.strong_key(&digest), reopened.strong_key(&digest));
        assert_ne!(one.strong_key(&digest), two.strong_key(&digest));
    }

    fn home(path: &Path) -> Home {
        Home::open(&Located {
            path: path.to_owned(),
            source: Source::Variable,
        })
        .unwrap()
    }
}
