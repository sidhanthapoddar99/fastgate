//! The real view in this terminal over the moving story, for a person to try it with data in it:
//!
//! `cargo test -p fastgate-tui live_story -- --ignored --nocapture`
//!
//! Each second shows the timeline's next document, and after its last second it begins again.
//! Logs and the help for keys are not there, and a pick of setup is kept in memory only.
//! A look finds a newer fastgate, and its install is pretended. `q` quits.

use super::timeline;
use crate::updates::Updates;
use crate::{Actions, LogText, Scheme, Source};
use fastgate_status::Status;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

    fn want_runs(&mut self, _: fastgate_status::RunsWanted) {}
    fn want_runs_window(&mut self, _: Option<fastgate_status::RunsAsk>) {}
}

/// Saves nothing to disk. Setup's picks are kept in memory, so the story shows them.
struct Nothing {
    choices: std::sync::Mutex<Vec<crate::setup::Choice>>,
    settings: std::sync::Mutex<crate::catalogue::Catalogue>,
    updates: super::Answers,
    projects: std::sync::Mutex<super::projects::Machine>,
}

impl Actions for Nothing {
    fn run_here(&self, _: &str) -> Result<(), String> {
        Err("nothing runs here".into())
    }
    fn log(&self, _: &Path, _: usize) -> Result<LogText, String> {
        Err("the story has no logs".to_owned())
    }

    fn save_theme(&self, _: Scheme) -> Result<String, String> {
        Err("the story saves nothing".to_owned())
    }

    fn set_suggestion(
        &self,
        _: &str,
        _: &str,
        _: crate::StatusChoice<'_>,
    ) -> Result<String, String> {
        Err("the story saves nothing".to_owned())
    }

    fn setup_choices(&self) -> Result<Vec<crate::setup::Choice>, String> {
        Ok(fastgate_base::sync::lock(&self.choices).clone())
    }

    fn settings(&self) -> Result<crate::catalogue::Catalogue, String> {
        Ok(fastgate_base::sync::lock(&self.settings).clone())
    }

    fn save_setting(
        &self,
        layer: crate::catalogue::Layer,
        key: &str,
        change: crate::catalogue::Change,
    ) -> Result<crate::catalogue::Saved, String> {
        let mut settings = fastgate_base::sync::lock(&self.settings);
        super::catalogue::save(&mut settings, layer, key, change)
    }

    fn config_file(&self, path: &str) -> Result<String, String> {
        super::catalogue::text(path)
    }

    fn integrations(&self) -> Vec<crate::catalogue::Integration> {
        super::catalogue::integrations()
    }

    fn read_lists(&self) -> Result<(), String> {
        Err("the story asks no network".to_owned())
    }

    fn updates(&self) -> Updates {
        self.updates.known.clone()
    }

    fn check_updates(&self) -> Result<Updates, String> {
        std::thread::sleep(Duration::from_secs(1));
        Ok(super::updates::newer())
    }

    fn install_update(&self) -> Result<crate::updates::InPlace, String> {
        std::thread::sleep(Duration::from_secs(2));
        Ok(super::placed(1))
    }

    fn export(
        &self,
        step: &mut dyn FnMut(crate::export::Progress),
    ) -> Result<crate::export::Written, String> {
        for done in [400, 800, 1_200] {
            std::thread::sleep(Duration::from_millis(500));
            step(crate::export::Progress {
                part: "run-logs".into(),
                done,
                of: 1_200,
            });
        }
        Ok(super::story::exported())
    }

    fn save_setup(&self, key: &str, picked: usize) -> Result<Vec<String>, String> {
        let mut choices = fastgate_base::sync::lock(&self.choices);
        let choice = choices.iter_mut().find(|c| c.key == key);
        let choice = choice.ok_or_else(|| format!("the story offers no {key}"))?;
        if choice.picked == picked {
            return Ok(Vec::new());
        }
        choice.picked = picked;
        Ok(vec![super::choices::FILE.to_owned()])
    }

    fn take_advice(&self, keys: &[String]) -> Result<Vec<String>, String> {
        let mut choices = fastgate_base::sync::lock(&self.choices);
        for choice in choices.iter_mut().filter(|c| keys.contains(&c.key)) {
            choice.picked = choice.recommended;
        }
        let mut settings = fastgate_base::sync::lock(&self.settings);
        for key in keys {
            let remove = crate::catalogue::Change::Remove;
            let global = crate::catalogue::Layer::Global;
            drop(super::catalogue::save(&mut settings, global, key, remove));
        }
        Ok(vec![super::choices::FILE.to_owned()])
    }

    fn projects(&self, measured: bool) -> Result<Vec<crate::projects::Project>, String> {
        fastgate_base::sync::lock(&self.projects).list(measured)
    }

    fn preview_removal(&self, ids: &[String]) -> Result<crate::projects::Removal, String> {
        std::thread::sleep(Duration::from_secs(1));
        fastgate_base::sync::lock(&self.projects).preview(ids)
    }

    fn remove_projects(
        &self,
        shown: &[crate::projects::Going],
    ) -> Result<crate::projects::Removal, String> {
        std::thread::sleep(Duration::from_secs(1));
        fastgate_base::sync::lock(&self.projects).remove(shown)
    }

    /// As long as a store of many runs takes.
    fn analyze(&self, ask: &crate::analysis::Ask) -> Result<crate::analysis::Answer, String> {
        std::thread::sleep(Duration::from_millis(400));
        super::analyses::Runs::default().answer(ask)
    }

    fn stop_asked(&self) -> bool {
        false
    }

    fn replaced(&self) -> Option<crate::updates::InPlace> {
        None
    }

    fn still_in_place(&self) -> bool {
        true
    }

    fn keep_place(&self, _: &str) {}
    fn restart(&self, _: &str) -> String {
        "this view runs on a stage".to_owned()
    }
}

#[test]
#[ignore = "opens the view in this terminal for a person"]
fn live_story() {
    let story = Story {
        started: Instant::now(),
    };
    let actions = Nothing {
        choices: std::sync::Mutex::new(super::choices::all()),
        settings: std::sync::Mutex::new(super::catalogue::story()),
        updates: super::Answers::default(),
        projects: std::sync::Mutex::new(super::projects::machine()),
    };
    crate::run(story, Arc::new(actions), Scheme::Violet, None, None).expect("the view ran");
}
