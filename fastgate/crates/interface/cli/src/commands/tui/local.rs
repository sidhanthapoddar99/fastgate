//! What the live view may ask of this program: the end of a log, a saved theme, a newer fastgate,
//! and whether someone asked it to stop.

use crate::commands::{analyze, improve};
use fastgate_queue::launch::Interrupt;
use fastgate_tui::analysis::{Answer, Ask};
use fastgate_tui::updates::Updates;
use fastgate_tui::{LogText, Scheme, StatusChoice};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// What the view may ask: a log's end, and the same theme save `tui theme` does.
pub(super) struct Local {
    located: Result<fastgate_store::Located, String>,
    stop: Arc<Interrupt>,
    /// This program's place, for another fastgate put there while the view runs.
    watch: crate::commands::update::Watch,
}

impl Local {
    /// Turns the requests to stop into a question that the view asks every second, so it can
    /// give the terminal back first.
    pub(super) fn new(located: Result<fastgate_store::Located, String>) -> std::io::Result<Self> {
        let stop = Arc::new(Interrupt::catch()?);
        let asked = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("fastgate-tui-stop".into())
            .spawn(move || end_anyway(&asked))?;
        Ok(Self {
            located,
            stop,
            watch: crate::commands::update::Watch::new(),
        })
    }
}

/// Ends the program when the view does not end by itself after a request to stop. A terminal
/// that takes no output, such as one held by Ctrl-S, keeps the view inside a write for ever, and no
/// other thread can write to it meanwhile. So the shell gets its modes back and no more. Exit 3 is
/// the one for what could not be finished.
fn end_anyway(stop: &Interrupt) {
    while !stop.requested() {
        std::thread::sleep(Duration::from_secs(1));
    }
    std::thread::sleep(GRACE);
    fastgate_tui::give_back_modes();
    std::process::exit(3);
}

/// The view looks every second, and a theme may still be saved for one more.
const GRACE: Duration = Duration::from_secs(3);

impl fastgate_tui::Actions for Local {
    fn clear_ram(&self) -> Result<u64, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        crate::commands::cache::ram::clear(&located.path).map(|freed| freed.total())
    }

    /// Reads on a thread of its own and waits at most [`LOG_WAIT`], so a log on a stalled disk
    /// cannot freeze the view; a read that never ends leaves only that thread behind.
    fn log(&self, path: &Path, max: usize) -> Result<LogText, String> {
        let owned = path.to_owned();
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("fastgate-log".into())
            .spawn(move || drop(send.send(tail(&owned, max))))
            .map_err(|e| format!("the log could not be read: {e}"))?;
        match receive.recv_timeout(LOG_WAIT) {
            Ok(read) => read.map_err(|e| format!("{} could not be read: {e}", path.display())),
            Err(_) => Err(format!(
                "{} gave nothing within {} s; its disk may be stalled",
                path.display(),
                LOG_WAIT.as_secs()
            )),
        }
    }

    fn setup_choices(&self) -> Result<Vec<fastgate_tui::setup::Choice>, String> {
        crate::commands::setup::offered().map_err(said)
    }

    fn save_setup(&self, key: &str, picked: usize) -> Result<Vec<String>, String> {
        let files = crate::commands::setup::save_one(key, picked).map_err(said)?;
        Ok(files.iter().map(|f| f.display().to_string()).collect())
    }

    fn take_advice(&self, keys: &[String]) -> Result<Vec<String>, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::catalogue::take_advice(&located.path, keys)
    }

    fn settings(&self) -> Result<fastgate_tui::catalogue::Catalogue, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::catalogue::read(&located.path)
    }

    fn save_setting(
        &self,
        layer: fastgate_tui::catalogue::Layer,
        key: &str,
        change: fastgate_tui::catalogue::Change,
    ) -> Result<fastgate_tui::catalogue::Saved, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::catalogue::save(&located.path, layer, key, change)
    }

    // Each read builds the project's file list again, so it is never stale, and the view asks
    // only when a person opens a file.
    fn config_file(&self, path: &str) -> Result<String, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::catalogue::config_file(&located.path, path)
    }

    fn integrations(&self) -> Vec<fastgate_tui::catalogue::Integration> {
        let integration = |install: crate::commands::help::nudge::AgentInstall| {
            let mut steps: Vec<(String, String)> = install
                .steps
                .into_iter()
                .map(|(does, command)| (does.to_owned(), command))
                .collect();
            if let (Some(after), Some(last)) = (install.after, steps.last_mut()) {
                last.0 = format!("{}, then {after}", last.0);
            }
            fastgate_tui::catalogue::Integration {
                agent: install.agent.to_owned(),
                steps,
            }
        };
        let installs = crate::commands::help::nudge::installs();
        installs.into_iter().map(integration).collect()
    }

    fn read_lists(&self) -> Result<(), String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        crate::commands::vulnerabilities::read_lists(located)
    }

    fn updates(&self) -> Updates {
        match &self.located {
            Ok(located) => crate::commands::update::known(&located.path),
            Err(why) => Updates {
                have: crate::version::shown().to_owned(),
                newer: None,
                cannot: Some(why.clone()),
            },
        }
    }

    fn check_updates(&self) -> Result<Updates, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        crate::commands::update::check_now(&located.path)
    }

    fn install_update(&self) -> Result<fastgate_tui::updates::InPlace, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        let version = crate::commands::update::install_newest(&located.path)?;
        Ok(self.watch.installed(version))
    }

    fn replaced(&self) -> Option<fastgate_tui::updates::InPlace> {
        self.watch.other()
    }

    fn still_in_place(&self) -> bool {
        self.watch.still_there()
    }

    fn restart(&self, back: &str) -> String {
        self.watch.restart(back)
    }

    fn run_here(&self, command: &str) -> Result<(), String> {
        super::here::run(command, &|| self.stop.requested())
    }

    fn keep_place(&self, place: &str) {
        if let Ok(located) = &self.located {
            super::place::keep(located, place);
        }
    }

    fn projects(&self, measured: bool) -> Result<Vec<fastgate_tui::projects::Project>, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::projects::read(located, measured)
    }

    fn preview_removal(&self, ids: &[String]) -> Result<fastgate_tui::projects::Removal, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::projects::preview(located, ids)
    }

    fn remove_projects(
        &self,
        shown: &[fastgate_tui::projects::Going],
    ) -> Result<fastgate_tui::projects::Removal, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::projects::remove(located, shown)
    }

    fn export(
        &self,
        step: &mut dyn FnMut(fastgate_tui::export::Progress),
    ) -> Result<fastgate_tui::export::Written, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        let source = crate::commands::export::Source {
            home: located.path.clone(),
            cwd: std::env::current_dir().ok(),
        };
        let place = crate::commands::export::Place::downloads()?;
        let mut told = |s: crate::commands::export::Step| {
            step(fastgate_tui::export::Progress {
                part: s.part.to_owned(),
                done: s.done,
                of: s.of,
            });
        };
        let exported = crate::commands::export::export(&source, &place, &mut told)?;
        Ok(fastgate_tui::export::Written {
            path: exported.path.display().to_string(),
            bytes: exported.bytes,
            files: exported.parts.iter().map(|p| p.files).sum(),
            taken_out: exported.redactions.iter().map(|r| r.count as u64).sum(),
            left_out: exported.left_out.len() as u64,
            note: exported.note,
        })
    }

    fn stop_asked(&self) -> bool {
        self.stop.requested()
    }

    fn analyze(&self, ask: &Ask) -> Result<Answer, String> {
        let answer = match ask {
            Ask::Analyze(words) => analyze::live::answer(words)
                .map(Box::new)
                .map(Answer::Analyzed),
            Ask::Code { folder, words } => analyze::live::code_in(words, folder)
                .map(Box::new)
                .map(Answer::Analyzed),
            Ask::Improve { project } => improve::live::answer(project.as_deref())
                .map(Box::new)
                .map(Answer::Improved),
        };
        answer.map_err(said)
    }

    fn set_suggestion(
        &self,
        project: &str,
        key: &str,
        choice: StatusChoice<'_>,
    ) -> Result<String, String> {
        use crate::warnings::{self, Named};
        use fastgate_analytics::insights::{self, track};
        let located = self.located.as_ref().map_err(Clone::clone)?;
        let status = track::Status::of_word(choice.status);
        let status = status.ok_or_else(|| format!("no status `{}`", choice.status))?;
        let project = fastgate_store::ProjectId::explicit(project).map_err(|d| d.cause)?;
        let home = fastgate_store::Home::open(located).map_err(|d| d.cause)?;
        let reader = fastgate_analytics::timings::open_reader(&home).map_err(|d| d.cause)?;
        let checkout = reader.and_then(|reader| insights::checkout(&reader, project.as_str()));
        let root = checkout.and_then(|folder| fastgate_status::ignored::root_at(&folder));
        let choice = warnings::Choice {
            status,
            reason: choice.reason,
        };
        let set = warnings::set((&home, &project, root.as_deref()), Named::Key(key), choice);
        set.map(|entry| entry.id).map_err(|d| d.cause)
    }

    fn save_theme(&self, scheme: Scheme) -> Result<String, String> {
        let located = self.located.as_ref().map_err(Clone::clone)?;
        super::save(located, scheme.name())
            .map(|f| f.display().to_string())
            .map_err(|d| d.cause)
    }
}

/// What went wrong, in the words of each fault.
pub(super) fn said(failure: crate::frame::spec::Failure) -> String {
    let causes: Vec<String> = failure.0.into_iter().map(|fault| fault.cause).collect();
    causes.join("; ")
}

/// How long the view waits for a run's log.
const LOG_WAIT: Duration = Duration::from_secs(2);

/// The last `max` bytes of a regular file and the size of the whole. It never follows a link and
/// never waits on a pipe, because the path comes from the store.
fn tail(path: &Path, max: usize) -> std::io::Result<LogText> {
    use fastgate_base::fs::regular::{self, Refused};
    let mut file = regular::open(path)
        .map_err(|why| match why {
            Refused::NotRegular(kind) => {
                std::io::Error::other(format!("it is not a regular file ({kind})"))
            }
            Refused::TooLong => std::io::Error::other("the log is too long to read"),
            Refused::Failed(error) => error,
        })?
        .ok_or(std::io::ErrorKind::NotFound)?;
    let meta = file.metadata()?;
    let len = meta.len();
    let start = len.saturating_sub(max as u64);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(max);
    file.take(max as u64).read_to_end(&mut bytes)?;
    Ok(LogText {
        text: String::from_utf8_lossy(&bytes).into_owned(),
        whole: len,
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_log_that_is_a_link_or_a_pipe_is_refused_without_waiting() {
        use rustix::fs::{FileType, Mode};
        let dir = tempfile::tempdir().expect("a folder");
        let real = dir.path().join("real.log");
        std::fs::write(&real, "secret\n").expect("write");
        let link = dir.path().join("t.log");
        std::os::unix::fs::symlink(&real, &link).expect("a link");
        assert!(tail(&link, 100).is_err(), "a link is not followed");
        let pipe = dir.path().join("p.log");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &pipe,
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .expect("a pipe");
        let refused = tail(&pipe, 100).expect_err("a pipe is not a log");
        assert!(
            refused.to_string().contains("not a regular file"),
            "{refused}"
        );
    }

    #[test]
    fn a_long_log_gives_its_end_and_the_size_of_the_whole() {
        let dir = tempfile::tempdir().expect("a folder");
        let path = dir.path().join("t.log");
        std::fs::write(&path, "first line\nsecond line\nthird\n").expect("write");
        let end = tail(&path, 14).expect("read");
        assert_eq!((end.text.as_str(), end.whole), ("nd line\nthird\n", 29));
        let all = tail(&path, 1000).expect("read");
        assert_eq!(all.text, "first line\nsecond line\nthird\n");
    }

    #[test]
    fn the_view_sets_a_stored_suggestions_status_by_its_key() {
        use fastgate_tui::Actions;
        let dir = tempfile::tempdir().expect("a folder");
        let located = fastgate_store::Located {
            path: dir.path().join("fastgate"),
            source: fastgate_store::Source::Variable,
        };
        let home = fastgate_store::Home::open(&located).expect("a home");
        let key = "FG6918:test:cli-tests:";
        fastgate_analytics::Store::open(&home)
            .expect("the store")
            .batch(|tx| {
                tx.execute(
                    "INSERT INTO suggestion (project, key, first_ms, last_seen_ms, seen, missing, \
                     status) VALUES ('demo', ?1, 1, 5, 3, 0, 'not-started')",
                    [key],
                )
            })
            .expect("a row");
        let local = Local {
            located: Ok(located),
            stop: Arc::new(Interrupt::manual()),
            watch: crate::commands::update::Watch::new(),
        };
        let to = |status, reason| StatusChoice { status, reason };
        let id = local
            .set_suggestion("demo", key, to("in-progress", None))
            .expect("set");
        assert_eq!(id.len(), 8, "{id}");
        let reader = fastgate_analytics::timings::open_reader_at(&dir.path().join("fastgate"))
            .expect("a reader");
        let reader = reader.expect("the store exists");
        let rows = fastgate_analytics::insights::track::read(&reader, "demo").expect("the rows");
        assert_eq!(rows[0].status.word(), "in-progress");
        // A key the store forgot since the view drew it is kept as a person's choice.
        local
            .set_suggestion("demo", "FG6910:test:api:", to("fixed", None))
            .expect("kept");
        let rows = fastgate_analytics::insights::track::read(&reader, "demo").expect("the rows");
        let kept = rows
            .iter()
            .find(|r| r.key == "FG6910:test:api:")
            .expect("added");
        assert_eq!(kept.status.word(), "fixed");
        let word = local.set_suggestion("demo", key, to("not-addressed", None));
        assert!(word.is_err(), "only a person's statuses are set");
        let silent = local.set_suggestion("demo", key, to("ignored", None));
        assert!(silent.is_err(), "nobody ignores one without a reason");
    }
}
