mod ends;
mod judge;
pub(crate) mod play;

use crate::format::disk::Touch;
use std::cell::RefCell;
use std::io;

type Hook = Box<dyn FnMut(&Touch<'_>) -> io::Result<()>>;
type Meanwhile = Box<dyn FnOnce()>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
    static AT_READ: RefCell<Option<(usize, Meanwhile)>> = const { RefCell::new(None) };
    static AT_OPEN: RefCell<Option<Meanwhile>> = const { RefCell::new(None) };
    static MEANWHILE: RefCell<Option<Meanwhile>> = const { RefCell::new(None) };
}

/// Every write of this thread comes by here before it is done. An error stands for the disk's.
pub(crate) fn touched(touch: &Touch<'_>) -> io::Result<()> {
    let heard = HOOK.with_borrow_mut(|hook| hook.as_mut().map_or(Ok(()), |hook| hook(touch)));
    if matches!(touch, Touch::FlushFolder)
        && let Some(what) = MEANWHILE.take()
    {
        what();
    }
    heard
}

/// Every look of this thread at a file or at the folder comes by here before it is done.
pub(crate) fn reading() {
    match AT_READ.take() {
        Some((0, what)) => what(),
        Some((more, what)) => AT_READ.set(Some((more - 1, what))),
        None => {}
    }
}

/// Every try of this thread to open a file comes by here before it is done.
pub(crate) fn opening() -> io::Result<()> {
    AT_OPEN.take().map_or(Ok(()), |what| {
        what();
        Err(io::ErrorKind::PermissionDenied.into())
    })
}

/// Lets `what`, which removes the file that this thread opens next, happen in another process, and
/// has the open come just before it is done. Windows then denies access to the file.
fn while_it_goes(what: Meanwhile) {
    AT_OPEN.set(Some(what));
}

/// Lets `what` happen in another process just before the read with this number, from 0 on. Says
/// whether there were so many.
fn before_read<T>(number: usize, what: Meanwhile, reads: impl FnOnce() -> T) -> (T, bool) {
    AT_READ.set(Some((number, what)));
    let done = reads();
    (done, AT_READ.take().is_none())
}

/// Folds while `what` happens in another process: after the fold has looked for new frames for the
/// last time without the write lock, and before it takes it.
fn fold_while(graph: &mut crate::Graph, what: Meanwhile) {
    MEANWHILE.set(Some(what));
    crate::RunGraph::fold(graph, &|| false).expect("a fold");
    // There was nothing to fold.
    if let Some(what) = MEANWHILE.take() {
        what();
    }
}

fn hook(new: Option<Hook>) {
    HOOK.set(new);
}

/// A folder in memory where there is one, for tests that need no real disk.
fn folder() -> tempfile::TempDir {
    let memory = std::path::Path::new("/dev/shm");
    let made = match memory.is_dir() {
        true => tempfile::tempdir_in(memory),
        false => tempfile::tempdir(),
    };
    made.expect("a folder")
}
