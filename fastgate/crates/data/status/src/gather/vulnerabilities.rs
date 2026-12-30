use crate::{Part, ProjectVulnerabilities, Shared, Vulnerabilities, VulnerabilityList};
use fastgate_analytics::store::StoreStamp;
use fastgate_store::{Home, Located, Source};
use fastgate_vulnerabilities as found;
use fastgate_workspace::config::keys::skip::EndDate;
use fastgate_workspace::config::keys::vulnerabilities::GlobalVulnerabilitiesSection;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

/// How often a view looks whether a check or a refresh wrote.
const LOOK: Duration = Duration::from_secs(10);
/// How long an answer holds when nothing wrote: a list gets old and an accepted finding's day
/// comes without a write.
const HOLDS: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub(super) struct Reader(Option<Kept>);

struct Kept {
    looked: Instant,
    read: Instant,
    from: Option<From>,
    part: Part<Shared<Vulnerabilities>>,
}

/// What an answer was made from.
#[derive(PartialEq)]
struct From {
    table: StoreStamp,
    set: GlobalVulnerabilitiesSection,
}

impl Reader {
    pub(super) fn get(
        &mut self,
        home: &Result<PathBuf, String>,
        set: Option<&Result<GlobalVulnerabilitiesSection, String>>,
        now: Instant,
        at_ms: u64,
    ) -> Part<Shared<Vulnerabilities>> {
        if let Some(kept) = &self.0
            && now.saturating_duration_since(kept.looked) < LOOK
        {
            return kept.part.clone();
        }
        let (from, part) = match open(home, set) {
            Err(why) => (None, Part::Unknown { why }),
            Ok(None) => (None, none().map(Shared::from)),
            Ok(Some((home, from))) => {
                if let Some(kept) = &mut self.0
                    && kept.from.as_ref() == Some(&from)
                    && now.saturating_duration_since(kept.read) < HOLDS
                {
                    kept.looked = now;
                    return kept.part.clone();
                }
                let part = read(&home, &from.set, at_ms).map(Shared::from);
                (Some(from), part)
            }
        };
        self.0 = Some(Kept {
            looked: now,
            read: now,
            from,
            part: part.clone(),
        });
        part
    }
}

/// The home and what its answer comes from now, or `None` before there is a home.
fn open(
    home: &Result<PathBuf, String>,
    set: Option<&Result<GlobalVulnerabilitiesSection, String>>,
) -> Result<Option<(Home, From)>, String> {
    let located = Located {
        path: home.clone()?,
        source: Source::Default,
    };
    let Some(home) = Home::existing(&located).map_err(|fault| fault.cause.clone())? else {
        return Ok(None);
    };
    let set = set.cloned().unwrap_or_else(|| Ok(Default::default()))?;
    let table = StoreStamp::of(&found::Table::file(&home)).map_err(|e| e.to_string())?;
    Ok(Some((home, From { table, set })))
}

fn read(home: &Home, set: &GlobalVulnerabilitiesSection, at_ms: u64) -> Part<Vulnerabilities> {
    if !set.enabled {
        return Part::None {
            why: "this machine checks no project: write `vulnerabilities: { enabled: true }` in \
                  `~/.fastgate/fastgate.yaml`"
                .into(),
        };
    }
    let Some(today) = EndDate::at(SystemTime::now()) else {
        return Part::Unknown {
            why: "this machine's clock names no day".into(),
        };
    };
    let every = found::Every(set.refresh_days);
    match found::projects(home, every, at_ms, &today.to_string()) {
        Err(why) => Part::Unknown { why },
        Ok(machine) if machine.projects.is_empty() && machine.lists.is_empty() => none(),
        Ok(machine) => Part::Read(Vulnerabilities {
            projects: (machine.projects.into_iter())
                .map(ProjectVulnerabilities::from)
                .collect(),
            lists: (machine.lists.into_iter())
                .map(VulnerabilityList::from)
                .collect(),
            refresh_days: set.refresh_days,
            read_at_ms: at_ms,
        }),
    }
}

fn none() -> Part<Vulnerabilities> {
    Part::None {
        why: "no project's packages were checked yet: `fastgate run` and `fastgate \
              vulnerabilities` check them"
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PackageAction, PackageVerdict, Severity};
    use fastgate_vulnerabilities::testing::{Osv, record};
    use fastgate_vulnerabilities::{Language, Policy, When, check, note, refresh};
    use std::path::Path;

    const LOCK: &str = "version = 4\n[[package]]\nname = \"web\"\nversion = \"1.0.0\"\n\
        source = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

    fn checked(home: &Home, root: &Path) {
        std::fs::write(root.join("Cargo.lock"), LOCK).unwrap();
        let checked = check(home, root, &["Cargo.lock".to_owned()], |_| false).unwrap();
        let now = fastgate_base::time::now_ms();
        let name = || Some("demo".to_owned());
        note(home, root, name, &checked, &Policy::default(), now);
    }

    fn read_list(home: &Home) {
        let osv = Osv::new();
        osv.put(
            Language::Rust,
            record("GHSA-1", Language::Rust, "web", "1.2.0", 1),
        );
        refresh(
            home,
            &found::Source::at(&osv.serve()),
            &[],
            false,
            When::Now,
        )
        .unwrap();
    }

    fn update(project: &ProjectVulnerabilities) {
        let [step] = project.steps.as_slice() else {
            panic!("expected one step, got {:?}", project.steps);
        };
        assert_eq!(step.act, PackageAction::Update);
        assert_eq!(step.lockfile, "Cargo.lock");
        assert_eq!(step.command.as_deref(), Some("cargo update web@1.0.0"));
        assert_eq!(step.packages[0].to.as_deref(), Some("1.2.0"));
        assert_eq!((step.findings, step.severity), (1, Some(Severity::High)));

        let mut old = serde_json::to_value(project).unwrap();
        old.as_object_mut().unwrap().remove("steps");
        let read: ProjectVulnerabilities = serde_json::from_value(old).unwrap();
        assert!(read.steps.is_empty());
        assert_eq!(read.findings, project.findings);
    }

    #[test]
    fn a_view_shows_a_new_finding_without_a_new_check_and_reads_only_what_changed() {
        let (dir, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let home = Home::fixture(dir.path().join("home"));
        let at = Ok(home.root().to_owned());
        let (began, now_ms) = (Instant::now(), fastgate_base::time::now_ms());
        let mut reader = Reader::default();
        let on = Ok(GlobalVulnerabilitiesSection::default());
        let mut after = |looks: u32| {
            let now_ms = now_ms + u64::from(looks);
            reader.get(&at, Some(&on), began + LOOK * looks, now_ms)
        };
        assert!(matches!(after(0), Part::None { .. }));
        checked(&home, root.path());
        assert!(
            matches!(after(0), Part::None { .. }),
            "it looks again later"
        );
        let first = after(1);
        let project = &first.read().expect("read").projects[0];
        assert_eq!(project.verdict, PackageVerdict::Unknown, "no list yet");
        assert!(project.steps.is_empty());
        assert_eq!(after(2), first, "nothing wrote, so nothing is read");
        read_list(&home);
        let part = after(3);
        let project = &part.read().expect("read").projects[0];
        assert_eq!(project.verdict, PackageVerdict::Passed);
        assert_eq!(project.open().next().expect("a finding").ids, ["GHSA-1"]);
        update(project);
        let off = Ok(GlobalVulnerabilitiesSection {
            enabled: false,
            ..on.clone().unwrap()
        });
        let part = reader.get(&at, Some(&off), began + LOOK * 4, now_ms);
        assert!(part.why().expect("off").contains("checks no project"));
    }

    #[test]
    fn a_table_that_cannot_be_read_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::fixture(dir.path().join("home"));
        let file = found::Table::file(&home);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "not a table").unwrap();
        let part = Reader::default().get(&Ok(home.root().to_owned()), None, Instant::now(), 1);
        assert!(matches!(part, Part::Unknown { .. }), "{part:?}");
    }
}
