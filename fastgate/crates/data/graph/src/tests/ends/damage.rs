//! Bytes that are not what was written. The graph may say that it is spoiled. It may never answer
//! anything else than before.

use super::disk_image::Files;
use crate::log::Mark;
use crate::model::*;
use crate::tests::play::both::Both;
use crate::tests::play::dice::Dice;
use crate::tests::play::make::{self, end, name, outcome, print, starts};
use crate::tests::play::world::{World, work};
use crate::{Answer, Folded, Graph, RunGraph, Trouble};
use std::path::Path;

pub(super) fn read(folder: &Path) -> Files {
    let files = std::fs::read_dir(folder).expect("a folder");
    let file = |entry: std::io::Result<std::fs::DirEntry>| {
        let path = entry.expect("an entry").path();
        let name = path.file_name()?.to_str()?.to_owned();
        (path.extension().is_some()).then(|| (name, std::fs::read(&path).expect("a file")))
    };
    files.filter_map(file).collect()
}

pub(super) fn write(files: &Files) -> tempfile::TempDir {
    let folder = crate::tests::folder();
    for (name, content) in files {
        std::fs::write(folder.path().join(name), content).expect("a file");
    }
    folder
}

/// All answers of a graph that has 1 or more of each thing.
fn everything(folder: &Path, counts: [u32; 4]) -> Answer<impl PartialEq + std::fmt::Debug + use<>> {
    let mut graph = Graph::open(folder)?;
    let works: Vec<Print> = (0..60).map(work).collect();
    let found = graph.find(&works)?;
    let up = graph.walk(&[Name(1)], Way::Up)?;
    let worktrees = graph.worktrees()?;
    let names: Vec<_> = (0..counts[0])
        .map(|n| graph.text(Name(n)))
        .collect::<Answer<_>>()?;
    let sets: Vec<_> = (0..counts[1])
        .map(|n| graph.entries(NameSet(n)))
        .collect::<Answer<_>>()?;
    let details: Vec<_> = (0..counts[2])
        .map(|n| graph.detail(Detail(n)))
        .collect::<Answer<_>>()?;
    let contents: Vec<_> = (0..counts[3])
        .map(|n| graph.contents(Snapshot(n)))
        .collect::<Answer<_>>()?;
    Ok((
        found,
        up,
        worktrees,
        (names, sets, details, contents),
        graph.news.seq,
    ))
}

/// A graph with all layers and something in the log.
fn filled(seed: u64) -> (Files, [u32; 4]) {
    let mut dice = Dice::new(seed);
    let mut both = Both::new();
    let mut world = World::new(&mut both, &mut dice);
    let mut left = 15;
    while left > 0 {
        let piece = world.piece(&mut dice);
        world.learn(both.add(&piece).expect("a piece"));
        if both.graph.packs.len() == 3 && both.graph.log.head.middle != 0 {
            left -= 1;
        } else if dice.one_in(10) {
            both.graph.fold(&|| false).expect("a fold");
        }
    }
    // A frame that nobody was told of may go with a wrong bit in it, as after a power cut.
    both.graph.make_last().expect("a sync");
    let files = read(both.folder.path());
    assert_eq!(files.len(), 4, "a log, a middle file and two large ones");
    (files, both.graph.news.counts())
}

#[test]
fn one_wrong_bit_never_gives_another_answer() {
    let (files, counts) = filled(1);
    let folder = write(&files);
    let right = everything(folder.path(), counts).expect("whole");
    let mut dice = Dice::new(2);
    let (mut told, mut same) = (0, 0);
    for (name, content) in &files {
        // The room at the end of a log is empty, and a wrong bit there is met less often.
        let used = content
            .iter()
            .rposition(|b| *b != 0)
            .map_or(1, |at| at + 20);
        for _ in 0..700 {
            let at = dice.below(used.min(content.len()) as u64) as usize;
            let mut wrong = files.clone();
            let bytes = wrong.get_mut(name).expect("the file");
            bytes[at] ^= 1 << dice.below(8);
            let folder = write(&wrong);
            match everything(folder.path(), counts) {
                Ok(answer) => {
                    assert_eq!(answer, right, "byte {at} of {name}");
                    same += 1;
                }
                Err(Trouble::Spoiled { .. }) => told += 1,
                Err(other) => panic!("byte {at} of {name}: {other}"),
            }
        }
    }
    assert!(told > same, "{told} told, {same} had no effect");
}

#[test]
fn a_log_that_ends_anywhere_holds_what_is_whole_and_says_when_more_was_confirmed() {
    let mut both = Both::new();
    let piece = |n: u64| Piece {
        names: vec![name(1, &format!("a/file/number{n}"))],
        ..Piece::default()
    };
    // No sync for a name alone, so nothing here was confirmed.
    (0..3).for_each(|n| drop(both.add(&piece(n)).expect("a name")));
    let end = both.graph.log.end as usize;
    both.add(&piece(3)).expect("a name");
    let last = both.graph.log.end as usize;
    let files = read(both.folder.path());
    let log = files.keys().next().expect("a log").clone();
    let known = |folder: &Path| -> Answer<u32> { Ok(Graph::open(folder)?.news.counts()[0]) };
    for cut in end..last {
        for garbage in [0u8, 0xff] {
            let mut torn = files.clone();
            torn.get_mut(&log).expect("the log")[cut..last].fill(garbage);
            let folder = write(&torn);
            if torn == files {
                continue;
            }
            assert_eq!(known(folder.path()).expect("a graph"), 3, "cut at {cut}");
            // And it goes on from there.
            let mut graph = Graph::open(folder.path()).expect("a graph");
            graph.add(&piece(9)).expect("a name");
            assert_eq!(known(folder.path()).expect("a graph"), 4);
        }
        let mut short = files.clone();
        short.get_mut(&log).expect("the log").truncate(cut);
        assert_eq!(known(write(&short).path()).expect("a graph"), 3);
    }
    // The same after a sync: now what is missing had been confirmed.
    both.graph.log.sync().expect("a sync");
    both.graph.log.set(Mark::Synced).expect("a mark");
    let files = read(both.folder.path());
    for cut in 8192..last {
        let mut torn = files.clone();
        torn.get_mut(&log).expect("the log")[cut..last].fill(0);
        let answer = known(write(&torn).path());
        assert!(
            matches!(answer, Err(Trouble::Spoiled { .. })) || torn == files,
            "cut at {cut}: {answer:?}"
        );
    }
}

#[test]
fn a_spoiled_graph_is_put_aside_once_and_its_old_users_hear_of_it() {
    let mut both = Both::new();
    let names = make::names(&mut both, &["a"]);
    let reads = make::set(&mut both, 1, &names);
    let start = Start {
        work: work(0),
        name: names[0],
        scope: work(0),
        run: 1,
    };
    let attempt = both.add(&starts(&[start])).expect("a start").attempts[0];
    let green = How::Judged(outcome(State::Green, print("proof", 0), reads, 1));
    both.settle();
    let folder = both.folder.path().to_owned();
    let mut old = Graph::open(&folder).expect("the graph");
    let mut other = Graph::open(&folder).expect("the graph");
    let pack = read(&folder).into_keys().find(|n| n.ends_with(".pack"));
    let pack = folder.join(pack.expect("a packed file"));
    let mut bytes = std::fs::read(&pack).expect("a file");
    bytes[4096..].fill(7);
    std::fs::write(&pack, bytes).expect("a file");
    let answer = other.find(&[work(0)]);
    assert!(matches!(answer, Err(Trouble::Spoiled { .. })), "{answer:?}");

    let mut new = Graph::start_over(&folder, Some(other)).expect("a new graph");
    assert_eq!(new.find(&[work(0)]).expect("an answer"), [None]);
    assert_eq!(read(&folder.join("1-spoiled")).len(), 2, "kept to look at");
    for _ in 0..2 {
        let late = old.add(&end(attempt, green.clone()));
        assert!(matches!(late, Err(Trouble::Renewed)), "{late:?}");
        assert!(matches!(old.find(&[work(0)]), Err(Trouble::Renewed)));
    }
    let added = new.add(&Piece {
        names: vec![name(1, "new")],
        ..Piece::default()
    });
    added.expect("a name");
    // One that comes later with the same trouble finds the new one and leaves it alone.
    let mut second = Graph::start_over(&folder, Some(old)).expect("the new graph");
    let known = second.numbers(&[name(1, "new").print]).expect("an answer");
    assert_eq!(known, [Some(Name(0))]);
    let third = Graph::start_over(&folder, None).expect("the new graph");
    assert_eq!(third.news.counts()[0], 1);
}

/// Two versions of the program work side by side, each with files of its own.
#[test]
fn files_of_another_format_are_not_looked_at_and_stay_as_they_are() {
    let folder = crate::tests::folder();
    let others = [
        "0-00000009.log",
        "2-00000001.log",
        "2-00000001.pack",
        "10-00000001.log",
    ];
    for name in others {
        std::fs::write(folder.path().join(name), "of another version").expect("a file");
    }
    let is_other = |name: &str| others.contains(&name);
    let stay = |when: &str| {
        let mut all = read(folder.path());
        all.retain(|name, content| is_other(name) && content == b"of another version");
        assert_eq!(all.len(), others.len(), "{when}");
    };
    let mut graph = Graph::open(folder.path()).expect("a graph");
    super::anew::result(&mut graph, 1);
    assert_eq!(graph.fold(&|| false).expect("a fold"), Folded::Done);
    stay("folded");
    let own = read(folder.path())
        .into_iter()
        .filter(|(name, _)| !is_other(name));
    let own: usize = own.map(|(_, content)| content.len()).sum();
    assert_eq!(Graph::size(folder.path()), own as u64);
    let new = graph
        .begin_anew(std::time::Duration::ZERO)
        .expect("a new graph");
    stay("begun anew");
    Graph::start_over(folder.path(), new).expect("a new graph");
    stay("put aside");
}

#[test]
fn a_number_that_was_never_given_out_is_refused_and_writes_nothing() {
    let mut both = Both::new();
    let names = make::names(&mut both, &["a"]);
    let reads = make::set(&mut both, 1, &names);
    let start = Start {
        work: work(0),
        name: names[0],
        scope: work(1),
        run: 1,
    };
    let attempt = both.add(&starts(&[start])).expect("a start").attempts[0];
    let graph = &mut both.graph;
    let before = graph.log.end;
    let judged = |change: fn(&mut Outcome)| {
        let mut outcome = outcome(State::Green, print("proof", 0), reads, 1);
        change(&mut outcome);
        end(attempt, How::Judged(outcome))
    };
    let elsewhere = Attempt {
        scope: work(5),
        ..attempt
    };
    let wrong = [
        judged(|o| o.reads = NameSet(1)),
        judged(|o| {
            o.found = Some(Found {
                names: NameSet(9),
                complete: true,
            })
        }),
        judged(|o| o.made = vec![(Name(1), Print::ABSENT)]),
        judged(|o| o.details = vec![(0, Detail(0))]),
        judged(|o| o.snapshot = Some(Snapshot(0))),
        starts(&[Start {
            name: Name(7),
            ..start
        }]),
        starts(&[Start {
            scope: work(2),
            ..start
        }]),
        end(elsewhere, How::Stopped),
        Piece {
            groups: vec![(names[0], NameSet(3))],
            ..Piece::default()
        },
        Piece {
            withdrawn: vec![Name(1)],
            ..Piece::default()
        },
    ];
    for piece in wrong {
        let answer = graph.add(&piece);
        assert!(
            matches!(answer, Err(Trouble::Unknown(_))),
            "{piece:?}: {answer:?}"
        );
    }
    assert!(matches!(
        graph.entries(NameSet(1)),
        Err(Trouble::Unknown(_))
    ));
    assert!(matches!(graph.text(Name(1)), Err(Trouble::Unknown(_))));
    assert!(matches!(
        graph.contents(Snapshot(0)),
        Err(Trouble::Unknown(_))
    ));
    assert_eq!(graph.log.end, before);
}
