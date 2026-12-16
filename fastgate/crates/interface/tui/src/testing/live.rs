//! The real view in this terminal over the moving story, for a person to try it with data in it:
//!
//! `cargo test -p fastgate-tui live_story -- --ignored --nocapture`
//!
//! Each second shows the timeline's next document, and after its last second it begins again.
//! Logs and the help for keys are not there, and a theme is not saved. `q` quits.

use super::timeline;
use crate::{Actions, LogText, Scheme, Source};
use fastgate_status::Status;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

struct Story {
    started: Instant,
}

impl Source for Story {
    fn first(&mut self) -> Status {
        timeline::at(0)
    }

    fn status(&mut self) -> Status {
        let second = self.started.elapsed().as_secs() % (timeline::SECONDS + 1);
        timeline::at(second)
    }

    fn refresh(&mut self) {}

    fn want_cases(&mut self, _: bool) {}

    fn want_activity(&mut self, _: bool) {}
}

struct Nothing;

impl Actions for Nothing {
    fn log(&self, _: &Path, _: usize) -> Result<LogText, String> {
        Err("the story has no logs".to_owned())
    }

    fn about(&self, _: &str) -> Result<String, String> {
        Err("the story has no config".to_owned())
    }

    fn save_theme(&self, _: Scheme) -> Result<String, String> {
        Err("the story saves nothing".to_owned())
    }

    fn stop_asked(&self) -> bool {
        false
    }
}

#[test]
#[ignore = "opens the view in this terminal for a person"]
fn live_story() {
    let story = Story {
        started: Instant::now(),
    };
    crate::run(story, Arc::new(Nothing), Scheme::Violet, None).expect("the view ran");
}
