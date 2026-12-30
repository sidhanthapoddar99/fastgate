//! The checks that follow the rungs, even when every rung reused its pass.

use super::{Judged, Report, secrets};
use crate::commands::vulnerabilities::Project;
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{Level, Loaded};

impl Report {
    pub(in crate::commands::gate) fn judge_change(
        &mut self,
        home: &Home,
        project: &ProjectId,
        loaded: &Loaded,
    ) {
        if self.was_interrupted() {
            return;
        }
        let packages = Project::of(home, loaded, Some(project));
        let check = || packages.judge(None);
        if loaded.config.secrets.level == Level::Off {
            fastgate_secrets::kept::forget(home, &loaded.root, project.as_str());
            self.packages = Some(check());
            return;
        }
        let keys = || secrets::judge(home, project, loaded);
        let (keys, packages) = fastgate_base::parallel::along(keys, check);
        self.secrets = Some(keys);
        self.packages = Some(packages);
    }

    /// Tests alone answer for the tests alone.
    pub(super) fn with_checks(&self, ladder: u8) -> u8 {
        if self.mode == "test" {
            return ladder;
        }
        self.side_checks()
            .fold(ladder, |exit, (_, judged)| judged.exit(exit))
    }

    pub(super) fn side_checks(&self) -> impl Iterator<Item = (&'static str, &Judged)> {
        let checks = [
            ("vulnerabilities", &self.packages),
            ("secrets", &self.secrets),
        ];
        checks
            .into_iter()
            .filter_map(|(key, judged)| Some((key, judged.as_ref()?)))
    }
}
