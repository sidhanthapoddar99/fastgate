//! The live view: a full-screen terminal view of the machine status document. It draws the
//! document and holds no numbers of its own, so it cannot disagree with
//! `fastgate status --machine`. It only reads: a change is always a fastgate command.
//!
//! The state is in `app`, which turns one message after the other into a new state and does no
//! I/O. `pages` turn the document into rows and lines, and `shell` puts them on the screen.
//! `events` and `screen` are the only parts that meet threads and the terminal.

pub mod analysis;
mod app;
mod came;
pub mod catalogue;
mod clean;
mod copy;
mod cx;
mod events;
pub mod export;
mod fmt;
pub mod logo;
mod model;
mod pages;
pub mod projects;
pub mod run;
mod say;
mod screen;
pub mod settings;
pub mod setup;
mod shell;
mod theme;
pub mod updates;
mod widgets;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use pages::Page;
pub use screen::give_back_modes;
// For the test that gives every suggested line to the program's own config reader.
#[doc(hidden)]
pub use theme::{Scheme, Theme};

use fastgate_base::env::VIEW_ENV;
use fastgate_status::Status;
use std::path::Path;
use std::sync::Arc;

/// Where documents come from. It runs on the reader thread.
pub trait Source: Send + 'static {
    /// What needs no wait: the store, the config and the abilities. The view shows it while the
    /// first whole document is read.
    fn first(&mut self) -> Status;
    /// The document now.
    fn status(&mut self) -> Status;
    /// Reads every slow part again at the next look.
    fn refresh(&mut self);
    /// Whether the case lists are read: only while a page shows them, because one read walks
    /// every case the store keeps.
    fn want_cases(&mut self, wanted: bool);
    /// Whether the sums behind Activity are read: only while it shows, because one read adds up
    /// every command the store keeps.
    fn want_activity(&mut self, wanted: bool);
    /// The runs a page shows beside the newest of every project: those of the project it is in, or
    /// the last run of each checkout, and whose runs no list holds.
    fn want_runs(&mut self, wanted: fastgate_status::RunsWanted);
    /// The window of the list of runs the Runs page shows, read at once and again as the store
    /// changes; `None` while no list of runs shows.
    fn want_runs_window(&mut self, ask: Option<fastgate_status::RunsAsk>);
}

/// Where a person says that an entry of Improve stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusChoice<'a> {
    /// `not-started`, `in-progress`, `fixed` or `ignored`.
    pub status: &'a str,
    /// Why, which only `ignored` has.
    pub reason: Option<&'a str>,
}

/// What the view may ask of the program. Everything but `stop_asked` and what takes the
/// terminal runs on a thread of its own, so it may be slow.
pub trait Actions: Send + Sync + 'static {
    /// Save costly compiler work and release idle builds from RAM.
    fn clear_ram(&self) -> Result<u64, String> {
        Err("The RAM cache is unavailable in this view".into())
    }
    /// At most the last `max` bytes of a log, from wherever they begin.
    fn log(&self, path: &Path, max: usize) -> Result<LogText, String>;
    /// Saves the theme and gives back the file it is in.
    fn save_theme(&self, scheme: Scheme) -> Result<String, String>;
    /// Sets where one of `project`'s entries stands, by its key, as a person chose it. It gives back
    /// the entry's short id.
    fn set_suggestion(
        &self,
        project: &str,
        key: &str,
        to: StatusChoice<'_>,
    ) -> Result<String, String>;
    /// Every choice `fastgate setup` offers on this machine, each on what is saved now.
    fn setup_choices(&self) -> Result<Vec<setup::Choice>, String>;
    /// Saves one choice at option `picked` as `fastgate setup` would, and gives back the files
    /// written: none when it was saved so already.
    fn save_setup(&self, key: &str, picked: usize) -> Result<Vec<String>, String>;
    /// Takes these keys out of the home's files, so fastgate's defaults, its recommended options,
    /// hold. It gives back the files written: none when they held no such key.
    fn take_advice(&self, keys: &[String]) -> Result<Vec<String>, String>;
    /// Every setting with its value in each layer, for the project the view was opened in.
    fn settings(&self) -> Result<catalogue::Catalogue, String>;
    /// Checks and saves one setting in one layer's file, keeping the file's comments. A change
    /// that would leave the config unreadable is refused with why, and nothing is written.
    fn save_setting(
        &self,
        layer: catalogue::Layer,
        key: &str,
        change: catalogue::Change,
    ) -> Result<catalogue::Saved, String>;
    /// The text of one of the project's config files, from [`catalogue::Catalogue`]'s `files` or
    /// `sources`; any other path is refused.
    fn config_file(&self, path: &str) -> Result<String, String>;
    /// The coding agents fastgate's skill can be added to, and the commands that add it.
    fn integrations(&self) -> Vec<catalogue::Integration>;
    /// Starts reading the lists of known vulnerabilities again beside the view, and does not wait
    /// for them. The next documents say how far they came.
    fn read_lists(&self) -> Result<(), String>;
    /// The version in use and the newest one known, after a look of its own when a day has passed
    /// and the person allows it.
    fn updates(&self) -> updates::Updates;
    /// Looks for a newer version now.
    fn check_updates(&self) -> Result<updates::Updates, String>;
    /// Puts the newest version in the place of the one in use, and gives back what is in its
    /// place then, as [`Self::replaced`] tells it from there on.
    fn install_update(&self) -> Result<updates::InPlace, String>;
    /// Another version of fastgate that took this program's place since the view started. It is
    /// asked after each document, so while the file there is the one asked last it costs one `stat`.
    fn replaced(&self) -> Option<updates::InPlace>;
    /// Whether the file told last is still the one in this program's place. The screen's thread
    /// asks, so this costs one `stat` and never waits for a program.
    fn still_in_place(&self) -> bool;
    /// Starts the fastgate in this program's place in this process's stead, with the same
    /// arguments, folder and environment, and with `back` in [`VIEW_ENV`], which says where the
    /// person was. It returns only when that could not be done, with why.
    fn restart(&self, back: &str) -> String;
    /// Runs `command`, one that the view shows, where the view's screen was, and comes back once
    /// the person has read what it said. The terminal is in raw mode and stays so. A Ctrl-C ends
    /// the command and not the view. Why it did not do its part, if so.
    fn run_here(&self, command: &str) -> Result<(), String>;
    /// Keeps where the person is for a later view that opens there, in place of what was kept
    /// before. A place that cannot be kept is not worth a word, so it says nothing.
    fn keep_place(&self, place: &str);
    /// Writes one zip of the logs, records and settings in Downloads, telling `step` how far it
    /// got, and gives back the zip.
    fn export(&self, step: &mut dyn FnMut(export::Progress)) -> Result<export::Written, String>;
    /// Every project that fastgate keeps something of here, the one that ran last first.
    /// `measured`: with what each takes, which walks its folders.
    fn projects(&self, measured: bool) -> Result<Vec<projects::Project>, String>;
    /// What removing these projects would take. One that is active stays.
    fn preview_removal(&self, ids: &[String]) -> Result<projects::Removal, String>;
    /// Removes these projects, as a preview showed them. One that is active, ran again since or
    /// could not be removed stays, and the others still go.
    fn remove_projects(&self, shown: &[projects::Going]) -> Result<projects::Removal, String>;
    /// What `fastgate analyze` or `fastgate improve` says, from the functions behind them, or why
    /// it cannot say it.
    fn analyze(&self, ask: &analysis::Ask) -> Result<analysis::Answer, String>;
    /// Someone asked the program to end from outside.
    fn stop_asked(&self) -> bool;
}

/// A log, or its end.
#[derive(Debug, Clone)]
pub struct LogText {
    pub text: String,
    /// How many bytes the whole file has.
    pub whole: u64,
}

/// Opens the view on this terminal until the person quits. The terminal is given back on every
/// way out, a panic included. A `note`, such as why the saved theme could not be read, shows until
/// the first key. `place` is what [`Actions::keep_place`] kept of an earlier view, to open there;
/// a part of it that is not known is left out.
pub fn run(
    source: impl Source,
    actions: Arc<dyn Actions>,
    scheme: Scheme,
    note: Option<String>,
    place: Option<String>,
) -> std::io::Result<()> {
    let mut screen = screen::Owned::enter_with_mouse()?;
    let mut app = app::App::new(app::Start {
        theme: Theme::detect(scheme),
        takes: copy::Takes::detect(),
        home: std::env::home_dir().map(|home| home.to_string_lossy().into_owned()),
        size: screen::size()?,
        note,
    });
    // A restart says it whole and last.
    let back = std::env::var(VIEW_ENV).ok().or(place);
    let effects = back.map_or_else(Vec::new, |back| app.take(app::Msg::CameBack(back)));
    let (mut links, inbox) = events::Links::start(source, actions)?;
    links.perform_all(effects, &mut screen)?;
    events::read_keys(&links)?;
    let started = std::time::Instant::now();
    events::turn(&mut app, &mut screen, &mut links, &inbox, || app::Clock {
        wall_ms: fastgate_base::time::now_ms(),
        steady_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}
