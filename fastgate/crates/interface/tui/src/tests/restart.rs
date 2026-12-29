//! A restart into another fastgate: when the view does it by itself, and that the next one opens
//! where the person was.

use super::{chosen, place, said};
use crate::app::mode::Mode;
use crate::app::opened::{Pane, What};
use crate::app::{Effect, Msg, Work};
use crate::export::{Export, ExportMove, Progress};
use crate::model::look::Tab;
use crate::pages::Page;
use crate::testing::{Stage, placed, story};
use crate::updates::{InPlace, UpgradeMove};

/// A second more than the pause that a person must make.
const PAUSE: u64 = 11_000;

fn put(stage: &mut Stage, file: u64) {
    stage.send(Msg::Updates(UpgradeMove::Replaced(Some(InPlace {
        have: "0.1.229".into(),
        version: "0.1.230".into(),
        file,
    }))));
}

/// Time goes by, and the numbers stay fresh.
fn pass(stage: &mut Stage, ms: u64) {
    stage.document(story());
    stage.wait(ms);
    stage.document(story());
}

/// What the view handed over at each restart so far.
fn handed(stage: &Stage) -> Vec<String> {
    let did = stage.did.iter();
    let restarts = did.filter_map(|effect| match effect {
        Effect::Restart(back) => Some(back.clone()),
        _ => None,
    });
    restarts.collect()
}

/// A view in which another fastgate took the program's place, after these keys.
fn at(keys: &str) -> Stage {
    let mut s = Stage::new(story());
    s.screen(120, 40);
    put(&mut s, 1);
    s.press(keys);
    s
}

#[test]
fn the_view_restarts_by_itself_only_where_that_takes_nothing_from_the_person() {
    // The keys that lead to each place, and whether the view restarts there once nobody acts.
    let places = [
        ("a page", "3 >harbor down", true),
        ("the menu", "esc esc", true),
        ("an opened run", "3 >harbor enter", true),
        ("a log alone", "3 >harbor enter enter", true),
        ("a text to find", "3 >harbor /", false),
        ("projects chosen for a removal", "@Global a", false),
        ("a text to find in a log", "3 >harbor enter /", false),
        ("the list of projects", "3 down", true),
        ("the help", "3 >harbor ?", false),
        ("the help of an opened run", "3 >harbor enter ?", false),
        (
            "a setting's box",
            "@Global esc down down enter enter",
            false,
        ),
    ];
    for (name, keys, restarts) in places {
        let mut s = at(keys);
        pass(&mut s, PAUSE);
        assert_eq!(handed(&s).len(), usize::from(restarts), "{name}");
        // Once is enough, whatever becomes of it.
        pass(&mut s, PAUSE);
        assert_eq!(handed(&s).len(), usize::from(restarts), "{name}");
    }
}

#[test]
fn a_key_or_the_mouse_puts_the_restart_off() {
    let mut s = at("3 >harbor down");
    for _ in 0..3 {
        pass(&mut s, 9_000);
        s.press("down");
        pass(&mut s, 9_000);
        s.mouse(ratatui::crossterm::event::MouseEventKind::Moved, (60, 20));
    }
    assert!(handed(&s).is_empty());
    let shown = s.screen(120, 40);
    let line = "fastgate 0.1.230 is installed, the view restarts when you pause · R now";
    assert!(shown.contains(line), "{shown}");
    pass(&mut s, 9_000);
    assert!(handed(&s).is_empty());
    pass(&mut s, 1_500);
    assert_eq!(handed(&s).len(), 1);
}

#[test]
fn an_export_an_install_or_a_save_under_way_holds_the_restart() {
    // An export, until its zip is there and the person left the page that says where it is.
    let mut s = Stage::new(story());
    let step = ExportMove::Step(Progress {
        part: "logs".into(),
        done: 1,
        of: 9,
    });
    let answers = std::mem::replace(&mut s.exports, vec![step]);
    s.app().page = Page::Export;
    s.send(Msg::Export(ExportMove::Start));
    put(&mut s, 1);
    s.app().page = Page::Runs;
    pass(&mut s, PAUSE);
    assert!(handed(&s).is_empty(), "the zip is being written");
    for answer in answers {
        s.send(Msg::Export(answer));
    }
    s.app().page = Page::Export;
    pass(&mut s, PAUSE);
    assert!(handed(&s).is_empty(), "the page says where the zip is");
    s.app().page = Page::Runs;
    pass(&mut s, 1_000);
    assert_eq!(handed(&s).len(), 1);

    // An install says itself when it is done.
    let mut s = Stage::new(story());
    s.app().upgrade = crate::updates::Upgrade::Installing {
        known: crate::testing::newer(),
        version: "0.1.231".into(),
    };
    put(&mut s, 1);
    pass(&mut s, PAUSE);
    assert!(handed(&s).is_empty(), "an install is under way");
    s.send(Msg::Updates(UpgradeMove::Installed(Ok(placed(1)))));
    pass(&mut s, 1_000);
    assert_eq!(handed(&s).len(), 1);

    // A choice that is being saved, until its answer.
    let mut s = at("3 >harbor");
    let app = s.app();
    let theme = app.theme.scheme;
    app.count_saves(&[Effect::Work(Work::SaveTheme(theme))]);
    pass(&mut s, PAUSE);
    assert!(handed(&s).is_empty(), "the theme is being saved");
    s.send(Msg::Saved(Box::new(Msg::ThemeSaved(Ok("tui.toml".into())))));
    pass(&mut s, 1_000);
    assert_eq!(handed(&s).len(), 1);
}

#[test]
fn r_cuts_off_nothing_that_the_view_started_and_says_what_still_runs() {
    let mut exporting = at("3 >harbor");
    let step = ExportMove::Step(Progress {
        part: "logs".into(),
        done: 1,
        of: 9,
    });
    exporting.app().export = Export::Writing(None);
    exporting.send(Msg::Export(step));
    let mut saving = at("3 >harbor");
    let theme = saving.app().theme.scheme;
    saving
        .app()
        .count_saves(&[Effect::Work(Work::SaveTheme(theme))]);
    let mut installing = at("3 >harbor");
    installing.app().upgrade = crate::updates::Upgrade::Installing {
        known: crate::testing::newer(),
        version: "0.1.231".into(),
    };
    let done = Msg::Export(ExportMove::Done(Err("the disk is full".into())));
    let saved = Msg::Saved(Box::new(Msg::ThemeSaved(Ok("tui.toml".into()))));
    let installed = Msg::Updates(UpgradeMove::Installed(Ok(placed(1))));
    for (mut s, what, ends) in [
        (exporting, "an export is being written", done),
        (saving, "a change is being saved", saved),
        (installing, "fastgate 0.1.231 is being installed", installed),
    ] {
        s.press("R");
        assert!(handed(&s).is_empty(), "{what}");
        let why = format!("The view does not restart while {what}.");
        assert_eq!(said(s.app()), why);
        s.send(ends);
        s.press("R");
        assert_eq!(handed(&s).len(), 1, "once it is done: {what}");
    }
}

#[test]
fn an_install_from_the_view_that_does_not_start_is_tried_and_said_once() {
    let mut s = Stage::new(story());
    s.app().upgrade = crate::updates::Upgrade::Installing {
        known: crate::testing::newer(),
        version: "0.1.231".into(),
    };
    s.send(Msg::Updates(UpgradeMove::Installed(Ok(placed(1)))));
    pass(&mut s, PAUSE);
    assert_eq!(handed(&s).len(), 1);
    s.send(Msg::NotRestarted("the program could not start".into()));
    s.press("down");
    s.send(Msg::Updates(UpgradeMove::Replaced(Some(placed(1)))));
    pass(&mut s, PAUSE);
    assert_eq!(handed(&s).len(), 1, "the look found the same file");
    assert_eq!(said(s.app()), "");
}

#[test]
fn nothing_of_a_restart_stays_once_this_version_is_in_place_again() {
    for tried in [false, true] {
        let mut s = at("3 >harbor");
        if tried {
            pass(&mut s, PAUSE);
            s.send(Msg::NotRestarted("the program could not start".into()));
            s.press("up");
        }
        let before = handed(&s).len();
        s.send(Msg::Updates(UpgradeMove::Replaced(None)));
        assert!(!s.screen(120, 40).contains("is installed"));
        pass(&mut s, PAUSE);
        assert_eq!(handed(&s).len(), before, "nothing to restart into");
        s.press("R");
        assert!(said(s.app()).starts_with("No other fastgate is in this one's place"));
        // What was known of a newer version is read again.
        let reads = |e: &&Effect| matches!(e, Effect::Updates(crate::updates::Errand::Read));
        assert_eq!(s.did.iter().filter(reads).count(), 2);
        put(&mut s, 2);
        pass(&mut s, PAUSE);
        assert_eq!(handed(&s).len(), before + 1, "and the next one counts");
    }
}

#[test]
fn a_look_at_the_program_s_place_draws_only_what_is_new() {
    let mut s = Stage::new(story());
    let looks = [(None, false), (Some(placed(1)), true)];
    let again = [(Some(placed(1)), false), (None, true), (None, false)];
    for (found, draws) in looks.into_iter().chain(again) {
        s.app().take_dirty();
        s.send(Msg::Updates(UpgradeMove::Replaced(found.clone())));
        assert_eq!(s.app().take_dirty(), draws, "{found:?}");
    }
}

#[test]
fn a_restart_that_fails_is_said_once_and_tried_again_only_for_another_file() {
    let mut s = at("3 >harbor");
    pass(&mut s, PAUSE);
    assert_eq!(handed(&s).len(), 1);
    s.send(Msg::NotRestarted("the program could not start".into()));
    let why = "fastgate did not restart: the program could not start";
    assert_eq!(said(s.app()), why);
    s.press("down");
    put(&mut s, 1);
    pass(&mut s, PAUSE);
    assert_eq!(said(s.app()), "", "said once");
    assert_eq!(handed(&s).len(), 1, "the same file");
    let shown = s.screen(120, 40);
    assert!(
        shown.contains("this view runs 0.1.229 · R restarts it"),
        "{shown}"
    );
    put(&mut s, 2);
    pass(&mut s, 1_000);
    assert_eq!(handed(&s).len(), 2, "another file");
}

/// The view after a restart that was told `back`, once it read its document.
fn next(back: &str) -> Stage {
    let mut s = Stage::reading();
    s.send(Msg::CameBack(back.to_owned()));
    s.first(crate::testing::fresh());
    s.document(story());
    s
}

#[test]
fn the_next_view_opens_on_the_page_the_rows_and_the_filters_of_the_one_before() {
    let mut s = at("3 >harbor t n / harbor enter down down");
    let (was, row) = (place(&mut s), chosen(&mut s));
    let (range, narrowed) = (s.app().scope.range, s.app().scope.narrowed);
    s.press("R");
    let mut s = next(&handed(&s)[0]);
    assert_eq!(place(&mut s), was);
    assert_eq!(chosen(&mut s), row);
    assert_eq!(s.app().scope.range, range);
    assert_eq!(s.app().scope.narrowed, narrowed);
    assert!(matches!(s.app().mode, Mode::Page));
    assert_eq!(said(s.app()), "Now fastgate 0.1.230, before 0.1.229");
    s.press("down");
    s.document(story());
    assert_eq!(said(s.app()), "", "said once");
}

#[test]
fn the_next_view_opens_the_project_the_tab_and_the_run_of_the_one_before() {
    let mut s = at("7 >* v v");
    let project = "harbor-3c1d2e4f5a6b";
    s.app().scope.depth = crate::model::scope::Depth::One(project.into());
    assert_eq!(s.app().scope.look.tab, Tab::Machine);
    s.press("R");
    let mut s = next(&handed(&s)[0]);
    assert_eq!(s.app().page, Page::Activity);
    assert_eq!(s.app().scope.look.tab, Tab::Machine);
    assert_eq!(s.app().scope.project(), Some(project));

    // Another target than the one a run opens at.
    let mut s = at("3 >harbor down down down down down down enter tab tab enter");
    let app = s.app();
    let opened = app.mode.opened_mut().expect("a run is open");
    let What::Run(run) = &opened.what else {
        panic!("a run");
    };
    let (id, target) = (run.id.clone(), opened.target);
    assert!(target > 0, "another target than the first");
    s.press("R");
    let mut s = next(&handed(&s)[0]);
    let opened = s.app().mode.opened().expect("the run is open again");
    let What::Run(run) = &opened.what else {
        panic!("a run");
    };
    assert_eq!((&run.id, opened.target), (&id, target));
    assert_eq!(opened.pane, Pane::LogOnly);
}

#[test]
fn the_next_view_shows_the_log_from_the_line_that_was_in_view() {
    // A run that failed opens at its failure.
    let mut s = at("3 >harbor down down down down down down enter");
    let top = |s: &mut Stage| s.app().mode.opened().map(|opened| opened.top);
    let failure = top(&mut s).expect("a run is open");
    s.press("down down down");
    let read = top(&mut s).expect("it is still open");
    assert_ne!(read, failure);
    s.press("R");
    let mut s = next(&handed(&s)[0]);
    assert_eq!(top(&mut s), Some(read));
}

#[test]
fn a_place_left_in_an_older_version_opens_the_page_that_was_meant() {
    // What 0.7.0 calls its pages, some of which have another title today.
    let left = [
        ("Now", Page::Now),
        ("Runs", Page::Runs),
        ("Errors", Page::Errors),
        ("Speed", Page::Speed),
        ("Disk", Page::Disk),
        ("Analytics", Page::Activity),
        ("Improve", Page::Improve),
        ("Vulnerabilities", Page::Vulnerabilities),
        ("Remote CI", Page::RemoteCi),
        ("Slop guard", Page::SlopGuard),
        ("In force", Page::InForce),
        ("Global", Page::Global),
        ("Project", Page::Project),
        ("Project local", Page::Local),
        ("Export", Page::Export),
        ("Integrations", Page::Integrations),
    ];
    for (name, page) in left {
        let mut s = next(&format!("page={name}\ntab=Activity\nin=page"));
        assert_eq!(s.app().page, page, "{name}");
        assert_eq!(s.app().scope.look.tab, Tab::Calendar);
        // The other way round, so an older version opens the same page for this one's place.
        assert_eq!(page.handed_name(), name);
    }
}

#[test]
fn every_page_and_every_tab_is_opened_again_as_itself() {
    for page in Page::ALL {
        let mut s = at("3 >harbor");
        s.app().page = page;
        s.press("R");
        assert_eq!(next(&handed(&s)[0]).app().page, page);
    }
    for turns in 0..Tab::ALL.len() {
        let mut s = at("7 >*");
        s.press(&"v ".repeat(turns));
        let tab = s.app().scope.look.tab;
        s.press("R");
        assert_eq!(next(&handed(&s)[0]).app().scope.look.tab, tab);
    }
    // Analytics, on each of its tabs, against another version and on an export.
    for (turns, chosen) in [
        "",
        "w down enter",
        "",
        "e down enter",
        "e down enter p harbor enter",
    ]
    .iter()
    .enumerate()
    {
        let mut s = at("8 esc up enter >*");
        s.press(&"v ".repeat(turns));
        s.press(chosen);
        let study = s.app().scope.study.clone();
        assert_eq!(study.export.is_some(), chosen.starts_with('e'));
        assert_eq!(study.versions.is_some(), chosen.starts_with('w'));
        s.press("R");
        assert_eq!(next(&handed(&s)[0]).app().scope.study, study);
    }
}

#[test]
fn a_view_told_what_it_does_not_know_opens_as_usual_with_the_rest() {
    let plain = {
        let mut s = Stage::reading();
        s.document(story());
        s
    };
    for back in [
        "",
        "nothing with a sign",
        "page=Horoscope\nrow=star:9\nrun=9\nin=page",
        "days=9 weeks\ntab=Clouds\nread=many\nline=-1\n=\n==",
        "v2{\"page\":\"Runs\"}",
    ] {
        let mut s = next(back);
        assert_eq!(s.app().page, Page::Now, "{back:?}");
        assert_eq!(s.screen(120, 40), plain.screen(120, 40), "{back:?}");
    }
    // A name it knows holds beside others that it does not.
    let mut s = next("sound=loud\npage=Errors\ndays=30 days\nrow=star:9\nrun=9");
    assert_eq!(s.app().page, Page::Errors);
    assert_eq!(s.app().scope.range, crate::model::totals::Range::Month);
    assert_eq!(said(s.app()), "", "a row that is gone is not worth a word");
}

#[test]
fn a_key_ends_the_wait_for_what_was_open() {
    let mut s = at("3 >harbor enter");
    s.press("R");
    let back = handed(&s)[0].clone();
    let mut s = Stage::reading();
    s.send(Msg::CameBack(back));
    s.press("down");
    s.document(story());
    assert!(s.app().mode.opened().is_none(), "the person went on");
}
