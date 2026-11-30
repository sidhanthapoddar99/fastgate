//! A deterministic stalled strong receipt after preparation has loaded its hint.

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

type Gate = (Sender<()>, Receiver<()>);
thread_local! {
    static HELD: RefCell<Option<Gate>> = const { RefCell::new(None) };
}

pub(crate) fn hold_receipt() -> (Receiver<()>, Sender<()>) {
    let (entered, seen) = mpsc::channel();
    let (release, released) = mpsc::channel();
    HELD.replace(Some((entered, released)));
    (seen, release)
}

pub(super) fn take() -> impl FnOnce() + Send {
    let state = HELD.take();
    move || {
        if let Some((entered, released)) = state {
            let _ = entered.send(());
            let _ = released.recv_timeout(Duration::from_secs(4));
        }
    }
}
