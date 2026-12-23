//! The thread that waits for keys, and how it leaves them to a command that has the terminal for a
//! while. Two readers of one terminal would each get some of the keys, so the thread stands still
//! before the command starts.

use super::threads::thread;
use super::{Links, Mail, Msg};
use fastgate_base::sync::lock;
use ratatui::crossterm::event::{Event, KeyEventKind, MouseButton, MouseEventKind, read};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

/// Where the thread is, and whether another program has the terminal.
#[derive(Debug, Default)]
struct State {
    held: bool,
    /// The thread waits for a key now, or is about to.
    reads: bool,
}

/// What the screen's thread and the one that reads the keys share.
#[derive(Debug, Default)]
pub(super) struct Keys {
    state: Mutex<State>,
    changed: Condvar,
}

/// While it lives, no key is read.
pub(super) struct Held<'a>(&'a Keys);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        lock(&self.0.state).held = false;
        self.0.changed.notify_all();
    }
}

/// How long the thread may take to stand still. It needs a moment at most.
const STILL: Duration = Duration::from_secs(2);

impl Keys {
    /// Waits until the thread reads no key, or says why another program cannot have them.
    pub(super) fn hold(&self) -> Result<Held<'_>, String> {
        self.hold_with(wake, STILL)
    }

    fn hold_with(
        &self,
        wake: impl FnOnce() -> Result<(), String>,
        most: Duration,
    ) -> Result<Held<'_>, String> {
        let mut state = lock(&self.state);
        state.held = true;
        let held = Held(self);
        if state.reads {
            if let Err(why) = wake() {
                drop(state);
                return Err(why);
            }
            let waited = self.changed.wait_timeout_while(state, most, |s| s.reads);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        let still = !state.reads;
        drop(state);
        match still {
            true => Ok(held),
            false => Err("the live view could not leave the keys to it".to_owned()),
        }
    }

    /// Stands still while the keys are held, and then says that the thread reads again.
    fn pass(&self) {
        let mut state = lock(&self.state);
        state.reads = false;
        self.changed.notify_all();
        let free = self.changed.wait_while(state, |s| s.held);
        state = free.unwrap_or_else(PoisonError::into_inner);
        state.reads = true;
    }
}

/// Ends a wait for a key, as a change of the window's size does, whose signal this is.
#[cfg(unix)]
fn wake() -> Result<(), String> {
    let sent = fastgate_base::terminal::say_resized();
    sent.map_err(|e| format!("the live view could not leave the keys to it: {e}"))
}

#[cfg(windows)]
fn wake() -> Result<(), String> {
    Err("on Windows, run it in another terminal".to_owned())
}

/// Waits for keys and changes of the window's size.
pub(crate) fn read_keys(links: &Links) -> std::io::Result<()> {
    let (mail, keys) = (links.mail.clone(), Arc::clone(&links.keys));
    thread("fastgate-tui-keys", move || {
        loop {
            keys.pass();
            let sent = match read() {
                Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                    mail.send(Mail::Said(Msg::Key(key)))
                }
                Ok(Event::Mouse(event)) if wanted(event.kind) => {
                    mail.send(Mail::Said(Msg::Mouse(event)))
                }
                Ok(Event::Resize(width, height)) => {
                    mail.send(Mail::Said(Msg::Resized(width, height)))
                }
                Ok(_) => Ok(()),
                Err(error) => {
                    let why = format!("no more keys can be read: {error}");
                    drop(mail.send(Mail::Ended(why)));
                    return;
                }
            };
            if sent.is_err() {
                return;
            }
        }
    })
}

/// A click, the wheel, or a move, which can start or end a hover. Drags ask for nothing here.
fn wanted(kind: MouseEventKind) -> bool {
    matches!(
        kind,
        MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Moved
            | MouseEventKind::ScrollDown
            | MouseEventKind::ScrollUp
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn no_key_is_read_from_the_hold_until_its_end() {
        let keys = Arc::new(Keys::default());
        // Stands for the terminal: the thread is inside a read until something comes.
        let (press, pressed) = channel::<char>();
        let (said, heard) = channel::<char>();
        let reader = Arc::clone(&keys);
        let thread = std::thread::spawn(move || {
            loop {
                reader.pass();
                let Ok(key) = pressed.recv() else { return };
                said.send(key).expect("the test listens");
            }
        });
        press.send('a').expect("a reader");
        assert_eq!(heard.recv(), Ok('a'));
        let wakes = press.clone();
        let wake = move || wakes.send('w').map_err(|e| e.to_string());
        let held = keys.hold_with(wake, STILL).expect("it stands still");
        press.send('b').expect("a reader");
        // The thread can stand still before it reads the wake, which it then reads after the hold.
        let read = std::iter::from_fn(|| heard.recv_timeout(Duration::from_millis(50)).ok());
        let read: Vec<char> = read.collect();
        assert!(!read.contains(&'b'), "`b` is the command's: {read:?}");
        drop(held);
        assert!(heard.iter().any(|key| key == 'b'), "the view reads again");
        drop(press);
        thread.join().expect("it ends");
    }

    #[test]
    fn a_reader_that_does_not_stand_still_keeps_the_command_from_starting() {
        let keys = Keys::default();
        lock(&keys.state).reads = true;
        let held = keys.hold_with(|| Ok(()), Duration::from_millis(10));
        assert!(held.is_err());
        drop(held);
        assert!(!lock(&keys.state).held, "and the keys are free again");
        let cannot = keys.hold_with(|| Err("no".into()), STILL).err();
        assert_eq!(cannot.as_deref(), Some("no"));
        assert!(!lock(&keys.state).held);
    }
}
