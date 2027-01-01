//! The threads beside the screen's own: keys, documents, and small jobs.

use super::{Ask, Links, Mail, Msg, Slot, Work, to_second};
use crate::analysis;
use crate::export::ExportMove;
use crate::projects::{Answer, Errand};
use crate::updates::{self, UpgradeMove};
use crate::{Actions, Source, StatusChoice};
use fastgate_base::sync::lock;
use fastgate_status::Status;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

pub(super) fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    let builder = std::thread::Builder::new().name(name.into());
    builder.spawn(run).map(drop)
}

/// Where the reader leaves documents. However the reader ends, a panic included, the screen
/// hears of it, because old numbers that look live are wrong.
pub(super) struct Outbox {
    pub(super) slot: Slot,
    pub(super) mail: Sender<Mail>,
}

impl Outbox {
    /// `false` when nobody listens any more.
    pub(super) fn put(&self, doc: Status, first: bool) -> bool {
        let mut slot = lock(&self.slot);
        let known = slot.replace((Box::new(doc), first)).is_some();
        known || self.mail.send(Mail::Document).is_ok()
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        let why = "fastgate stopped reading its status";
        drop(self.mail.send(Mail::Ended(why.into())));
    }
}

/// Reads a document at each second of the clock until nobody asks any more. `out` is dropped by
/// the caller when this ends or panics. With each document it asks whether a newer fastgate took
/// this program's place, so that costs no wake of its own.
pub(super) fn documents(
    mut source: impl Source,
    actions: &dyn Actions,
    out: &Outbox,
    asks: &Receiver<Ask>,
) {
    if !out.put(source.first(), true) {
        return;
    }
    loop {
        if !out.put(source.status(), false) {
            return;
        }
        let looked = UpgradeMove::Replaced(actions.replaced());
        if out.mail.send(Mail::Said(Msg::Updates(looked))).is_err() {
            return;
        }
        let wait = Duration::from_millis(to_second(fastgate_base::time::now_ms()));
        let first = match asks.recv_timeout(wait) {
            Ok(first) => first,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        // Presses of `r` that came while a read ran cost one refresh.
        let mut refresh = false;
        for ask in std::iter::once(first).chain(asks.try_iter()) {
            match ask {
                Ask::Refresh => refresh = true,
                Ask::Cases(wanted) => source.want_cases(wanted),
                Ask::Activity(wanted) => source.want_activity(wanted),
                Ask::Runs(wanted) => source.want_runs(wanted),
                Ask::RunsWindow(ask) => source.want_runs_window(ask),
            }
        }
        if refresh {
            source.refresh();
        }
    }
}

impl Links {
    /// A look and an install may go over a slow network, so each has a thread of its own, and
    /// settings are saved meanwhile.
    pub(super) fn run_errand(&mut self, errand: updates::Errand) -> std::io::Result<()> {
        use updates::Errand;
        self.installing |= errand == Errand::Install;
        let (actions, mail) = (Arc::clone(&self.actions), self.mail.clone());
        thread("fastgate-tui-updates", move || {
            let answer = match errand {
                Errand::Read => UpgradeMove::Told(actions.updates()),
                Errand::Look => UpgradeMove::Looked(actions.check_updates()),
                Errand::Install => UpgradeMove::Installed(actions.install_update()),
            };
            drop(mail.send(Mail::Said(Msg::Updates(answer))));
        })
    }

    /// An export reads every log and record, so it has a thread of its own and says each step.
    pub(super) fn run_export(&mut self) -> std::io::Result<()> {
        let (actions, mail) = (Arc::clone(&self.actions), self.mail.clone());
        thread("fastgate-tui-export", move || {
            let said = |step| drop(mail.send(Mail::Said(Msg::Export(step))));
            let done = actions.export(&mut |progress| said(ExportMove::Step(progress)));
            said(ExportMove::Done(done));
        })
    }
}

impl Links {
    /// A list walks folders and a removal deletes them, so each has a thread of its own. The end of
    /// the view does not wait for a removal: one that is cut off is finished by a later one.
    pub(super) fn run_projects(&mut self, errand: Errand) -> std::io::Result<()> {
        let (actions, mail) = (Arc::clone(&self.actions), self.mail.clone());
        thread("fastgate-tui-projects", move || {
            let said = |answer| drop(mail.send(Mail::Said(Msg::Projects(answer))));
            match errand {
                Errand::Read => {
                    let read = actions.projects(false);
                    let last = read.is_err();
                    said(Answer::List { read, last });
                    if !last {
                        let read = actions.projects(true);
                        said(Answer::List { read, last: true });
                    }
                }
                Errand::Preview(asked) => {
                    let read = actions.preview_removal(&asked);
                    said(Answer::Preview { asked, read });
                }
                Errand::Remove(shown) => said(Answer::Removed(actions.remove_projects(&shown))),
            }
        })
    }
}

/// Keeps each place that is sent. Of those that came during a write only the last is written, so a
/// slow disk is a few places behind at most and never holds up a key.
pub(super) fn keep_places(actions: &dyn Actions, left: &Receiver<String>, mail: &Sender<Mail>) {
    while let Ok(first) = left.recv() {
        let (mut newest, mut dealt) = (first, 1);
        for later in left.try_iter() {
            (newest, dealt) = (later, dealt + 1);
        }
        actions.keep_place(&newest);
        if mail.send(Mail::Kept(dealt)).is_err() {
            return;
        }
    }
}

/// Answers what the pages ask of many runs. Of the asks that came during a read only the last is
/// answered, because the page that asked the others shows no more.
pub(super) fn analyse(actions: &dyn Actions, asked: &Receiver<analysis::Ask>, mail: &Sender<Mail>) {
    while let Ok(first) = asked.recv() {
        let ask = asked.try_iter().last().unwrap_or(first);
        let read = catch_unwind(AssertUnwindSafe(|| actions.analyze(&ask)));
        // Without an answer the page would say for ever that it is reading.
        let read = read.unwrap_or_else(|_| Err("fastgate stopped while it read the runs".into()));
        if mail.send(Mail::Said(Msg::Analysed { ask, read })).is_err() {
            return;
        }
    }
}

pub(super) fn do_work(actions: &dyn Actions, todo: &Receiver<Work>, mail: &Sender<Mail>) {
    for work in todo {
        let saves = work.saves();
        let done = match work {
            Work::ClearRam => Msg::RamCleared(actions.clear_ram()),
            Work::SaveTheme(scheme) => Msg::ThemeSaved(actions.save_theme(scheme)),
            Work::Mark {
                project,
                key,
                status,
                reason,
            } => {
                let choice = StatusChoice {
                    status: &status,
                    reason: reason.as_deref(),
                };
                Msg::Marked {
                    saved: actions.set_suggestion(&project, &key, choice),
                    status,
                }
            }
            Work::ReadSetup => Msg::Offered(actions.setup_choices()),
            Work::SaveSetup { key, picked } => Msg::SetupSaved {
                saved: actions.save_setup(&key, picked),
                key,
                picked,
            },
            Work::TakeAdvice(keys) => Msg::AdviceTaken {
                saved: actions.take_advice(&keys),
                keys,
            },
            Work::ReadSettings => Msg::Catalogue(actions.settings()),
            Work::ReadConfigFile(path) => Msg::ConfigFile {
                read: actions.config_file(&path),
                path,
            },
            Work::ReadIntegrations => Msg::Integrations(actions.integrations()),
            Work::ReadLists => match actions.read_lists() {
                Ok(()) => continue,
                Err(why) => Msg::ListsNotAsked(why),
            },
            Work::SaveSetting { layer, key, change } => Msg::SettingSaved {
                saved: actions.save_setting(layer, &key, change),
                layer,
                key,
            },
        };
        let done = match saves {
            true => Msg::Saved(Box::new(done)),
            false => done,
        };
        if mail.send(Mail::Said(done)).is_err() {
            return;
        }
    }
}
