//! Whose runs Analytics reads, and what its tab Compare holds them against.

use crate::app::App;
use crate::app::mode::Step;
use crate::app::trail::Picker;
use crate::model::scope::Depth;
use crate::model::study::{Export, Versions, View};
use crate::pages::Page;
use std::path::PathBuf;

impl App {
    /// Opens the list of exports. Their folder is looked at with each answer, so the list is there
    /// once the first one is.
    pub(super) fn pick_source(&mut self) {
        if !self.on_analytics() {
            return;
        }
        let kept = self.commands().map(|commands| commands.kept);
        let picker = Picker::sources(kept, self.analyses.exports());
        self.step(Step::Pick(picker));
    }

    /// Opens the list of versions, of the runs that the page reads.
    pub(super) fn pick_against(&mut self) {
        if !self.on_analytics() {
            return;
        }
        if self.scope.study.view != View::Compare || !self.scope.opened() {
            self.say("Only the tab Compare holds runs against others.");
            return;
        }
        let export = self.scope.study.export.as_ref().map(|export| &export.path);
        let Some(others) = self.analyses.others(export) else {
            self.say("The versions are still being read.");
            return;
        };
        let picker = Picker::versions(&others.versions, self.scope.look.days);
        self.step(Step::Pick(picker));
    }

    fn on_analytics(&mut self) -> bool {
        let on = self.page == Page::Analytics;
        if !on {
            self.say("Only Analytics reads exports and compares runs.");
        }
        on
    }

    /// The projects of the export in view, for `p`. `None` when no export is.
    pub(super) fn exported(&self) -> Option<Picker> {
        if self.page != Page::Analytics {
            return None;
        }
        let export = self.scope.study.export.as_ref()?;
        let others = self.analyses.others(Some(&export.path));
        Some(Picker::exported(others.map_or(&[], |o| &o.projects)))
    }

    /// Another source has other versions, so what they were compared with goes.
    pub(super) fn read_from(&mut self, export: Option<PathBuf>) {
        let export = export.map(|path| Export {
            path: self.home_in(path),
            project: None,
        });
        let away = export.is_some();
        (self.scope.study.versions, self.scope.study.export) = (None, export);
        // An export has projects of its own, so it opens with all of them as one.
        if away {
            self.open_at(Depth::All);
        }
        self.lead();
    }

    pub(super) fn compare_with(&mut self, versions: Option<Versions>) {
        self.scope.study.versions = versions;
        self.lead();
    }

    /// `~/a.zip` in the home folder, as a shell reads it.
    fn home_in(&self, path: PathBuf) -> PathBuf {
        let in_home = path.strip_prefix("~").map(PathBuf::from).ok();
        match (in_home, &self.home) {
            (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
            _ => path,
        }
    }
}
