//! Project a shared checkout index onto one target. The same membership check decides
//! its digest, which revisions to recheck and which compiled files need extra stamps.

use super::{Kept, Request, Whole, reads, refusal};
use crate::Unkeyable;
use crate::declared::{Owned, RunInputs, Scopes, explicit};
use crate::files::{Files, Kind, Opens};
use crate::globs::GlobScope;
use crate::input::InputStamp;
use crate::outputs::Outputs;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

impl RunInputs {
    /// Keep the complete content and revision proof, including the files
    /// Git would add. Only a proven output may be omitted from those files.
    pub fn scope_to_checkout(
        &mut self,
        request: &Request<'_>,
        listing: &super::Listing<'_>,
        outputs: &Outputs,
    ) -> Result<(), Unkeyable> {
        let whole = &mut self.whole;
        if listing.files().is_scoped() {
            return Err(refusal("the computed program has only a partial inventory"));
        }
        let files = listing.files();
        let prefix = Path::new(&listing.place.repo.prefix);
        // A project exclusion may already have been overridden by reads when
        // choosing the initial inventory. Do not discard that file again here.
        let mut made = files
            .untracked()
            .iter()
            .map(Path::new)
            .filter(|path| {
                whole.kept.holds(path) && outputs.untracked(path).is_some() && files.lists(path)
            })
            .peekable();
        if made.peek().is_some() {
            let named = GlobScope::new(&reads(request))?;
            let mut without = whole.kept.without().clone();
            for path in made {
                if !path
                    .strip_prefix(prefix)
                    .is_ok_and(|own| named.includes(own))
                {
                    without.insert(path.to_owned());
                }
            }
            if without.len() != whole.kept.without().len() {
                whole.kept = Kept::new(files, without);
            }
        }
        let behind = whole.linked(&|_| true, prefix)?;
        self.include(behind);
        Ok(())
    }

    /// Count the target's paths and transitive dependencies plus its reads and
    /// tool inputs. A file that Git would add and that `outputs` proves an output is not counted.
    /// The files Git lists behind a link that the target reaches count too.
    pub fn scope_to_boundary(
        &mut self,
        request: &Request<'_>,
        target: &str,
        outputs: &Outputs,
    ) -> Result<(), Unkeyable> {
        self.scope_with_sources(request, target, outputs, &BTreeSet::new())
    }

    /// Keep literal sources alongside the boundary, even if a wider
    /// listing was needed to inspect them. Already counted files enter once.
    pub fn scope_with_sources(
        &mut self,
        request: &Request<'_>,
        target: &str,
        outputs: &Outputs,
        sources: &BTreeSet<PathBuf>,
    ) -> Result<(), Unkeyable> {
        let whole = &mut self.whole;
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
        let made = |name: &str, path: &Path| {
            files.is_untracked(name) && outputs.untracked(path).is_some() && !lane.scope.reads(path)
        };
        let mut kept = lane.partition(files, (&made, &whole.stamped), whole.until)?;
        for path in sources {
            let name =
                fastgate_base::path::slashes(path).ok_or_else(|| refusal("invalid source path"))?;
            if !made(&name, path) {
                if files.file(path).is_none() {
                    return Err(refusal("missing resolved source"));
                }
                kept.push(path.clone());
            }
        }
        whole.apply(kept);
        whole.reach_all = request.around.reach_all;
        let behind = whole.linked(&|path| lane.scope.reaches(path), &lane.prefix)?;
        whole.parent_scope = Some(Box::new(lane.scope));
        self.include(behind);
        Ok(())
    }
}

/// Whether the listed file of this name, at this path, is an output.
type Made<'a> = &'a dyn Fn(&str, &Path) -> bool;

struct Lane {
    /// The project's folder, relative to the checkout's top.
    prefix: PathBuf,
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
            .map_err(|why| Unkeyable::new(format!("{}: {why}", request.root.display())))?;
        let prefix = root.strip_prefix(top).map_err(|_| {
            Unkeyable::new(format!(
                "project `{}` is outside the checkout",
                root.display()
            ))
        })?;
        let config = (request.project, request.compiled);
        let owned = Owned::new(config, prefix, &BTreeSet::from([target]))?;
        let stamped = stamps.iter().filter_map(|stamp| {
            let file = stamp.path_from(&root);
            file.strip_prefix(top).ok().map(Path::to_owned)
        });
        Ok(Self {
            prefix: prefix.to_owned(),
            scope: Scopes::new(
                ([target], request.around.reach_all),
                request.project,
                &explicit::with_folders(&root, &reads(request)),
                owned,
            )?,
            stamped: stamped.collect(),
        })
    }

    /// The listed files the key counts: none that is `made`, and none of those `beside`, which
    /// count by a stamp of their own.
    fn partition(
        &self,
        files: &Files,
        (made, beside): (Made<'_>, &BTreeSet<PathBuf>),
        until: Instant,
    ) -> Result<Vec<PathBuf>, Unkeyable> {
        let mut refused = files.refused();
        let refused = refused.find(|(path, _)| path.to_str().is_none_or(|name| !made(name, path)));
        if let Some((path, why)) = refused {
            if crate::files::ignored::visible_path(path, |_| false).is_none() {
                return Err(Unkeyable::new("cannot scope a protected input".into()));
            }
            return Err(Unkeyable::new(format!(
                "cannot scope `{}`: {why}",
                path.display()
            )));
        }
        let given = files.given(self.scope.owned(), until)?;
        let mut kept = Vec::new();
        for (at, (name, kind)) in files.listed_kinds().enumerate() {
            let path = Path::new(name);
            if made(name, path) {
                continue;
            }
            let needs = || given(at) || self.scope.needs(path, files.tracking(name));
            match kind {
                Some(Kind::Absent) => {}
                // A file link already counts both its text and the file behind it. What lies
                // behind a link to a folder counts by the files Git lists there.
                Some(Kind::Link) if !needs() => {}
                // A tool's exact stamp already counts this file. Do not also
                // count it in the lane just because a peer needed its bytes.
                None if fastgate_base::forbidden(path) => {}
                None | Some(Kind::File) if !needs() => {}
                None if self.stamped.contains(path) => {}
                Some(Kind::File) if beside.contains(path) => {}
                None => return Err(Unkeyable::new(format!("missing boundary input `{name}`"))),
                _ => kept.push(path.to_owned()),
            }
        }
        Ok(kept)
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
