//! The two pictures of a run: how a person switches between them, what stays while they do, and
//! what the mouse does in the graph.

use super::{chosen, said};
use crate::app::opened::What;
use crate::app::{Effect, Msg};
use crate::model::shape::Shows;
use crate::testing::{Stage, graphs, story, with_run, with_running};
use crate::theme::{Scheme, Theme};
use fastgate_status::Part;
use ratatui::crossterm::event::{MouseButton, MouseEventKind};

const LARGE: (u16, u16) = (200, 60);
const CLICK: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

fn at(doc: fastgate_status::Status, size: (u16, u16), keys: &str) -> Stage {
    let mut stage = Stage::new(doc);
    stage.styled(size.0, size.1);
    stage.press(keys);
    stage.screen(size.0, size.1);
    stage
}

/// Scrolls the details until the picture stands as high as its title stays in view.
fn scroll(stage: &mut Stage, title: &str) {
    let mut seen = false;
    for _ in 0..40 {
        let is_there = stage.screen(LARGE.0, LARGE.1).contains(title);
        if seen && !is_there {
            stage.press("K");
            return;
        }
        seen |= is_there;
        stage.press("J");
    }
    assert!(seen, "no {title:?}");
}

/// The cell where `text` first stands on the screen of `size`, below the line that has `under`.
fn cell(stage: &Stage, (width, height): (u16, u16), (under, text): (&str, &str)) -> (u16, u16) {
    let screen = stage.screen(width, height);
    let mut lines = screen.lines().zip(0u16..);
    let below = lines.by_ref().any(|(line, _)| line.contains(under));
    assert!(below, "no {under:?} on\n{screen}");
    let found = lines.find_map(|(line, y)| {
        let x = line[..line.find(text)?].chars().count();
        Some((u16::try_from(x).ok()?, y))
    });
    found.unwrap_or_else(|| panic!("no {text:?} on\n{screen}"))
}

fn shows(stage: &mut Stage) -> Shows {
    stage.app().scope.shape.shows
}

/// The name of the chosen target of the opened run.
fn target(stage: &mut Stage) -> String {
    let opened = stage.app().mode.opened().expect("an opened run");
    opened.targets()[opened.target].name.to_owned()
}

/// The words of the title, from the key that chose the picture.
const GRAPH: &str = "Time line  [Graph] v";
const TIME_LINE: &str = "[Time line]  Graph  v";

#[test]
fn a_key_switches_the_picture_and_the_run_and_its_target_stay_chosen() {
    let mut s = at(with_run(graphs::thirteen(false)), LARGE, "3 >harbor");
    let row = chosen(&mut s);
    s.press("v");
    assert_eq!((shows(&mut s), chosen(&mut s)), (Shows::Graph, row.clone()));
    assert!(said(s.app()).contains("graph"), "{}", said(s.app()));
    s.press("enter tab tab");
    let screen = s.screen(LARGE.0, LARGE.1);
    assert!(
        screen.contains(GRAPH),
        "it is kept from page to page\n{screen}"
    );
    let of = target(&mut s);
    assert!(screen.contains(&format!("▌✓ {of} ")), "{of}\n{screen}");
    s.press("v");
    let screen = s.screen(LARGE.0, LARGE.1);
    assert!(screen.contains(TIME_LINE), "{screen}");
    assert_eq!(target(&mut s), of);
    s.press("esc");
    assert_eq!((shows(&mut s), chosen(&mut s)), (Shows::TimeLine, row));
}

#[test]
fn a_click_on_the_name_of_a_picture_shows_it() {
    // In the details the title stands below a rule, and in the opened run in the edge of a box.
    let run = with_run(graphs::thirteen(false));
    for (keys, under) in [("3 >harbor", "Runs"), ("3 >harbor enter", "Run it again")] {
        let mut s = at(run.clone(), LARGE, keys);
        scroll(&mut s, TIME_LINE);
        s.mouse(CLICK, cell(&s, LARGE, (under, "Graph  v")));
        assert_eq!(shows(&mut s), Shows::Graph, "{keys}");
        s.mouse(CLICK, cell(&s, LARGE, (under, "Time line  [")));
        assert_eq!(shows(&mut s), Shows::TimeLine, "{keys}");
    }
    let mut s = at(with_running(graphs::thirteen_now(false)), LARGE, "1");
    scroll(&mut s, "Graph  v");
    s.mouse(CLICK, cell(&s, LARGE, ("Details", "Graph  v")));
    assert_eq!(shows(&mut s), Shows::Graph);
}

#[test]
fn a_click_on_a_node_opens_the_run_at_its_target_and_there_chooses_it() {
    let doc = with_run(graphs::thirteen(false));
    let mut s = at(doc, LARGE, "3 >harbor v");
    scroll(&mut s, GRAPH);
    s.mouse(CLICK, cell(&s, LARGE, (GRAPH, "contract")));
    assert_eq!(target(&mut s), "contract");
    s.mouse(CLICK, cell(&s, LARGE, (GRAPH, "vector")));
    assert_eq!(target(&mut s), "vector");
    // A script is no target: it has no log and no row of its own.
    s.mouse(CLICK, cell(&s, LARGE, (GRAPH, "ui-bundle")));
    assert_eq!(target(&mut s), "vector");
    s.press("esc");
    assert!(s.app().mode.opened().is_none());
    assert_eq!(
        shows(&mut s),
        Shows::Graph,
        "Esc does not change the picture"
    );
}

#[test]
fn a_fold_opens_by_a_click_and_by_its_key() {
    let doc = with_run(graphs::hundred(false));
    for keys in ["3 >harbor v", "3 >harbor enter v"] {
        let mut s = at(doc.clone(), LARGE, keys);
        scroll(&mut s, GRAPH);
        let folded = |s: &Stage| s.screen(LARGE.0, LARGE.1).matches(" more ").count();
        let of = |s: &mut Stage| {
            let id = graphs::hundred(false).id;
            s.app().scope.shape.opens(&id)
        };
        let screen = s.screen(LARGE.0, LARGE.1);
        assert!(!of(&mut s) && folded(&s) > 0, "{keys}\n{screen}");
        s.mouse(CLICK, cell(&s, LARGE, (GRAPH, " more ")));
        assert!(of(&mut s), "{keys}: a click opened one");
        let screen = s.screen(LARGE.0, LARGE.1);
        assert!(
            screen.contains("✓ gen-types"),
            "{keys}: it stays in view\n{screen}"
        );
        s.press("z");
        assert!(!of(&mut s), "{keys}: all are folded");
        s.press("z");
        assert!(of(&mut s), "{keys}: all are open");
    }
    // Opened, it is longer than the box, and the wheel turns it.
    let mut s = at(doc, LARGE, "3 >harbor enter v z");
    let place = cell(&s, LARGE, (GRAPH, "crate-01"));
    s.mouse(MouseEventKind::ScrollDown, place);
    let screen = s.screen(LARGE.0, LARGE.1);
    assert!(
        screen.contains("↑ ") && screen.contains(" above, ↓ "),
        "{screen}"
    );
}

#[test]
fn a_key_that_has_nothing_to_do_says_why() {
    let mut s = at(with_run(graphs::thirteen(false)), LARGE, "3 >harbor z");
    assert!(said(s.app()).contains("v shows it"), "{}", said(s.app()));
    // A run that waits has neither a time nor a result.
    let mut s = at(story(), LARGE, "1");
    let waits = match &s.app().cx().expect("a document").doc.queue {
        Part::Read(queue) => format!("run:{}", queue.waiting[0].run),
        _ => panic!("the story has its queue"),
    };
    for _ in 0..30 {
        if chosen(&mut s) == waits {
            break;
        }
        s.press("down");
    }
    assert_eq!(chosen(&mut s), waits);
    let foot = |s: &Stage| {
        s.screen(LARGE.0, LARGE.1)
            .lines()
            .last()
            .unwrap_or_default()
            .to_owned()
    };
    assert!(!foot(&s).contains("graph"), "{}", foot(&s));
    s.press("v z");
    assert!(
        said(s.app()).contains("no run with a graph"),
        "{}",
        said(s.app())
    );
}

/// The foot names the picture that the key shows, not the one in view.
#[test]
fn the_foot_names_the_other_picture() {
    let doc = with_run(graphs::thirteen(false));
    let foot = |s: &Stage| {
        let screen = s.screen(LARGE.0, LARGE.1);
        let last = screen.lines().rfind(|line| !line.trim().is_empty());
        last.unwrap_or_default().to_owned()
    };
    let mut s = at(doc, LARGE, "3 >harbor enter");
    assert!(foot(&s).contains("v graph"), "{}", foot(&s));
    s.press("v");
    assert!(foot(&s).contains("v time line"), "{}", foot(&s));
    assert!(foot(&s).contains("z unfold"), "{}", foot(&s));
    s.press("z");
    assert!(foot(&s).contains("z fold"), "{}", foot(&s));
}

/// One place alone stands out under the mouse: the node, not the whole line with its scripts.
#[test]
fn the_mouse_lights_a_node_and_not_its_line() {
    let theme = Theme::exact(Scheme::Violet);
    for keys in ["3 >harbor v", "3 >harbor enter v"] {
        let mut s = Stage::new(with_run(graphs::thirteen(false))).theme(theme);
        s.styled(LARGE.0, LARGE.1);
        s.press(keys);
        // In colours the open picture has a shade in place of its brackets.
        let title = "Graph  v";
        scroll(&mut s, title);
        let (x, y) = cell(&s, LARGE, (title, "contract"));
        let script = cell(&s, LARGE, (title, "ui-bundle"));
        assert_eq!(script.1, y, "both on one line");
        s.mouse(MouseEventKind::Moved, (x, y));
        let buffer = s.styled(LARGE.0, LARGE.1);
        let lit = |x: u16| buffer[(x, y)].style().bg == Some(theme.selected().bg.expect("a shade"));
        assert!(lit(x) && lit(x + 7), "{keys}");
        assert!(!lit(script.0), "{keys}: only the node");
    }
}

#[test]
fn a_later_view_shows_the_same_picture() {
    let mut s = at(with_run(graphs::thirteen(false)), LARGE, "3 >harbor");
    s.did.clear();
    s.press("v");
    let kept = s.did.iter().rev().find_map(|effect| match effect {
        Effect::KeepPlace(place) => Some(place.clone()),
        _ => None,
    });
    let mut later = Stage::reading();
    later.send(Msg::CameBack(kept.expect("the choice is kept")));
    assert_eq!(shows(&mut later), Shows::Graph);
    // One that does not know the word keeps its own.
    let mut other = Stage::reading();
    other.send(Msg::CameBack("run-shown-as=a-picture-of-tomorrow".into()));
    assert_eq!(shows(&mut other), Shows::TimeLine);
}

/// A run whose fastgate does not tell its targets says so, and no picture stands under it.
#[test]
fn a_run_without_targets_has_no_empty_graph() {
    let mut run = graphs::thirteen_now(false);
    (run.targets, run.steps) = (None, Vec::new());
    run.target = "several checks".into();
    let mut s = at(with_running(run), LARGE, "1 v");
    let text = s.screens(LARGE.0, LARGE.1);
    assert!(
        text.contains("not told by the fastgate of this run"),
        "{text}"
    );
    assert!(!text.contains("Scripts "), "{text}");
}

#[test]
fn an_opened_run_without_a_record_says_so_over_its_time_line() {
    let mut s = at(story(), LARGE, "3 >harbor enter v");
    let opened = s.app().mode.opened().expect("an opened run");
    assert!(matches!(&opened.what, What::Run(run) if run.graph.is_none()));
    let screen = s.screen(LARGE.0, LARGE.1);
    let says = screen.find("Nothing is recorded of what the checks");
    let line = screen.find("whole run");
    assert!(says.is_some() && says < line, "{screen}");
}

#[test]
fn recent_turns_its_run_picture_with_tab_and_v_and_folds_with_z() {
    let mut doc = with_run(graphs::thirteen(false));
    if let Part::Read(q) = &mut doc.queue {
        q.running.clear();
        q.waiting.clear();
    }
    let mut s = at(doc, LARGE, "2");
    let foot = s
        .screen(LARGE.0, LARGE.1)
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned();
    assert!(foot.contains("Tab graph"), "{foot}");
    s.press("tab");
    assert_eq!(shows(&mut s), Shows::Graph, "{}", said(s.app()));
    s.press("z");
    assert!(
        !said(s.app()).contains("no run with a graph"),
        "{}",
        said(s.app())
    );
    s.press("v");
    assert_eq!(shows(&mut s), Shows::TimeLine, "{}", said(s.app()));
}
