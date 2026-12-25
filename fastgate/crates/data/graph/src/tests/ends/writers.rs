//! Many processes at once, of which some are killed. Each one notes what it is about to write, and
//! at which place in the order it came or what it saw there. Afterwards the judge hears all of it
//! in that order. So every place must be taken once, every answer that anybody got must be right
//! for its moment, and nothing that was confirmed may be missing.

use crate::model::*;
use crate::tests::judge::Judge;
use crate::tests::play::children::{Kept, role, start};
use crate::tests::play::dice::{Dice, seeds};
use crate::tests::play::make::print;
use crate::tests::play::world::{WORKS, World, scope, work};
use crate::{Graph, RunGraph};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One word of a piece, which every process can turn into the same records.
#[derive(Debug, Clone, Copy)]
enum Word {
    Start(u64, u64),
    Red(u64),
    Withdraw(u32),
    /// The work, where its attempt started, how it ends, and the dice for its outcome.
    End(u64, u64, u64, u64),
}

impl Word {
    fn write(self, line: &mut String) {
        let done = match self {
            Self::Start(work, run) => write!(line, " s,{work},{run}"),
            Self::Red(work) => write!(line, " r,{work}"),
            Self::Withdraw(name) => write!(line, " w,{name}"),
            Self::End(work, started, how, dice) => write!(line, " e,{work},{started},{how},{dice}"),
        };
        done.expect("a line");
    }

    fn read(text: &str) -> Self {
        let mut parts = text.split(',');
        let kind = parts.next().expect("a kind");
        let n: Vec<u64> = parts.map(|n| n.parse().expect("a number")).collect();
        match kind {
            "s" => Self::Start(n[0], n[1]),
            "r" => Self::Red(n[0]),
            "w" => Self::Withdraw(n[0] as u32),
            _ => Self::End(n[0], n[1], n[2], n[3]),
        }
    }

    fn put(self, world: &World, piece: &mut Piece) {
        match self {
            Self::Start(n, run) => piece.starts.push(Start {
                work: work(n),
                name: world.names[(n % 11) as usize],
                scope: scope(n),
                run,
            }),
            Self::Red(n) => piece.reds.push(scope(n)),
            Self::Withdraw(name) => piece.withdrawn.push(Name(name)),
            Self::End(n, started, how, dice) => {
                let judged = |state| How::Judged(world.outcome(&mut Dice::new(dice), state));
                piece.ends.push(End {
                    attempt: Attempt {
                        work: work(n),
                        scope: scope(n),
                        started: Seq(started),
                    },
                    how: match how {
                        0 => How::Stopped,
                        1 => How::Lost,
                        2 => judged(State::Red),
                        3 => judged(State::Flaky),
                        _ => judged(State::Green),
                    },
                });
            }
        }
    }
}

/// The work that a piece starts last, and nobody else ever. Its place is the place of the piece.
fn ticket(writer: u64, n: u64) -> Print {
    print("ticket", writer << 32 | n)
}

fn piece(words: &[Word], world: &World, ticket: Print) -> Piece {
    let mut piece = Piece::default();
    words.iter().for_each(|word| word.put(world, &mut piece));
    piece.starts.push(Start {
        work: ticket,
        name: world.names[0],
        scope: ticket,
        run: 0,
    });
    piece
}

fn digest(work: &Option<Work>) -> Print {
    print(&format!("{work:?}"), 0)
}

/// The things that all writers speak of. Their numbers follow from how many there are.
fn world(counts: [u32; 4]) -> World {
    World {
        names: (0..counts[0]).map(Name).collect(),
        sets: (0..counts[1]).map(NameSet).collect(),
        details: (0..counts[2]).map(Detail).collect(),
        snapshots: (0..counts[3]).map(Snapshot).collect(),
        attempts: Vec::new(),
        waiting: Vec::new(),
        life: None,
    }
}

/// One of the processes: writes, asks and folds until the file `stop` is there.
fn writer(folder: &Path, notes: &Path, id: u64, counts: [u32; 4]) {
    let world = world(counts);
    let mut dice = Dice::new(id);
    let mut graph = Graph::open(folder).expect("the graph");
    let mut out = std::fs::File::create(notes.join(format!("{id}"))).expect("a file");
    let mut note = |line: &str| writeln!(out, "{line}").expect("a note");
    // Mine, by work and place.
    let mut mine: Vec<(u64, u64)> = Vec::new();
    for n in 0.. {
        if n % 16 == 0 && notes.join("stop").exists() {
            return;
        }
        let asked = dice.low(WORKS);
        let found = graph.find(&[work(asked)]).expect("an answer").remove(0);
        note(&format!(
            "f {} {asked} {:?}",
            graph.news.seq.0,
            digest(&found)
        ));
        let mut words = Vec::new();
        // Now and then somebody is taken for dead. Some of them are not.
        let open = found.iter().flat_map(|w| &w.open).next().copied();
        if let Some(open) = open.filter(|_| dice.one_in(6)) {
            let of = (0..WORKS).find(|&n| work(n) == open.work).expect("a work");
            words.push(Word::End(of, open.started.0, 1, 0));
        }
        if !mine.is_empty() && !dice.one_in(3) {
            let (of, started) = mine.swap_remove(dice.below(mine.len() as u64) as usize);
            words.push(Word::End(of, started, dice.below(12), dice.below(1 << 30)));
        }
        if dice.one_in(25) {
            words.push(Word::Red(dice.low(WORKS)));
        }
        if dice.one_in(40) {
            words.push(Word::Withdraw(dice.below(11) as u32));
        }
        let starts: Vec<u64> = (0..dice.below(3)).map(|_| dice.low(WORKS)).collect();
        words.extend(starts.iter().map(|&n| Word::Start(n, id)));
        let mut line = String::from("i");
        words.iter().for_each(|word| word.write(&mut line));
        note(&line);
        let added = graph.add(&piece(&words, &world, ticket(id, n)));
        let added = added.expect("a piece");
        let places = added.attempts.iter().map(|a| a.started.0);
        mine.extend(starts.iter().copied().zip(places));
        let place = added.attempts.last().expect("the ticket").started.0;
        note(&format!("d {place} {}", added.refused.len()));
        if dice.one_in(60) {
            graph.fold(&|| false).expect("a fold");
        }
    }
}

/// What the notes say: pieces with their places, and answers with the moment they are for.
#[derive(Default)]
struct Heard {
    /// Place, words, ticket, and how many were refused if its writer lived to say so.
    pieces: Vec<(u64, Vec<Word>, Print, Option<usize>)>,
    answers: Vec<(u64, u64, String)>,
    lost: usize,
    cut_off: usize,
}

impl Heard {
    fn read(&mut self, path: &Path, id: u64, graph: &mut Graph) {
        let text = std::fs::read_to_string(path).expect("the notes");
        // A line that a kill cut off says nothing.
        let whole = text.rfind('\n').map_or("", |end| &text[..end]);
        let (mut n, mut open) = (0, None);
        for line in whole.lines() {
            let (kind, rest) = line.split_at(1);
            let mut parts = rest.split_whitespace();
            match kind {
                "i" => {
                    open = Some((parts.map(Word::read).collect::<Vec<_>>(), ticket(id, n)));
                    n += 1;
                }
                "d" => {
                    let place = parts.next().expect("a place").parse().expect("a place");
                    let refused = parts.next().expect("a count").parse().expect("a count");
                    let (words, ticket) = open.take().expect("a piece");
                    self.pieces.push((place, words, ticket, Some(refused)));
                }
                _ => {
                    let mut next = || parts.next().expect("a part").to_owned();
                    let (moment, asked) = (next(), next());
                    let moment = moment.parse().expect("a place");
                    let asked = asked.parse().expect("a work");
                    self.answers.push((moment, asked, next()));
                }
            }
        }
        // Killed between the two notes: the graph knows whether the piece came in.
        if let Some((words, ticket)) = open {
            self.cut_off += 1;
            match graph.find(&[ticket]).expect("an answer").remove(0) {
                Some(there) => {
                    let place = there.open[0].started.0;
                    self.pieces.push((place, words, ticket, None));
                }
                None => self.lost += 1,
            }
        }
    }

    /// Tells the judge all of it in order.
    fn check(mut self, judge: &mut Judge, world: &World) {
        self.pieces.sort_unstable_by_key(|piece| piece.0);
        self.answers.sort_unstable();
        let mut answers = self.answers.iter().peekable();
        let mut at = judge.counts().1.0;
        for (place, words, ticket, refused) in &self.pieces {
            while let Some((_, asked, said)) = answers.next_if(|a| a.0 < *place) {
                let judged = judge.find(&[work(*asked)]).expect("an answer");
                assert_eq!(
                    &format!("{:?}", digest(&judged[0])),
                    said,
                    "work {asked} at {at}"
                );
            }
            let added = judge.add(&piece(words, world, *ticket)).expect("a piece");
            at = added.attempts.last().expect("the ticket").started.0;
            assert_eq!(at, *place, "a piece is missing, or came twice: {words:?}");
            assert!(
                refused.is_none_or(|n| n == added.refused.len()),
                "{words:?}"
            );
        }
    }
}

const TEST: &str =
    "tests::ends::writers::eight_writers_and_kills_leave_one_order_that_the_judge_accepts";
const WRITERS: usize = 8;
/// More of them than this belong to a test that says something.
const FOLDS: u32 = 3;

fn told(folder: &Path, notes: &Path, id: u64, counts: [u32; 4]) -> Kept {
    let paths = [folder, notes].map(|p| p.to_str().expect("a path"));
    let role = format!("{} {} {id} {counts:?}", paths[0], paths[1]);
    start(TEST, &role)
}

fn as_child(role: &str) {
    let numbers = |text: &str| -> Vec<u32> {
        let digits = text.trim_matches(['[', ']']).split(", ");
        digits.map(|n| n.parse().expect("a number")).collect()
    };
    let mut parts = role.splitn(4, ' ');
    let mut next = || parts.next().expect("a part");
    let (folder, notes) = (PathBuf::from(next()), PathBuf::from(next()));
    let id = next().parse().expect("an ID");
    let counts = numbers(next()).try_into().expect("four counts");
    writer(&folder, &notes, id, counts);
}

#[test]
fn eight_writers_and_kills_leave_one_order_that_the_judge_accepts() {
    if let Some(role) = role() {
        return as_child(&role);
    }
    // On a real disk, where one sync serves several writers.
    let (folder, notes) = (
        tempfile::tempdir().expect("a folder"),
        crate::tests::folder(),
    );
    let mut graph = Graph::open(folder.path()).expect("a graph");
    let mut judge = Judge::new();
    let mut dice = Dice::new(5);
    World::new(&mut graph, &mut Dice::new(5));
    World::new(&mut judge, &mut Dice::new(5));
    let counts = graph.news.counts();
    let next = |id: u64| told(folder.path(), notes.path(), id, counts);
    let mut ids = 0..;
    let mut writers: Vec<Kept> = ids.by_ref().take(WRITERS).map(next).collect();
    // In less time than three seeds give, too little happens to judge.
    let end = Instant::now() + Duration::from_millis(400 * seeds(3).end.max(3));
    // A slow disk on a busy machine takes longer until enough has happened.
    let latest = end + Duration::from_secs(30);
    let mut folds = || {
        graph.numbers(&[]).expect("an answer");
        graph.log.head.number - 1
    };
    while Instant::now() < end || (folds() <= FOLDS && Instant::now() < latest) {
        std::thread::sleep(Duration::from_millis(20 + dice.below(60)));
        let writer = &mut writers[dice.below(WRITERS as u64) as usize];
        assert!(
            writer.0.try_wait().expect("a child").is_none(),
            "one gave up"
        );
        // Dropping a child kills it.
        *writer = next(ids.next().expect("an ID"));
    }
    std::fs::write(notes.path().join("stop"), "").expect("a file");
    for mut writer in writers {
        assert!(writer.0.wait().expect("a child").success(), "see above");
    }
    let mut heard = Heard::default();
    for id in 0..ids.next().expect("an ID") {
        let path = notes.path().join(id.to_string());
        if path.exists() {
            heard.read(&path, id, &mut graph);
        }
    }
    let folds = graph.log.head.number - 1;
    let (pieces, answers) = (heard.pieces.len(), heard.answers.len());
    let (cut_off, lost) = (heard.cut_off, heard.lost);
    eprintln!("{pieces} pieces, {answers} answers, {folds} folds, {cut_off} cut off, {lost} lost");
    heard.check(&mut judge, &world(counts));
    let works: Vec<Print> = (0..WORKS).map(work).collect();
    let judged = judge.find(&works).expect("an answer");
    assert_eq!(graph.find(&works).expect("an answer"), judged);
    let mut fresh = Graph::open(folder.path()).expect("the graph");
    fresh.fold(&|| false).expect("a fold");
    assert_eq!(fresh.find(&works).expect("an answer"), judged);
    assert!(
        folds > FOLDS && cut_off > 0 && pieces > 100,
        "too little happened"
    );
}
