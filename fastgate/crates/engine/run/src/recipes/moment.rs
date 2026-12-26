//! One look at the project, and what it found. It stands until the next recipe has run, so nothing
//! is asked twice in between.

mod listed;
mod stamps;

use super::evidence::Evidence;
use super::files::Seen;
use super::record::{Files, Record};
use crate::verdict_cache::{Look, Managers, checkout};
use fastgate_base::started::Mark;
use fastgate_cache::files::Files as Checkout;
use fastgate_cache::input::InputKind;
use fastgate_workspace::config::Loaded;
use listed::Listed;
pub(super) use listed::Names;
use stamps::Known;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// Every block of the look takes the same names from it.
///
/// A file can change while it stands. That loses nothing: a block that runs is looked at once more
/// after its end, in a new look, and only one that depended on the same before and after is kept.
pub struct Moment {
    began: Mark,
    /// Every file of the checkout, with the stamps that spare reading what did not change.
    checkout: OnceCell<Result<Arc<Checkout>, String>>,
    listed: OnceCell<Result<Listed, String>>,
    whole: OnceCell<Result<String, String>>,
    names: OnceCell<Result<Names, String>>,
    look: OnceCell<Result<Arc<Look>, String>>,
    /// What Git says beside the files, without the branch and with it.
    git: [OnceCell<Result<String, String>>; 2],
    managers: OnceCell<Managers>,
    /// Whether a command ran between the looks before.
    ran: bool,
    /// What the checkout has written down of each block.
    records: RefCell<BTreeMap<String, Option<Arc<Record>>>>,
    /// What each block depends on.
    evidence: RefCell<BTreeMap<String, Arc<Evidence>>>,
    /// The names of the files that each block made, their state, and what is in them.
    written: RefCell<BTreeMap<String, Arc<BTreeSet<String>>>>,
    seen: RefCell<BTreeMap<String, Arc<Seen>>>,
    made: RefCell<BTreeMap<String, Files>>,
    stamps: Known,
}

impl Default for Moment {
    fn default() -> Self {
        Self {
            began: Mark::now(),
            checkout: OnceCell::new(),
            listed: OnceCell::new(),
            whole: OnceCell::new(),
            names: OnceCell::new(),
            look: OnceCell::new(),
            git: Default::default(),
            managers: OnceCell::new(),
            ran: false,
            records: RefCell::default(),
            evidence: RefCell::default(),
            written: RefCell::default(),
            seen: RefCell::default(),
            made: RefCell::default(),
            stamps: Known::default(),
        }
    }
}

impl Moment {
    /// The moment at which someone looked at the checkout already, when there is one.
    pub(super) fn at(look: Option<&Arc<Look>>) -> Self {
        let known = look.map(|look| OnceCell::from(Ok(Arc::clone(look))));
        Self {
            look: known.unwrap_or_default(),
            ..Self::default()
        }
    }

    /// The moment after a command has run. Only the stamps stay, because each is held against its
    /// file again before it spares a read.
    pub(super) fn next(self) -> Self {
        Self {
            stamps: self.stamps.later(),
            ran: true,
            ..Self::default()
        }
    }

    /// The next look. Each file is looked at again. With no command since this one, what a manager
    /// starts still holds. So does what the records say: one that another run wrote since tells of
    /// other files, and then the block does not stand by the record that this look has.
    pub(crate) fn later(self) -> Self {
        if !self.began.quiet() {
            return self.next();
        }
        Self {
            stamps: self.stamps.later(),
            ran: self.ran,
            managers: self.managers,
            records: self.records,
            ..Self::default()
        }
    }

    pub(super) fn managers(&self) -> &Managers {
        self.managers.get_or_init(|| match self.ran {
            true => Managers::after_a_command(),
            false => Managers::default(),
        })
    }

    pub(super) fn record(
        &self,
        name: &str,
        read: impl FnOnce() -> Option<Record>,
    ) -> Option<Arc<Record>> {
        let mut known = self.records.borrow_mut();
        let record = known.entry(name.to_owned());
        record.or_insert_with(|| read().map(Arc::new)).clone()
    }

    /// Total slots the ready blocks can use. One without a measurement asks for the limit.
    pub fn demand<'a>(&self, names: impl Iterator<Item = &'a String>, limit: usize) -> usize {
        let mut wanted = 0;
        for name in names {
            wanted += self.threads(name).min(limit - wanted);
            if wanted == limit {
                break;
            }
        }
        wanted
    }

    pub(super) fn threads(&self, name: &str) -> usize {
        self.records
            .borrow()
            .get(name)
            .and_then(Option::as_ref)
            .and_then(|record| record.threads)
            .unwrap_or(usize::MAX)
            .max(1)
    }

    pub(super) fn wrote(&self, name: &str, record: Record) {
        let mut known = self.records.borrow_mut();
        known.insert(name.to_owned(), Some(Arc::new(record)));
    }

    fn checkout(&self, loaded: &Loaded) -> Result<&Arc<Checkout>, String> {
        let look = || checkout(loaded).map(Arc::new);
        self.checkout
            .get_or_init(look)
            .as_ref()
            .map_err(Clone::clone)
    }

    fn listed(&self, loaded: &Loaded) -> Result<&Listed, String> {
        let listed = || Ok(Listed::of(self.checkout(loaded)?));
        self.listed
            .get_or_init(listed)
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Whether the look has the content of the file at `path`.
    pub(super) fn lists(&self, loaded: &Loaded, (path, kind): (&Path, InputKind)) -> bool {
        let known = |listed: &Listed| listed.stamp(path).is_some();
        kind == InputKind::Content && self.listed(loaded).is_ok_and(known)
    }

    /// The digest of every file that Git lists.
    pub(super) fn whole(&self, loaded: &Loaded) -> Result<String, String> {
        let whole = || Ok(self.listed(loaded)?.whole(&loaded.root));
        self.whole.get_or_init(whole).clone()
    }

    pub(super) fn names(&self, loaded: &Loaded) -> Result<&Names, String> {
        let names = self.names.get_or_init(|| {
            let known = self.look.get().and_then(|look| look.as_ref().ok()?.names());
            match known {
                Some(known) => Ok(Names::known(known)),
                None => Ok(Names::of(self.listed(loaded)?)),
            }
        });
        names.as_ref().map_err(Clone::clone)
    }

    pub(super) fn look(&self, loaded: &Loaded) -> Result<&Look, String> {
        let look = self.look.get_or_init(|| {
            let files = Arc::clone(self.checkout(loaded)?);
            Ok(Arc::new(Look::of_files(loaded, files)))
        });
        look.as_deref().map_err(Clone::clone)
    }

    /// What Git says beside the files, for a script that asks it. `branch` when that counts too.
    pub(super) fn git(&self, loaded: &Loaded, branch: bool) -> Result<String, String> {
        let state = self.git[usize::from(branch)].get_or_init(|| {
            let state = self.checkout(loaded)?.git_state(branch);
            state.map(fastgate_base::hex::encode).map_err(|why| why.0)
        });
        state.clone()
    }

    pub(super) fn evidence(
        &self,
        name: &str,
        look: impl FnOnce() -> Result<Evidence, String>,
    ) -> Result<Arc<Evidence>, String> {
        once(&self.evidence, name, || look().map(Arc::new))
    }

    pub(super) fn written(
        &self,
        name: &str,
        list: impl FnOnce() -> Result<BTreeSet<String>, String>,
    ) -> Result<Arc<BTreeSet<String>>, String> {
        once(&self.written, name, || list().map(Arc::new))
    }

    pub(super) fn seen(
        &self,
        name: &str,
        look: impl FnOnce() -> Result<Arc<Seen>, String>,
    ) -> Result<Arc<Seen>, String> {
        once(&self.seen, name, look)
    }

    pub(super) fn made(
        &self,
        name: &str,
        look: impl FnOnce() -> Result<Files, String>,
    ) -> Result<Files, String> {
        once(&self.made, name, look)
    }
}

/// What `look` found for the block `name`, looked at once.
fn once<T: Clone>(
    known: &RefCell<BTreeMap<String, T>>,
    name: &str,
    look: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if let Some(known) = known.borrow().get(name) {
        return Ok(known.clone());
    }
    let found = look()?;
    let mut known = known.borrow_mut();
    known.insert(name.to_owned(), found.clone());
    Ok(found)
}
