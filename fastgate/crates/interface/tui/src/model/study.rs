//! How a person looks at Analytics: its tab, what Compare holds the runs against, and whose runs
//! it reads. It stays when they leave the page. From it comes the command whose answer the page
//! shows, word for word.

use super::look::Days;
use super::time::Time;
use crate::analysis::Ask;
use std::path::PathBuf;

/// The tabs of the page, in the order `v` turns them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Summary,
    Compare,
    Waits,
    Reuse,
    Failures,
}

impl View {
    pub(crate) const ALL: [Self; 5] = [
        Self::Summary,
        Self::Compare,
        Self::Waits,
        Self::Reuse,
        Self::Failures,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Compare => "Compare",
            Self::Waits => "Waits",
            Self::Reuse => "Reuse",
            Self::Failures => "Failures",
        }
    }

    /// What the tab answers.
    pub(crate) fn question(self) -> &'static str {
        match self {
            Self::Summary => "Where did the time of the runs go, and what took the most of it?",
            Self::Compare => "Did it get faster, and which check or command did?",
            Self::Waits => "What did the runs wait for, and did the machine hold them back?",
            Self::Reuse => "Why did checks run though an earlier pass could have answered?",
            Self::Failures => "Which causes stopped the runs, and which checks were red and green?",
        }
    }

    /// The word of `fastgate analyze` whose answer the tab shows.
    fn word(self) -> Option<&'static str> {
        match self {
            Self::Summary => None,
            Self::Compare => Some("compare"),
            Self::Waits => Some("machine"),
            Self::Reuse => Some("reuse"),
            Self::Failures => Some("failures"),
        }
    }
}

/// Two versions of fastgate, the earlier one first.
pub(crate) type Versions = (String, String);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Study {
    pub(crate) view: View,
    /// The versions that Compare holds against each other, over every kept run. `None`: the days
    /// in view against as many days before them.
    pub(crate) versions: Option<Versions>,
    /// The export that is read. `None`: the runs of this machine.
    pub(crate) export: Option<Export>,
}

/// An export from this machine or another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Export {
    pub(crate) path: PathBuf,
    /// The one of its projects that is in view. The project the other pages show is none of its.
    pub(crate) project: Option<String>,
}

impl Study {
    /// The project of the export in view, or every one of them. Without an export it means nothing.
    pub(crate) fn of_export(&mut self, project: Option<String>) {
        if let Some(export) = &mut self.export {
            export.project = project;
        }
    }

    /// What one fastgate tells the next of it, as [`Page::handed_name`]: names that both sides
    /// spell the same.
    ///
    /// [`Page::handed_name`]: crate::pages::Page::handed_name
    pub(crate) fn handed(&self) -> Vec<(&'static str, String)> {
        let mut said = vec![("analytics", self.view.name().to_lowercase())];
        if let Some((before, after)) = &self.versions {
            said.push(("against", format!("{before} {after}")));
        }
        if let Some(export) = &self.export {
            said.push(("export", export.path.to_string_lossy().into_owned()));
            said.extend(export.project.clone().map(|id| ("export-project", id)));
        }
        said
    }

    /// The same from what was told. A name or a value that is not known changes nothing.
    pub(crate) fn of_handed<'a>(said: impl Fn(&str) -> Option<&'a str>) -> Self {
        let named = |view: &View| said("analytics") == Some(&*view.name().to_lowercase());
        let versions = said("against").and_then(|said| said.split_once(' '));
        Self {
            view: View::ALL.into_iter().find(named).unwrap_or_default(),
            versions: versions.map(|(before, after)| (before.to_owned(), after.to_owned())),
            export: said("export").map(|path| Export {
                path: PathBuf::from(path),
                project: said("export-project").map(str::to_owned),
            }),
        }
    }

    /// The versions, on the tab that compares.
    pub(crate) fn compares(&self) -> Option<&Versions> {
        let versions = self.versions.as_ref();
        versions.filter(|_| self.view == View::Compare)
    }

    /// What the page asks for: the words after `fastgate analyze`, all of them, so the command
    /// gives the same answer in any folder.
    pub(crate) fn ask(&self, project: Option<&str>, days: Days, time: &Time) -> Ask {
        let mut words: Vec<String> = self.view.word().map(str::to_owned).into_iter().collect();
        let mut say = |name: &str, value: &[&str]| {
            words.push(name.to_owned());
            words.extend(value.iter().map(|value| (*value).to_owned()));
        };
        match self.compares() {
            Some((before, after)) => say("--fastgate", &[before, after]),
            None => say("--since", &[&self.since(days, time)]),
        }
        match project {
            Some(project) => say("--project", &[project]),
            None => say("--all-projects", &[]),
        }
        if let Some(export) = &self.export {
            say("--from", &[&export.path.to_string_lossy()]);
        }
        Ask::Analyze(words)
    }

    /// Today is the day of the calendar. An export ends when its last run did, so there it is the
    /// last 24 hours before that.
    fn since(&self, days: Days, time: &Time) -> String {
        let day = time.day_of(0).filter(|_| self.export.is_none());
        match days {
            Days::Today => day.unwrap_or_else(|| "24h".to_owned()),
            _ => format!("{}d", days.count()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(study: &Study, project: Option<&str>, days: Days) -> String {
        let doc = crate::testing::story();
        match study.ask(project, days, &Time::of(&doc)) {
            Ask::Analyze(words) => words.join(" "),
            Ask::Improve { .. } => panic!("Analytics asks for an analysis"),
        }
    }

    #[test]
    fn the_page_asks_with_the_words_of_the_command() {
        let study = |view, versions: Option<(&str, &str)>, export: Option<&str>| Study {
            view,
            versions: versions.map(|(a, b)| (a.to_owned(), b.to_owned())),
            export: export.map(|path| Export {
                path: PathBuf::from(path),
                project: None,
            }),
        };
        let pair = Some(("0.7.0", "0.7.1"));
        let asked = [
            (
                study(View::Summary, pair, None),
                None,
                Days::Week,
                "--since 7d --all-projects",
            ),
            (
                study(View::Compare, None, None),
                Some("shop"),
                Days::Month,
                "compare --since 30d --project shop",
            ),
            (
                study(View::Compare, pair, None),
                None,
                Days::Week,
                "compare --fastgate 0.7.0 0.7.1 --all-projects",
            ),
            (
                study(View::Waits, None, Some("a.zip")),
                None,
                Days::Today,
                "machine --since 24h --all-projects --from a.zip",
            ),
            (
                study(View::Reuse, None, None),
                None,
                Days::Kept,
                "reuse --since 365d --all-projects",
            ),
            (
                study(View::Failures, None, None),
                None,
                Days::Today,
                "failures --since 2026-12-12 --all-projects",
            ),
        ];
        for (study, project, days, said) in asked {
            assert_eq!(words(&study, project, days), said);
        }
    }
}
