//! Each row's key, which keeps it selected as the page changes, and the words `/` looks in.

use super::{files, projects, storage, updates};
use crate::catalogue::Entry;
use crate::cx::Cx;
use crate::pages::setup::{Place, QUIET, REMOTE, Setup, detail};
use crate::pages::{Item, RowKey};
use fastgate_status::Switch;

impl Setup {
    pub(in crate::pages::setup) fn item(
        &self,
        cx: &Cx<'_>,
        (place, group): (Place, usize),
    ) -> Item {
        let (key, find) = match place {
            Place::Ability(at) => {
                let a = &self.abilities[at];
                let find = format!("{} {} {}", detail::word(a.state), a.title, a.how);
                (RowKey(format!("ability:{}", a.name)), find)
            }
            Place::Folded => {
                let on = self.abilities.iter().filter(|a| a.state == Switch::On);
                let find: String = on.map(|a| format!(" {} {}", a.title, a.how)).collect();
                (RowKey("ability:on".into()), format!("on{find}"))
            }
            Place::Theme => {
                let find = format!("look theme colour color {}", cx.theme.scheme.name());
                (RowKey("theme".into()), find)
            }
            Place::Choice(at) => {
                let c = &self.choices[at];
                let find = format!("{} {} {} {}", c.title, c.short, c.key, c.picked_label());
                (RowKey(format!("choice:{}", c.key)), find)
            }
            Place::Entry(at) => {
                let entry = &self.entries[at];
                (RowKey::setting(&entry.key), self.find(cx, entry))
            }
            Place::Source(at) => {
                let s = &self.sources[at];
                let find = format!(
                    "{} {} {}",
                    files::path(self, cx, s),
                    s.role,
                    s.keys.join(" ")
                );
                (RowKey::file(&s.file), find)
            }
            Place::Project(at) => {
                let id = &cx.projects.all()[at].project;
                (RowKey::project(id), projects::find(self, cx, place))
            }
            _ => self.note_item(cx, place),
        };
        Item {
            key,
            group,
            find: find.to_lowercase(),
            vals: Vec::new(),
        }
    }

    /// The key and the words of a row that is not a setting.
    fn note_item(&self, cx: &Cx<'_>, place: Place) -> (RowKey, String) {
        match place {
            Place::Offer => (RowKey("choice:none".into()), "setup choices".into()),
            Place::Said => (RowKey("said".into()), self.said_words().1),
            Place::Problem(at) => {
                let text = &self.problems[at];
                (RowKey(format!("problem:{at}")), format!("! {text}"))
            }
            Place::Fact(at) => (RowKey(format!("fact:{at}")), storage::find(cx, place)),
            Place::Command(at) => (RowKey(format!("command:{at}")), storage::find(cx, place)),
            Place::Look => (RowKey("update:look".into()), updates::find(cx, place)),
            Place::Install => (RowKey("update:install".into()), updates::find(cx, place)),
            Place::Remote => (RowKey("remote".into()), format!("remote {REMOTE}")),
            Place::Quiet => (
                RowKey("experimental".into()),
                format!("experimental {QUIET}"),
            ),
            Place::ProjectSum => (RowKey::projects_sum(), projects::find(self, cx, place)),
            Place::NoProjects => (
                RowKey("projects:none".into()),
                projects::find(self, cx, place),
            ),
            Place::ChooseTemporary => (
                RowKey("projects:temporary".into()),
                projects::find(self, cx, place),
            ),
            Place::RemoveProjects => (RowKey::remove_projects(), projects::find(self, cx, place)),
            _ => (RowKey(String::new()), String::new()),
        }
    }

    /// What `/` looks in: the key, the group, its values and where they come from.
    fn find(&self, cx: &Cx<'_>, entry: &Entry) -> String {
        let mut find = format!("{} {}", entry.key, entry.group);
        if updates::is_daily(self.shelf, entry) {
            find.push_str(&format!(" {} {}", updates::HEADING, updates::DAILY));
        }
        for held in &entry.set {
            let value = crate::catalogue::readable(&entry.key, &held.value);
            let from = self.from(cx, held);
            find.push_str(&format!(" {value} {from}"));
        }
        find
    }
}
