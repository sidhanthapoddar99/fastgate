//! What the program of a test says about a newer fastgate.

use crate::updates::{Errand, InPlace, Updates, UpgradeMove};

/// The version the story's program has, and the one that a look can find.
const HAVE: &str = "0.1.230";
const NEWER: &str = "0.1.231";

/// The answers to come. `None`: the program is still at it.
pub(crate) struct Answers {
    pub(crate) known: Updates,
    pub(crate) look: Option<Result<Updates, String>>,
    pub(crate) install: Option<Result<InPlace, String>>,
}

impl Default for Answers {
    /// Nothing newer is out.
    fn default() -> Self {
        Self {
            known: current(),
            look: Some(Ok(current())),
            install: Some(Ok(placed(1))),
        }
    }
}

impl Answers {
    pub(super) fn to(&self, errand: Errand) -> Option<UpgradeMove> {
        match errand {
            Errand::Read => Some(UpgradeMove::Told(self.known.clone())),
            Errand::Look => self.look.clone().map(UpgradeMove::Looked),
            Errand::Install => self.install.clone().map(UpgradeMove::Installed),
        }
    }
}

fn current() -> Updates {
    Updates {
        have: HAVE.to_owned(),
        ..Updates::default()
    }
}

/// That newer version, as the `file`th file that took the program's place.
pub(crate) fn placed(file: u64) -> InPlace {
    InPlace {
        have: HAVE.to_owned(),
        version: NEWER.to_owned(),
        file,
    }
}

/// A newer version is out.
pub(crate) fn newer() -> Updates {
    Updates {
        newer: Some(NEWER.to_owned()),
        ..current()
    }
}
