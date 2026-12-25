//! The stamps of the files that blocks depend on, each taken once in a moment.

use super::super::files;
use super::Moment;
use fastgate_cache::input::{InputKind, InputStamp, recheck_input};
use fastgate_workspace::config::Loaded;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Stamps = BTreeMap<(PathBuf, InputKind), InputStamp>;

/// The stamps of what Git does not list, such as a program. The look at the checkout has the others.
#[derive(Default)]
pub(super) struct Known {
    now: RefCell<Stamps>,
    /// Those of the moments before. One spares a read when size and times say that its file did not
    /// change since.
    before: Stamps,
}

impl Known {
    pub(super) fn later(self) -> Self {
        let mut before = self.before;
        before.append(&mut self.now.into_inner());
        Self {
            now: RefCell::default(),
            before,
        }
    }
}

impl Moment {
    /// Stamps each of `paths`, whole ones, on as many threads as there are. `prior` is what an
    /// earlier run wrote down of a file.
    pub(in crate::recipes) fn stamps<'p>(
        &self,
        loaded: &Loaded,
        paths: Vec<(PathBuf, InputKind)>,
        prior: impl Fn(&Path, InputKind) -> Option<&'p InputStamp>,
    ) -> Result<Vec<InputStamp>, String> {
        let root = &loaded.root;
        let listed = self.listed(loaded)?;
        let (mut stamps, mut unknown) = (Vec::with_capacity(paths.len()), Vec::new());
        {
            let now = self.stamps.now.borrow();
            for (path, kind) in paths {
                let name = path.strip_prefix(root).unwrap_or(&path);
                let of_look = listed.stamp(name).filter(|_| kind == InputKind::Content);
                let at = (name.to_owned(), kind);
                match of_look.or_else(|| now.get(&at)) {
                    Some(stamp) => stamps.push(stamp.clone()),
                    None => {
                        let earlier = self.stamps.before.get(&at).or_else(|| prior(&at.0, kind));
                        unknown.push((path, kind, earlier.cloned()));
                    }
                }
            }
        }
        let new = files::on_threads((&unknown, files::READ), |(path, kind, hint)| {
            let stamp = recheck_input(root, path.clone(), *kind, hint.as_ref());
            let name = path.strip_prefix(root).unwrap_or(path).display();
            let told = |why| format!("`{name}` could not be read: {why}");
            Ok(stamp.map_err(told)?.relative_to(root))
        })?;
        let mut now = self.stamps.now.borrow_mut();
        for stamp in new {
            let (path, kind) = stamp.key();
            now.insert((path.to_owned(), kind), stamp.clone());
            stamps.push(stamp);
        }
        Ok(stamps)
    }
}
