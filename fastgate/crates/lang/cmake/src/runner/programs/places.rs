//! Where a path lies, named alike in every worktree: `<build>/…` in the build folder,
//! `<checkout>/…` in the checkout, also through the build's link to it, and its own whole path
//! outside both. A path that is there is named by where it really lies, links followed, so `..`
//! cannot climb out unseen. A path that is not there is named as written, and one with `.` or `..`
//! in it cannot be named with certainty.

use crate::sharing::paths::LINK;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

const BUILD: &str = "<build>";
const CHECKOUT: &str = "<checkout>";

/// A path's name, and whether it lies in the build folder or the checkout.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Spot {
    Inside(String),
    Outside(String),
}

impl Spot {
    pub(super) fn name(self) -> String {
        match self {
            Spot::Inside(name) | Spot::Outside(name) => name,
        }
    }
}

pub(super) struct Places {
    /// The build folder and the checkout as they really lie.
    real: [(PathBuf, &'static str); 2],
    /// The build folder, its link to the checkout and the checkout, as a run names them.
    written: [(PathBuf, &'static str); 3],
}

impl Places {
    pub(super) fn new(build: &Path, root: &Path) -> Result<Self, String> {
        let real = |path: &Path| {
            std::fs::canonicalize(path).map_err(|why| format!("{}: {why}", path.display()))
        };
        Ok(Self {
            real: [(real(build)?, BUILD), (real(root)?, CHECKOUT)],
            written: [
                (build.to_owned(), BUILD),
                (build.with_file_name(LINK), CHECKOUT),
                (root.to_owned(), CHECKOUT),
            ],
        })
    }

    /// The name of `path`, or why it cannot be named with certainty.
    pub(super) fn name(&self, path: &Path) -> Result<Spot, String> {
        match std::fs::canonicalize(path) {
            Ok(real) => named(&real, &self.real),
            Err(why) if why.kind() == ErrorKind::NotFound => {
                let unsure = path
                    .components()
                    .any(|part| matches!(part, Component::CurDir | Component::ParentDir));
                match unsure {
                    true => Err(format!(
                        "{} is not there and climbs with `..`",
                        path.display()
                    )),
                    false => named(path, &self.written),
                }
            }
            Err(why) => Err(format!("{}: {why}", path.display())),
        }
    }
}

fn named(path: &Path, places: &[(PathBuf, &'static str)]) -> Result<Spot, String> {
    let text = |path: &Path| {
        let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
        parts
            .map(|parts| parts.join("/"))
            .ok_or_else(|| format!("{} is not text", path.display()))
    };
    for (place, word) in places {
        if let Ok(rest) = path.strip_prefix(place) {
            return Ok(Spot::Inside(format!("{word}/{}", text(rest)?)));
        }
    }
    let whole = path.to_str().map(|name| Spot::Outside(name.to_owned()));
    whole.ok_or_else(|| format!("{} is not text", path.display()))
}
