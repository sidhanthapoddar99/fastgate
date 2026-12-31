//! Vulnerabilities as a person sees it.

mod keys;

use crate::app::{Effect, Work};
use crate::pages::Page;
use crate::testing::{Stage, blank, committed, fits, fresh, story};
use fastgate_status::{Part, Status, Vulnerabilities};

const HARBOR: &str = "harbor-3c1d2e4f5a6b";
/// No digit opens the page: it is the one after Improve.
const OPEN: &str = "8 esc tab enter";

fn seen(doc: &mut Status) -> &mut Vulnerabilities {
    match &mut doc.vulnerabilities {
        Part::Read(seen) => seen,
        _ => panic!("the story has packages"),
    }
}

/// The page over `doc`, of every project or of the one of this name, after these keys.
fn stage(doc: Status, project: Option<&str>, keys: &str, size: (u16, u16)) -> Stage {
    let mut s = Stage::new(doc);
    s.styled(size.0, size.1);
    s.press(OPEN);
    assert_eq!(s.app().page, Page::Vulnerabilities);
    if let Some(name) = project {
        s.press(&format!(">{name}"));
    }
    s.press(keys);
    s
}

fn at(doc: Status, project: Option<&str>, keys: &str, size: (u16, u16)) -> String {
    stage(doc, project, keys, size).screen(size.0, size.1)
}

const WIDE: (u16, u16) = (160, 48);

#[test]
fn a_project_nobody_checked_has_no_numbers() {
    let mut doc = story();
    seen(&mut doc).projects.retain(|p| p.project != HARBOR);
    // Its last check went while it was open: the list of projects has no row of it.
    let mut s = stage(story(), Some("harbor"), "", (120, 40));
    s.document(doc);
    let screen = s.screen(120, 40);
    let tiles = screen
        .lines()
        .skip_while(|l| !l.contains("╭ Open findings"));
    let tiles: Vec<&str> = tiles.take(3).collect();
    let tiles = tiles.join("\n");
    assert!(!tiles.contains(" 0 "), "{tiles}");
    let none = ["none checked", "no project was checked"].map(|w| tiles.matches(w).count());
    assert_eq!(none.iter().sum::<usize>(), 3, "{tiles}");
    assert!(screen.contains("harbor was not checked yet"), "{screen}");
}

#[test]
fn the_committed_screens() {
    let one = Some("harbor");
    let mut off = keys::off();
    seen(&mut off).projects.clear();
    off.vulnerabilities = Part::None {
        why: "this machine checks no project, because `enabled = false`".into(),
    };
    let mut never = story();
    for list in &mut seen(&mut never).lists {
        (list.refreshed_ms, list.error) = (None, None);
    }
    let mut screens = vec![
        ("every project at 80 by 24", at(story(), None, "", (80, 24))),
        (
            "every project at 120 by 40",
            at(story(), None, "", (120, 40)),
        ),
        ("every project at 160 by 48", at(story(), None, "", WIDE)),
        ("one project at 80 by 24", at(story(), one, "", (80, 24))),
        ("one project at 120 by 40", at(story(), one, "", (120, 40))),
        ("one project at 160 by 48", at(story(), one, "", WIDE)),
        ("a package to raise", at(story(), one, "down", (120, 40))),
        ("no fix yet", at(story(), one, "down down", (120, 40))),
        (
            "what could not be checked",
            at(story(), one, "end up up", (120, 40)),
        ),
        ("an accepted finding", at(story(), one, "end up", (120, 40))),
        ("the lists were never read", at(never, None, "", (120, 40))),
        (
            "a machine that checks nothing",
            at(off, None, "", (120, 40)),
        ),
        ("the help", at(story(), None, "?", WIDE)),
    ];
    screens.extend(keys::screens());
    let names = screens
        .into_iter()
        .map(|(name, text)| (name.to_owned(), text));
    committed("vulnerabilities", &names.collect::<Vec<_>>());
}

#[test]
fn a_step_whose_version_is_loose_reads_neither_as_safe_nor_as_a_finding() {
    let mut doc = story();
    let projects = &mut seen(&mut doc).projects;
    let harbor = projects.iter_mut().find(|p| p.project == HARBOR);
    let harbor = harbor.expect("harbor");
    let mut loose = harbor.findings[0].clone();
    harbor.steps.clear();
    harbor.unknown.clear();
    (loose.package, loose.version) = ("some/tool".into(), "v4".into());
    loose.lockfile = ".github/workflows/ci.yml".into();
    (loose.certain, loose.loose, loose.red, loose.fixed) = (false, true, false, None);
    loose.named.stands_for = Some("every 4.x".into());
    loose.named.place = Some("line 12".into());
    harbor.findings = vec![loose];
    (harbor.ci_files, harbor.ci_steps) = (4, 28);
    projects.retain(|p| p.project == HARBOR);
    let one = at(doc.clone(), Some("harbor"), "", WIDE);
    for part in ["unknown", "every 4.x", "Only some of the versions", "line 12"] {
        assert!(one.contains(part), "no `{part}` in: {one}");
    }
    let all = at(doc, None, "", WIDE);
    for part in ["some/tool v4", "28 steps in 4 CI files"] {
        assert!(all.contains(part), "no `{part}` in: {all}");
    }
}

#[test]
fn it_fits_at_every_size_in_every_theme() {
    let mut deep = story();
    let projects = &mut seen(&mut deep).projects;
    let harbor = projects.iter_mut().find(|p| p.project == HARBOR);
    let harbor = harbor.expect("harbor");
    harbor.findings[0].package = "@a-long-scope/a-package-with-a-very-long-name".into();
    harbor.findings[0].version = "10.20.30-beta.400+build.5000".into();
    harbor.findings[0].title = "a long title ".repeat(20);
    harbor.steps.clear();
    for doc in [story(), blank(), fresh(), deep] {
        fits(&doc, OPEN);
        fits(&doc, &format!("{OPEN} home enter"));
    }
}

#[test]
fn what_needs_a_person_stands_first() {
    let screen = at(story(), None, "", WIDE);
    assert!(screen.contains("Update 2 packages, ends 2"), "{screen}");
    assert!(screen.contains("3 end with 2 updates"), "{screen}");
    let line = |name: &str| {
        let mut lines = screen.lines().skip_while(|l| !l.contains(" PROJECT "));
        let found = lines.position(|l| l.split('│').nth(3).is_some_and(|l| l.contains(name)));
        found.unwrap_or_else(|| panic!("no {name}:\n{screen}"))
    };
    let order = ["harbor", "notebook", "lumen", "docs-site", "fastgate"].map(line);
    assert!(order.is_sorted(), "{order:?}\n{screen}");
}

#[test]
fn nothing_unknown_reads_as_safe() {
    let lumen = at(story(), Some("lumen"), "", WIDE);
    assert!(lumen.contains("never read here"), "{lumen}");
    assert!(!lumen.contains("No known vulnerability"), "{lumen}");
    let mut one = story();
    let harbor = seen(&mut one);
    harbor.projects.retain(|p| p.project == HARBOR);
    harbor.projects[0].findings.retain(|f| f.severity.is_none());
    harbor.projects[0].steps.clear();
    let harbor = at(one, None, "", WIDE);
    assert!(harbor.contains("1 of unknown severity"), "{harbor}");
    let clean = at(story(), Some("docs"), "", WIDE);
    assert!(
        clean.contains("No known vulnerability in the 97 packages"),
        "{clean}"
    );
}

#[test]
fn enter_shows_a_projects_findings_and_esc_every_project_again() {
    let mut s = stage(story(), None, "home enter", WIDE);
    assert_eq!(s.app().scope.project(), Some(HARBOR));
    let screen = s.screen(WIDE.0, WIDE.1);
    assert!(
        screen.contains("Ends 2 findings, the worst critical"),
        "{screen}"
    );
    s.press("down down down");
    let screen = s.screen(WIDE.0, WIDE.1);
    assert!(screen.contains("GHSA-aaaa-2222-bbbb"), "{screen}");
    s.press("esc");
    assert_eq!(s.app().scope.project(), None);
    assert_eq!(s.app().page, Page::Vulnerabilities);
}

#[test]
fn without_steps_the_first_finding_still_shows_and_c_copies_the_advisorys_address() {
    let mut doc = story();
    let projects = &mut seen(&mut doc).projects;
    let harbor = projects.iter_mut().find(|p| p.project == HARBOR);
    harbor.expect("harbor").steps.clear();
    let mut s = stage(doc, Some("harbor"), "", WIDE);
    let screen = s.screen(WIDE.0, WIDE.1);
    assert!(!screen.contains("What to do"), "{screen}");
    assert!(screen.contains("╭ Findings"), "{screen}");
    assert!(screen.contains("in 1,214 packages"), "{screen}");
    s.press("c");
    let copied = Effect::Copy("https://osv.dev/vulnerability/GHSA-aaaa-2222-bbbb".into());
    assert!(s.did.contains(&copied), "{:?}", s.did);
}

#[test]
fn c_copies_the_update_in_the_lockfiles_folder_and_nothing_for_a_raise() {
    let mut doc = story();
    // Even a folder inside web may have a lockfile of its own.
    doc.folder = "/home/dev/projects/harbor/.worktrees/slot-1/web/src".into();
    let mut s = stage(doc, Some("harbor"), "c", WIDE);
    let command = "cd /home/dev/projects/harbor/.worktrees/slot-1/web && \
                   bun update tinyxml-reader pathmatch";
    assert!(s.did.contains(&Effect::Copy(command.into())), "{:?}", s.did);
    s.did.clear();
    s.press("down c");
    assert!(!s.did.iter().any(|e| matches!(e, Effect::Copy(_))));
    assert!(s.screen(WIDE.0, WIDE.1).contains("no single command"));
}

#[test]
fn sorting_findings_keeps_the_steps_in_the_reports_order() {
    let mut s = stage(story(), Some("harbor"), "", WIDE);
    for _ in 0..3 {
        s.press("s");
        let screen = s.screen(WIDE.0, WIDE.1);
        let titles = [
            "What to do",
            "Update 2 packages",
            "Raise canvas-ink",
            "No fix yet for datewords",
            "╭ Findings",
        ];
        let at = titles.map(|t| screen.find(t).unwrap_or_else(|| panic!("{t}\n{screen}")));
        assert!(at.is_sorted(), "{screen}");
    }
}

#[test]
fn u_reads_the_lists_on_this_page_alone() {
    let mut s = stage(story(), None, "u", WIDE);
    assert!(
        s.did.contains(&Effect::Work(Work::ReadLists)),
        "{:?}",
        s.did
    );
    assert!(s.screen(WIDE.0, WIDE.1).contains("Reading the lists again"));
    let mut elsewhere = Stage::new(story());
    elsewhere.press("3 >harbor enter u");
    assert!(!elsewhere.did.contains(&Effect::Work(Work::ReadLists)));
    s.send(crate::app::Msg::ListsNotAsked("no network".into()));
    let screen = s.screen(WIDE.0, WIDE.1);
    assert!(
        screen.contains("The lists are not read: no network"),
        "{screen}"
    );
}

#[test]
fn the_menu_counts_only_what_is_high_or_worse() {
    let screen = Stage::new(story()).screen(120, 40);
    let line = screen.lines().find(|l| l.contains("Vulnerable"));
    assert!(line.expect("its entry").contains("!2"), "{screen}");
}
