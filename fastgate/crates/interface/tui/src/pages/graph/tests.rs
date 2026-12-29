//! The picture as text, for runs whose shape is known, and what holds for a run of any shape.

use super::{Asked, On, Picture, REUSED, Subject, tip};
use crate::app::opened::targets_of;
use crate::cx::Cx;
use crate::model::graph::{Graph, State, of_doing, of_run};
use crate::testing::{NOW, Stage, committed, graphs, story, with_run, with_running};
use crate::widgets::plain;
use fastgate_status::{CommandRun, Running, Status, outcome};

fn graph(run: &CommandRun) -> Graph {
    of_run(run, &targets_of(run)).expect("the run says what its targets needed")
}

fn live(run: &Running) -> Graph {
    let targets = run.targets.as_deref().expect("its targets");
    of_doing(targets, &run.steps, NOW as u64)
}

/// Every shape of run, by name.
fn all() -> Vec<(&'static str, Graph)> {
    vec![
        ("13 checks", graph(&graphs::thirteen(false))),
        ("13 checks, a red script", graph(&graphs::thirteen(true))),
        ("13 checks at work", live(&graphs::thirteen_now(false))),
        (
            "13 checks at work, one red",
            live(&graphs::thirteen_now(true)),
        ),
        ("a gate", graph(&graphs::checked())),
        ("one shared build", graph(&graphs::two_of_one_build())),
        ("three shared builds", graph(&graphs::three_builds())),
        ("100 checks", graph(&graphs::hundred(false))),
        ("100 checks, one red", graph(&graphs::hundred(true))),
        ("100 checks at work", live(&graphs::hundred_now(false))),
        (
            "100 checks at work, one red",
            live(&graphs::hundred_now(true)),
        ),
    ]
}

/// The picture of `graph`, with a node that a person chose and the folds that `opened` opens.
fn drawn<T>(
    graph: &Graph,
    (width, rows): (u16, usize),
    chosen: Option<usize>,
    opened: &[&str],
    of: impl FnOnce(&Cx<'_>, Picture) -> T,
) -> T {
    let mut stage = Stage::new(story());
    stage.styled(120, 40);
    for key in opened {
        stage.app().scope.shape.open("a", key);
    }
    let cx = stage.app().cx().expect("a document is held");
    let asked = Asked {
        width,
        rows,
        chosen,
        run: "a",
    };
    of(&cx, Picture::of(&cx, graph, &asked))
}

fn text_of(picture: &Picture) -> String {
    let lines = picture.lines.iter();
    let lines = lines.map(|line| plain(&line.spans).trim_end().to_owned() + "\n");
    lines.collect()
}

fn text(graph: &Graph, size: (u16, usize)) -> String {
    drawn(graph, size, None, &[], |_, picture| text_of(&picture))
}

#[test]
fn the_pictures_are_the_committed_ones() {
    let mut pictures = Vec::new();
    for (name, graph) in all() {
        for size in [(110, 24), (56, 16)] {
            let title = format!("{name}, {} cells, {} lines", size.0, size.1);
            pictures.push((title, text(&graph, size)));
        }
    }
    committed("graph", &pictures);
}

/// Each node stands once: alone, in a fold that counts it, or in the line of the reused ones.
/// Nothing that is red, and not what set the end, stands in a fold.
#[test]
fn no_node_is_left_out_and_none_that_matters_is_folded() {
    for (name, graph) in all() {
        for width in [30, 41, 56, 69, 70, 90, 110, 200] {
            for rows in [3, 8, 16, 24, 200] {
                let at = format!("{name}, {width} by {rows}");
                drawn(&graph, (width, rows), None, &[], |_, picture| {
                    let mut seen: Vec<usize> = Vec::new();
                    for (line, cells, on) in &picture.places {
                        assert!(*line < picture.lines.len(), "{at}: {on:?}");
                        assert!(
                            cells.start < cells.end && cells.end <= width,
                            "{at}: {on:?}"
                        );
                        match on {
                            On::Node(node) => seen.push(*node),
                            On::Fold { nodes, .. } => seen.extend(nodes),
                        }
                    }
                    seen.sort_unstable();
                    let wanted: Vec<usize> = (0..graph.nodes.len()).collect();
                    assert_eq!(seen, wanted, "{at}\n{}", text_of(&picture));
                    let first = graph.nodes.iter().position(|n| n.state == State::Failed);
                    let last = graph.last.map(|last| last.node);
                    for node in first.into_iter().chain(last) {
                        let alone = picture.place_of(node).is_some();
                        assert!(alone, "{at}: {}", graph.nodes[node].name);
                    }
                    for line in &picture.lines {
                        assert!(line.width() <= width.into(), "{at}: {line}");
                    }
                });
            }
        }
    }
}

/// The graph fits the lines it is given, if they are enough for what never hides.
#[test]
fn a_large_run_folds_to_the_lines_it_has() {
    for (name, graph) in all() {
        for (width, rows) in [(110, 24), (56, 24), (110, 16), (56, 16)] {
            let text = text(&graph, (width, rows));
            assert!(
                text.lines().count() <= rows,
                "{name} {width} by {rows}\n{text}"
            );
        }
    }
}

#[test]
fn a_fold_opens_and_a_chosen_node_never_hides_in_one() {
    let graph = graph(&graphs::hundred(false));
    let size = (110, 16);
    let folds = |picture: &Picture| -> Vec<(String, Vec<usize>)> {
        let places = picture.places.iter().filter_map(|(.., on)| match on {
            On::Fold { key, nodes } => Some((key.clone(), nodes.clone())),
            On::Node(_) => None,
        });
        places.collect()
    };
    let all = drawn(&graph, size, None, &[], |_, picture| folds(&picture));
    assert_eq!(all.len(), 2, "after the script, and after none");
    let (key, nodes) = &all[0];
    drawn(&graph, size, None, &[key], |_, picture| {
        assert_eq!(folds(&picture).len(), 1, "{}", text_of(&picture));
        for node in nodes {
            assert!(picture.place_of(*node).is_some(), "{node}");
        }
    });
    let hidden = nodes[nodes.len() / 2];
    drawn(&graph, size, Some(hidden), &[], |_, picture| {
        assert!(picture.place_of(hidden).is_some(), "{}", text_of(&picture));
    });
    let small = self::graph(&graphs::thirteen(false));
    let line = |opened: &[&str]| {
        let text = drawn(&small, size, None, opened, |_, picture| text_of(&picture));
        (text.contains("= 4 reused: "), text.contains("= web "))
    };
    assert_eq!(line(&[]), (true, false));
    assert_eq!(line(&[REUSED]), (false, true));
}

/// A run with more red targets than lines: the first one, which stopped the run, stands alone, and
/// the lines that hold the others are red and count them.
#[test]
fn a_fold_with_red_targets_reads_as_red() {
    let mut run = graphs::hundred(true);
    for (at, cost) in run.targets.iter_mut().enumerate() {
        if (10..70).contains(&at) {
            cost.status = outcome::FAILED.into();
        }
    }
    let graph = graph(&run);
    let first = graph.nodes.iter().position(|n| !n.after.is_empty());
    let first = first.expect("the first red one");
    let red = |nodes: &[usize]| {
        let states = nodes.iter().map(|at| graph.nodes[*at].state);
        states.filter(|state| *state == State::Failed).count()
    };
    for size in [(110, 24), (110, 8), (56, 16), (56, 8)] {
        drawn(&graph, size, None, &[], |_, picture| {
            let text = text_of(&picture);
            assert!(picture.place_of(first).is_some(), "{size:?}\n{text}");
            for (line, _, on) in &picture.places {
                let On::Fold { nodes, .. } = on else { continue };
                let line = plain(&picture.lines[*line].spans);
                let says = format!("{} failed", red(nodes));
                assert_eq!(line.contains(&says), red(nodes) > 0, "{size:?} {line}");
                assert_eq!(line.contains('✗'), red(nodes) > 0, "{size:?} {line}");
                assert!(!line.contains('✓') || red(nodes) == 0, "{size:?} {line}");
            }
        });
    }
}

/// Two targets failed at once, and those that were stopped then had run longer than both.
#[test]
fn every_red_target_stands_alone_before_those_that_were_stopped() {
    let mut run = graphs::hundred(true);
    let red = run.targets.iter().position(|t| t.status == outcome::FAILED);
    let reds = [red.expect("the red target"), 75];
    for (at, cost) in run.targets.iter_mut().enumerate() {
        if reds.contains(&at) {
            cost.status = outcome::FAILED.into();
        } else if (10..70).contains(&at) {
            cost.status = outcome::INTERRUPTED.into();
            cost.wall_ms = 60_000;
        }
    }
    let graph = graph(&run);
    let red = |at: &usize| graph.nodes[*at].state == State::Failed;
    let reds: Vec<usize> = (0..graph.nodes.len()).filter(red).collect();
    assert_eq!(reds.len(), 2);
    for size in [(110, 24), (56, 16)] {
        drawn(&graph, size, None, &[], |_, picture| {
            let alone = reds.iter().all(|at| picture.place_of(*at).is_some());
            assert!(alone, "{size:?}\n{}", text_of(&picture));
        });
    }
}

/// While a run goes on its targets change their signs and not their places.
#[test]
fn a_node_keeps_its_place_while_its_target_goes_on() {
    use fastgate_base::progress::State as Doing;
    let mut run = graphs::thirteen_now(false);
    let places = |run: &Running| {
        drawn(&live(run), (110, 24), None, &[], |_, picture| {
            picture.places
        })
    };
    let before = places(&run);
    let (steps, targets) = (&mut run.steps, run.targets.iter_mut().flatten());
    steps[1].state = Doing::Passed;
    steps[1].ended_ms = Some(NOW as u64);
    for target in targets {
        target.state = match target.state {
            Doing::Queued => Doing::Running,
            Doing::Running | Doing::Building => Doing::Passed,
            other => other,
        };
        target.started_ms = target.started_ms.or(Some(NOW as u64));
    }
    let lines = |all: &[(usize, std::ops::Range<u16>, On)]| -> Vec<(usize, u16, On)> {
        let places = all.iter();
        places
            .map(|(line, cells, on)| (*line, cells.start, on.clone()))
            .collect()
    };
    let after = places(&run);
    let lines_only = |all| lines(all).into_iter().map(|(line, _, on)| (line, on));
    let (before, after) = (lines_only(&before), lines_only(&after));
    assert_eq!(before.collect::<Vec<_>>(), after.collect::<Vec<_>>());
}

/// The text beside the mouse over the node of this name, or over the fold that holds it.
fn told(run: &CommandRun, name: &str) -> String {
    let (graph, targets) = (graph(run), targets_of(run));
    let of = Subject::Ended(run, &targets);
    let node = graph.nodes.iter().position(|node| node.name == name);
    tipped(&graph, &of, node.expect("a node"))
}

fn tipped(graph: &Graph, of: &Subject<'_>, node: usize) -> String {
    drawn(graph, (110, 24), None, &[], |cx, picture| {
        let holds = |on: &On| match on {
            On::Node(at) => *at == node,
            On::Fold { nodes, .. } => nodes.contains(&node),
        };
        let place = picture.places.iter().find(|(.., on)| holds(on));
        let (.., on) = place.expect("every node stands somewhere");
        format!("{:?}", tip(cx, (graph, of), on))
    })
}

#[test]
fn the_mouse_says_what_is_known_of_a_node() {
    let says = |text: &str, all: &[&str]| {
        for words in all {
            assert!(text.contains(words), "no {words:?} in {text}");
        }
    };
    let (green, red) = (graphs::thirteen(false), graphs::thirteen(true));
    says(&told(&green, "browser"), &["ui-bundle", "39s", "74"]);
    says(
        &told(&green, "ui-bundle"),
        &["browser", "visual", "contract"],
    );
    says(
        &told(&red, "browser"),
        &["ui-bundle, which it needs, failed"],
    );
    says(&told(&red, "ui-bundle"), &["browser", "visual", "contract"]);
    says(&told(&green, "web"), &["queue, status, store, web"]);
    says(
        &told(&graphs::checked(), "lint"),
        &["clippy", "oxlint", "rustfmt"],
    );
    let mut silent = green.clone();
    if let Some(record) = &mut silent.graph {
        record.targets.retain(|target| target.target != "browser");
    }
    says(&told(&silent, "browser"), &["not recorded"]);
    let doing = graphs::thirteen_now(false);
    let (graph, targets) = (live(&doing), doing.targets.as_deref().expect("targets"));
    let of = Subject::Doing(targets, NOW as u64);
    let node = graph.nodes.iter().position(|node| node.name == "contract");
    let text = tipped(&graph, &of, node.expect("a node"));
    says(&text, &["it waits for ui-bundle"]);
}

#[test]
fn the_mouse_says_what_a_shared_build_cost_and_whom_it_served() {
    let run = graphs::two_of_one_build();
    let has = |name: &str, all: &[&str]| {
        let text = told(&run, name);
        for words in all {
            assert!(text.contains(words), "no {words:?} in {text}");
        }
    };
    let build = [
        "build of api, web passed",
        "16s",
        "4s into the run",
        "1m 58s in all",
        "api-tests, in its time",
        "web-tests, which waited 14s",
    ];
    has("api, web", &build);
    // What the line leaves out, because the build has it: the whole time of the target.
    has("api-tests", &["25s"]);
    has("web-tests", &["18s", "14s"]);
}

/// Three waits have a line each and the last one counts the others. A box with few lines has fewer.
#[test]
fn the_longest_waits_for_a_build_are_named_and_the_others_counted() {
    let graph = graph(&graphs::three_builds());
    let waits = |size| {
        let text = text(&graph, size);
        let waited = text.matches(" for the build that ").count();
        let counted = text.lines().find_map(|line| line.split_once(", and "));
        (waited, counted.map(|(_, more)| more.trim().to_owned()))
    };
    assert_eq!(waits((110, 24)), (3, Some("4 more waited".into())));
    assert_eq!(waits((56, 16)).0, 2);
    let two = self::graph(&graphs::two_of_one_build());
    let one = "web-tests waited 14s for the build that api-tests made";
    let text = text(&two, (110, 24));
    assert!(text.lines().any(|line| line.trim() == one), "{text}");
}

/// The runs that the screens show, with the keys to each: those that ended on their own page, and
/// those that go on in the details of the page Now. Of runs with shared builds the time line too,
/// which has a row for each.
fn shown() -> Vec<(&'static str, &'static str, Status)> {
    let (ended, line, now) = ("3 >harbor enter v", "3 >harbor enter", "1 v");
    vec![
        ("13 checks", ended, with_run(graphs::thirteen(false))),
        (
            "13 checks, a red script",
            ended,
            with_run(graphs::thirteen(true)),
        ),
        ("100 checks", ended, with_run(graphs::hundred(false))),
        (
            "100 checks, one red",
            ended,
            with_run(graphs::hundred(true)),
        ),
        ("13 at work", now, with_running(graphs::thirteen_now(false))),
        (
            "13 at work, one red",
            now,
            with_running(graphs::thirteen_now(true)),
        ),
        ("100 at work", now, with_running(graphs::hundred_now(false))),
        (
            "100 at work, one red",
            now,
            with_running(graphs::hundred_now(true)),
        ),
        ("a run without a record", ended, story()),
        ("one build", ended, with_run(graphs::two_of_one_build())),
        ("three builds", ended, with_run(graphs::three_builds())),
        (
            "one build on the time line",
            line,
            with_run(graphs::two_of_one_build()),
        ),
        (
            "three builds on the time line",
            line,
            with_run(graphs::three_builds()),
        ),
    ]
}

#[test]
fn the_screens_are_the_committed_ones() {
    let mut screens = Vec::new();
    for (name, keys, doc) in shown() {
        for (width, height) in [(80, 20), (120, 40)] {
            let mut stage = Stage::new(doc.clone());
            stage.styled(width, height);
            stage.press(keys);
            let title = format!("{name}, {width} by {height}");
            screens.push((title, stage.screen(width, height)));
        }
    }
    committed("run-graph", &screens);
}

#[test]
fn it_fits_every_window_in_every_theme() {
    for (_, _, doc) in shown() {
        for keys in [
            "3 >harbor v",
            "3 >harbor enter v",
            "1 v",
            "3 >harbor enter v z",
            "3 >harbor enter v tab tab",
        ] {
            crate::testing::fits(&doc, keys);
        }
    }
}

#[test]
fn a_run_that_was_stopped_marks_no_end() {
    let mut run = graphs::thirteen(false);
    run.result = outcome::INTERRUPTED.into();
    let text = text(&graph(&run), (110, 24));
    assert!(
        !text.contains('◂') && !text.contains("ended last"),
        "{text}"
    );
}
