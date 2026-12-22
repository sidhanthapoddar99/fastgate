//! The one queue that the screen's thread sleeps on. Keys, documents and answers each come from
//! a thread of their own, so a slow read never holds up a key, and the screen is drawn at most
//! once for everything that waited.

mod threads;

use crate::app::log::{Log, MOST};
use crate::app::{App, Clock, Effect, Msg, is_move};
use crate::copy::osc52;
use crate::screen::Screen;
use crate::updates::UpgradeMove;
use crate::{Actions, Scheme, Source};
use fastgate_base::sync::lock;
use fastgate_status::Status;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub(crate) use threads::read_keys;
use threads::{Outbox, do_work, documents, thread};

/// The screen looks at the clock this long after its second. The reader starts on the second, so
/// one frame shows the new document and the new time.
const AFTER_MS: u64 = 50;
/// How long a theme that is being saved may hold up the end.
const SAVING: Duration = Duration::from_secs(1);
/// How long an install that is under way may hold it up. Ctrl-C ends the wait before.
const INSTALLING: Duration = Duration::from_secs(120);

pub(crate) enum Mail {
    Said(Msg),
    /// A document lies in the slot.
    Document,
    /// The view cannot go on, and this is why.
    Ended(String),
}

/// The newest document and whether it is the first one. It holds one, so a terminal that takes
/// no output does not pile them up.
type Slot = Arc<Mutex<Option<(Box<Status>, bool)>>>;

enum Ask {
    Refresh,
    Cases(bool),
    Activity(bool),
    RunsOf(Option<String>),
    RunsWindow(Option<fastgate_status::RunsAsk>),
}

enum Work {
    Save(Scheme),
    About(String),
    ReadSetup,
    SaveSetup {
        key: String,
        picked: usize,
    },
    TakeAdvice(Vec<String>),
    ReadSettings,
    ReadIntegrations,
    ReadLists,
    ReadConfigFile(String),
    SaveSetting {
        layer: crate::catalogue::Layer,
        key: String,
        change: crate::catalogue::Change,
    },
    /// One tracked suggestion of a project, by its key, to a status a person chose.
    Mark {
        project: String,
        key: String,
        status: String,
    },
}

/// The ways from the screen's thread to the others.
pub(crate) struct Links {
    mail: Sender<Mail>,
    slot: Slot,
    asks: Sender<Ask>,
    work: Sender<Work>,
    actions: Arc<dyn Actions>,
    saving: u32,
    /// A newer fastgate is being put in place.
    installing: bool,
}

impl Links {
    /// Starts the reader and the worker.
    pub(crate) fn start(
        source: impl Source,
        actions: Arc<dyn Actions>,
    ) -> std::io::Result<(Self, Receiver<Mail>)> {
        let (mail, inbox) = channel();
        let (asks, asked) = channel();
        let (work, todo) = channel();
        let slot = Slot::default();
        let out = Outbox {
            slot: Arc::clone(&slot),
            mail: mail.clone(),
        };
        let watched = Arc::clone(&actions);
        thread("fastgate-tui-reader", move || {
            documents(source, &*watched, &out, &asked);
        })?;
        let (does, back) = (Arc::clone(&actions), mail.clone());
        thread("fastgate-tui-work", move || do_work(&*does, &todo, &back))?;
        let links = Self {
            mail,
            slot,
            asks,
            work,
            actions,
            saving: 0,
            installing: false,
        };
        Ok((links, inbox))
    }

    /// What the state asks for by itself, not at a message of a person.
    pub(crate) fn perform_all(
        &mut self,
        effects: Vec<Effect>,
        screen: &mut impl Screen,
    ) -> std::io::Result<()> {
        for effect in effects {
            self.perform(effect, screen)?;
        }
        Ok(())
    }

    /// `true`: the person quits.
    fn perform(&mut self, effect: Effect, screen: &mut impl Screen) -> std::io::Result<bool> {
        self.saving += u32::from(effect.saves());
        // A thread that is gone says so by its own message.
        match effect {
            Effect::Quit => return Ok(true),
            Effect::Stop => screen.stop()?,
            Effect::Copy(text) => screen.send(&osc52(&text))?,
            Effect::Refresh => drop(self.asks.send(Ask::Refresh)),
            Effect::ReadCases(wanted) => drop(self.asks.send(Ask::Cases(wanted))),
            Effect::ReadActivity(wanted) => drop(self.asks.send(Ask::Activity(wanted))),
            Effect::ReadRunsOf(project) => drop(self.asks.send(Ask::RunsOf(project))),
            Effect::ReadRunsWindow(ask) => drop(self.asks.send(Ask::RunsWindow(ask))),
            Effect::About(key) => drop(self.work.send(Work::About(key))),
            Effect::ReadSetup => drop(self.work.send(Work::ReadSetup)),
            Effect::SaveSetup { key, picked } => {
                drop(self.work.send(Work::SaveSetup { key, picked }));
            }
            Effect::TakeAdvice(keys) => {
                drop(self.work.send(Work::TakeAdvice(keys)));
            }
            Effect::ReadSettings => drop(self.work.send(Work::ReadSettings)),
            Effect::ReadConfigFile(path) => drop(self.work.send(Work::ReadConfigFile(path))),
            Effect::ReadLists => drop(self.work.send(Work::ReadLists)),
            Effect::ReadIntegrations => drop(self.work.send(Work::ReadIntegrations)),
            Effect::SaveSetting { layer, key, change } => {
                drop(self.work.send(Work::SaveSetting { layer, key, change }));
            }
            Effect::Mark {
                project,
                key,
                status,
            } => {
                drop(self.work.send(Work::Mark {
                    project,
                    key,
                    status,
                }));
            }
            Effect::SaveTheme(scheme) => {
                drop(self.work.send(Work::Save(scheme)));
            }
            Effect::Updates(errand) => self.run_errand(errand)?,
            Effect::Restart(back) => {
                let actions = &self.actions;
                // The next look asks a file that came since the last one. A start to ask it here
                // would hold up the screen and the keys.
                let why = match actions.still_in_place() {
                    true => screen.hand_over(&|| actions.restart(&back))?,
                    false => "the program in its place just changed".to_owned(),
                };
                drop(self.mail.send(Mail::Said(Msg::NotRestarted(why))));
            }
            Effect::Export => self.run_export()?,
            Effect::ReadLog { ticket, path } => {
                let (actions, mail) = (Arc::clone(&self.actions), self.mail.clone());
                thread("fastgate-tui-log", move || {
                    let read = actions.log(&path, MOST).map(Log::new);
                    drop(mail.send(Mail::Said(Msg::Log { ticket, read })));
                })?;
            }
        }
        Ok(false)
    }

    /// `None`: the document of this message was taken with an earlier one.
    fn message(&mut self, mail: Mail) -> std::io::Result<Option<Msg>> {
        Ok(match mail {
            Mail::Ended(why) => return Err(std::io::Error::other(why)),
            Mail::Document => {
                let mut slot = lock(&self.slot);
                slot.take().map(|(doc, first)| Msg::Document { doc, first })
            }
            Mail::Said(msg) => {
                self.saving = self.saving.saturating_sub(u32::from(msg.saved()));
                if matches!(msg, Msg::Updates(UpgradeMove::Installed(_))) {
                    self.installing = false;
                }
                Some(msg)
            }
        })
    }

    /// A theme chosen just before the end is still saved, and an install that is under way ends
    /// first, unless the person or a request to stop ends the wait.
    fn finish(
        &mut self,
        app: &mut App,
        screen: &mut impl Screen,
        inbox: &Receiver<Mail>,
    ) -> std::io::Result<()> {
        if self.installing {
            app.say_install_first();
            screen.draw(app)?;
        }
        let begin = Instant::now();
        while let Some(most) = self.holds_up() {
            let left = most.saturating_sub(begin.elapsed());
            if left.is_zero() {
                break;
            }
            // It wakes each second to see a request to stop.
            match inbox.recv_timeout(left.min(SAVING)) {
                Ok(Mail::Said(Msg::Key(key))) if interrupts(key) => break,
                Ok(mail) => drop(self.message(mail)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(())
    }

    /// How long what is under way may still hold up the end.
    fn holds_up(&self) -> Option<Duration> {
        if self.installing && !self.actions.stop_asked() {
            return Some(INSTALLING);
        }
        (self.saving > 0).then_some(SAVING)
    }
}

/// Ctrl-C, which a terminal in this mode gives as a key.
fn interrupts(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// How long until the clock's next second.
fn to_second(wall_ms: u64) -> u64 {
    1000 - wall_ms % 1000
}

/// Takes what waits, changes the state and draws, until the person quits or the view cannot go
/// on. It sleeps in between.
pub(crate) fn turn(
    app: &mut App,
    screen: &mut impl Screen,
    links: &mut Links,
    inbox: &Receiver<Mail>,
    mut clock: impl FnMut() -> Clock,
) -> std::io::Result<()> {
    let mut now = clock();
    loop {
        if links.actions.stop_asked() {
            return Ok(());
        }
        links.perform_all(app.take(Msg::Tick(now)), screen)?;
        if app.take_dirty() {
            screen.draw(app)?;
        }
        let wait = Duration::from_millis(to_second(now.wall_ms) + AFTER_MS);
        // A message that waits comes first, so a key ends the pause and is never lost.
        let mail = match inbox.try_recv() {
            Ok(mail) => Some(mail),
            Err(_) => {
                links.perform_all(app.take(Msg::Idle), screen)?;
                inbox.recv_timeout(wait).ok()
            }
        };
        now = clock();
        // Every message meets the time it came at.
        links.perform_all(app.take(Msg::Tick(now)), screen)?;
        if act(app, screen, links, inbox, mail)? {
            return Ok(());
        }
    }
}

/// Of mouse moves in a row only the last says where the mouse is, and a fast hand sends many.
fn last_moves(keys: Vec<Mail>) -> Vec<Mail> {
    let moves = |mail: &Mail| matches!(mail, Mail::Said(msg) if is_move(msg));
    let mut kept: Vec<Mail> = Vec::with_capacity(keys.len());
    for mail in keys {
        if moves(&mail) && kept.last().is_some_and(moves) {
            kept.pop();
        }
        kept.push(mail);
    }
    kept
}

/// Takes the message that woke the loop and all that wait behind it. `true`: the person quits.
fn act(
    app: &mut App,
    screen: &mut impl Screen,
    links: &mut Links,
    inbox: &Receiver<Mail>,
    first: Option<Mail>,
) -> std::io::Result<bool> {
    let mail = first.into_iter().chain(inbox.try_iter());
    // A person pressed the key while the old numbers were on the screen, so it acts on them.
    let (keys, rest): (Vec<Mail>, Vec<Mail>) =
        mail.partition(|m| matches!(m, Mail::Said(Msg::Key(_) | Msg::Mouse(_))));
    let mut mails = last_moves(keys).into_iter().chain(rest);
    while let Some(mail) = mails.next() {
        let Some(msg) = links.message(mail)? else {
            continue;
        };
        for effect in app.take(msg) {
            if links.perform(effect, screen)? {
                // An answer that is here already is not waited for.
                for mail in mails {
                    drop(links.message(mail));
                }
                links.finish(app, screen, inbox)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests;
