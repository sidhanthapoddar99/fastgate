//! What the loop meets in a test: a source, a screen and the hands of a person.

use super::super::*;
use crate::LogText;
use crate::app::Start;
use crate::copy::Takes;
use crate::shell;
use crate::testing::{NOW, story};
use crate::theme::Theme;
use crate::updates::Updates;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Gives the story until it is told to panic.
pub(super) struct Stories {
    pub(super) read: Arc<AtomicU32>,
    panics_at: u32,
}

impl Source for Stories {
    fn first(&mut self) -> Status {
        self.status()
    }
    fn status(&mut self) -> Status {
        let n = self.read.fetch_add(1, Ordering::Relaxed);
        assert!(n < self.panics_at, "this reader ends here on purpose");
        story()
    }
    fn refresh(&mut self) {}
    fn want_cases(&mut self, _: bool) {}
    fn want_activity(&mut self, _: bool) {}
    fn want_runs_of(&mut self, _: Option<String>) {}
}

#[derive(Default)]
pub(super) struct Does {
    pub(super) stop: AtomicBool,
    pub(super) saved: AtomicU32,
    pub(super) installed: AtomicU32,
}

impl Actions for Does {
    fn log(&self, _: &Path, _: usize) -> Result<LogText, String> {
        Err("no log here".into())
    }
    fn about(&self, _: &str) -> Result<String, String> {
        Ok("What it does.".into())
    }
    fn save_theme(&self, _: Scheme) -> Result<String, String> {
        std::thread::sleep(Duration::from_millis(100));
        self.saved.fetch_add(1, Ordering::Relaxed);
        Ok("tui.toml".into())
    }
    fn setup_choices(&self) -> Result<Vec<crate::setup::Choice>, String> {
        Ok(Vec::new())
    }
    fn save_setup(&self, _: &str, _: usize) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn settings(&self) -> Result<crate::catalogue::Catalogue, String> {
        Ok(crate::catalogue::Catalogue::default())
    }
    fn save_setting(
        &self,
        _: crate::catalogue::Layer,
        _: &str,
        _: crate::catalogue::Change,
    ) -> Result<crate::catalogue::Saved, String> {
        Err("the world saves nothing".to_owned())
    }
    fn config_file(&self, path: &str) -> Result<String, String> {
        crate::testing::catalogue::text(path)
    }

    fn integrations(&self) -> Vec<crate::catalogue::Integration> {
        Vec::new()
    }
    fn updates(&self) -> Updates {
        crate::testing::newer()
    }
    fn check_updates(&self) -> Result<Updates, String> {
        Ok(crate::testing::newer())
    }
    /// Longer than a save may hold up the end.
    fn export(
        &self,
        _: &mut dyn FnMut(crate::export::Progress),
    ) -> Result<crate::export::Written, String> {
        Err("this world keeps no logs".into())
    }

    fn install_update(&self) -> Result<String, String> {
        std::thread::sleep(SAVING + Duration::from_millis(200));
        self.installed.fetch_add(1, Ordering::Relaxed);
        Ok("0.1.231".into())
    }
    fn stop_asked(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Keeps each frame as text, and does what the test says after each.
pub(super) struct Frames<F: FnMut(&str)> {
    pub(super) frames: Vec<String>,
    pub(super) sent: Vec<String>,
    after: F,
}

impl<F: FnMut(&str)> Screen for Frames<F> {
    fn draw(&mut self, app: &App) -> std::io::Result<()> {
        let area = Rect::new(0, 0, 120, 40);
        let mut buffer = Buffer::empty(area);
        shell::draw(app, &mut buffer);
        let text = (0..40).map(|y| {
            let row = (0..120)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>();
            row.trim_end().to_owned() + "\n"
        });
        let text: String = text.collect();
        (self.after)(&text);
        self.frames.push(text);
        Ok(())
    }
    fn stop(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn send(&mut self, codes: &str) -> std::io::Result<()> {
        self.sent.push(codes.to_owned());
        Ok(())
    }
}

pub(super) fn app() -> App {
    App::new(Start {
        theme: Theme::plain(Scheme::Violet),
        takes: Takes::Maybe,
        home: None,
        size: (120, 40),
        note: None,
    })
}

pub(super) fn pressed(code: KeyCode) -> Mail {
    Mail::Said(Msg::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

pub(super) fn key(c: char) -> Mail {
    pressed(KeyCode::Char(c))
}

/// What a test acts through while the view runs.
pub(super) struct Hands {
    pub(super) mail: Sender<Mail>,
    pub(super) slot: Slot,
    pub(super) does: Arc<Does>,
}

impl Hands {
    pub(super) fn press(&self, c: char) {
        self.mail.send(key(c)).expect("the loop listens");
    }
}

pub(super) struct Played {
    pub(super) ended: std::io::Result<()>,
    pub(super) frames: Vec<String>,
    pub(super) sent: Vec<String>,
    pub(super) read: u32,
    pub(super) actions: Arc<Does>,
}

/// Runs the loop. `after` sees each frame and can send keys, as a person does. `clock` gets the
/// real time since the start.
pub(super) fn play(
    panics_at: u32,
    after: impl FnOnce(Hands) -> Box<dyn FnMut(&str)>,
    clock: impl Fn(Duration) -> Clock,
) -> Played {
    let (read, actions) = (Arc::new(AtomicU32::new(0)), Arc::new(Does::default()));
    let source = Stories {
        read: Arc::clone(&read),
        panics_at,
    };
    let shared = Arc::clone(&actions);
    let (mut links, inbox) = Links::start(source, shared).expect("threads start");
    let hands = Hands {
        mail: links.mail.clone(),
        slot: Arc::clone(&links.slot),
        does: Arc::clone(&actions),
    };
    let mut screen = Frames {
        frames: Vec::new(),
        sent: Vec::new(),
        after: after(hands),
    };
    let start = Instant::now();
    let ended = turn(&mut app(), &mut screen, &mut links, &inbox, || {
        clock(start.elapsed())
    });
    Played {
        ended,
        frames: screen.frames,
        sent: screen.sent,
        read: read.load(Ordering::Relaxed),
        actions,
    }
}

/// As fast as real time.
pub(super) fn real(passed: Duration) -> Clock {
    let ms = u64::try_from(passed.as_millis()).expect("a short test");
    Clock {
        wall_ms: NOW as u64 + ms,
        steady_ms: ms,
    }
}
