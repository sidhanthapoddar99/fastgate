//! Project a shared checkout index onto one target. The same membership check decides
//! its digest, which revisions to recheck and which compiled files need extra stamps.

use super::{Kept, Request, Whole, reads, refusal};
use crate::Unkeyable;
use crate::declared::{RunInputs, Scopes, explicit};
use crate::files::{Files, Kind, Opens};
use crate::input::InputStamp;
use crate::outputs::Outputs;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

impl RunInputs {
    /// Count the target's paths and transitive dependencies plus its reads and
    /// tool inputs. Return the regular files the run must watch for contradictions,
    /// relative to the Git checkout root, even for a project in a subdirectory. A file that Git
    /// would add and that `outputs` proves an output is neither counted nor watched.
    pub fn scope_to_boundary(
        &mut self,
        request: &Request<'_>,
        target: &str,
        outputs: &Outputs,
    ) -> Result<Vec<String>, Unkeyable> {
        let whole = self.whole.as_mut().ok_or_else(|| {
            refusal("a boundary requires a checkout inventory to check omitted reads")
        })?;
        if whole.opens.is_some() || request.targets.len() != 1 || !request.targets.contains(target)
        {
            return Err(refusal(
                "a boundary must describe exactly one unscoped test target",
            ));
        }
        let files = &whole.kept.files;
        let lane = Lane::new(request, target, files.root(), &self.stamps)?;
        // A tracked file is an input wherever it lies, so only one that Git would add is asked
        // about, and a tracked one never costs a look for a tag.
        let made =
            |name: &str, path: &Path| files.is_untracked(name) && outputs.untracked(path).is_some();
        let (kept, mut omitted) = lane.partition(files, &made)?;
        // A tool can stamp a Git-ignored path directly, even though the
        // ignored walk does not visit that file. Count its bytes once.
        for path in whole
            .uncovered()
            .iter()
            .filter(|path| !lane.stamped.contains(*path) && outputs.ignored(path).is_none())
        {
            let name = fastgate_base::path::slashes(path)
                .ok_or_else(|| refusal("a boundary path is not UTF-8"))?;
            omitted.push(name);
        }
        omitted.sort_unstable();
        omitted.dedup();
        whole.apply(kept);
        Ok(omitted)
    }
}

struct Lane {
    scope: Scopes,
    stamped: BTreeSet<PathBuf>,
}

impl Lane {
    fn new(
        request: &Request<'_>,
        target: &str,
        top: &Path,
        stamps: &[InputStamp],
    ) -> Result<Self, Unkeyable> {
        let root = fastgate_base::path::canonical(request.root)
            .map_err(|why| Unkeyable(format!("{}: {why}", request.root.display())))?;
        let prefix = root.strip_prefix(top).map_err(|_| {
            Unkeyable(format!(
                "project `{}` is outside the checkout",
                root.display()
            ))
        })?;
        let stamped = stamps.iter().filter_map(|stamp| {
            let file = stamp.path_from(&root);
            file.strip_prefix(top).ok().map(Path::to_owned)
        });
        Ok(Self {
            scope: Scopes::new(
                prefix,
                [target],
                request.project,
                &explicit::with_folders(&root, &reads(request)),
            )?,
            stamped: stamped.collect(),
        })
    }

    /// The listed files the key counts, and those it leaves out but watches. `made` says that a
    /// listed file is an output, which is neither.
    fn partition(
        &self,
        files: &Files,
        made: &dyn Fn(&str, &Path) -> bool,
    ) -> Result<(Vec<PathBuf>, Vec<String>), Unkeyable> {
        let mut refused = files.refused();
        let refused = refused.find(|(path, _)| path.to_str().is_none_or(|name| !made(name, path)));
        if let Some((path, why)) = refused {
            return Err(Unkeyable(format!(
                "cannot scope `{}`: {why}",
                path.display()
            )));
        }
        let mut kept = Vec::new();
        let mut omitted = Vec::new();
        for (name, kind) in files.listed_kinds() {
            let path = Path::new(name);
            if made(name, path) {
                continue;
            }
            match kind {
                Some(Kind::Absent) => {}
                // A file link already counts both its text and the file behind
                // it. For a folder, the destination needs its own inventory.
                Some(Kind::Link) if !self.scope.needs(path) => {}
                Some(Kind::Link) => {
                    if let Some(folder) = files.linked_folder(path)
                        && !self.scope.contains_folder(&folder)
                    {
                        return Err(Unkeyable(format!(
                            "folder link `{name}` leaves its boundary"
                        )));
                    }
                    kept.push(path.to_owned());
                }
                // A tool's exact stamp already counts this file. Do not also
                // count it in the lane just because a peer needed its bytes.
                None if fastgate_base::forbidden(path) => {}
                None | Some(Kind::File) if !self.scope.needs(path) => {
                    if !self.stamped.contains(path) {
                        omitted.push(name.to_owned());
                    }
                }
                None if self.stamped.contains(path) => {}
                None => return Err(Unkeyable(format!("missing boundary input `{name}`"))),
                _ => kept.push(path.to_owned()),
            }
        }
        Ok((kept, omitted))
    }
}

impl Whole {
    fn apply(&mut self, kept: Vec<PathBuf>) {
        let opens = Opens {
            within: Some(kept.into_iter().collect()),
            ..Opens::default()
        };
        let files = &self.kept.files;
        // A file outside this set contributes neither bytes nor a name. Use a
        // separate domain so even the first pass needs the new read checks.
        let mut hash = Sha256::new_with_prefix(b"fastgate-test-boundary-v1\0");
        hash.update(files.digest(&|path| opens.holds(path)));
        self.opens = Some((opens, hash.finalize().into()));
        self.kept = Kept::new(files, BTreeSet::new());
    }

    /// Files and folder roots omitted while walking Git's ignored entries, all
    /// relative to the checkout. Installed package records and built programs count.
    pub fn uncovered(&self) -> &[PathBuf] {
        &self.ignored.uncovered
    }
}
