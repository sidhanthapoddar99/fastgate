//! The same story on a real file system. A program outside runs this one in a virtual machine, cuts
//! the power of its disk, and asks afterwards what is left.

use super::story::{Story, is_told, pieces};
use crate::tests::play::dice::Dice;
use crate::{Folded, Graph, RunGraph};
use std::path::Path;
use std::time::Duration;

const LEN: usize = 300;

/// `FG_GRAPH_DISK` is one of
///
/// - `tell <folder> <seed> <from>`: tells the pieces from there on to the graph in the folder, and
///   says when each one begins and when it was told;
/// - `fold <folder>`: folds that graph again and again, and says how many packed files stand on
///   another one then;
/// - `check <folder> <seed> <least> <most>`: says after which piece the graph stands. It panics when
///   that is none of these.
#[test]
#[ignore = "a virtual machine around it cuts the power"]
fn a_story_on_a_disk_that_loses_its_power() {
    let ask = std::env::var("FG_GRAPH_DISK").expect("FG_GRAPH_DISK says what to do");
    // The test's name stands on the line, and what follows is read line by line.
    println!();
    let words: Vec<&str> = ask.split(' ').collect();
    let number = |word: &str| word.parse().expect("a number");
    match words[..] {
        ["tell", folder, seed, from] => {
            tell(Path::new(folder), number(seed), number(from) as usize)
        }
        ["fold", folder] => fold(Path::new(folder)),
        ["check", folder, seed, least, most] => {
            let could = number(least) as usize..=number(most) as usize;
            let story = Story::new(&mut Dice::new(number(seed)), LEN);
            let mut graph = Graph::open(Path::new(folder)).expect("the graph after a cut");
            println!("holds {}", story.holds(&mut graph, could, String::new));
        }
        _ => panic!("FG_GRAPH_DISK={ask} says nothing"),
    }
}

fn tell(folder: &Path, seed: u64, from: usize) {
    // Only to learn the numbers that the pieces speak of.
    let aside = tempfile::tempdir().expect("a folder in memory");
    let mut aside = Graph::open(aside.path()).expect("a graph");
    let pieces = pieces(&mut aside, &mut Dice::new(seed), LEN);
    let mut graphs = [folder, folder].map(|f| Graph::open(f).expect("the graph after a cut"));
    println!("ready");
    // Slowly, so that folds and what the file system writes by itself fall between the pieces.
    let pause = |i: usize| std::thread::sleep(Duration::from_millis([0, 0, 3, 12][i % 4]));
    for (i, piece) in pieces.iter().enumerate().skip(from) {
        println!("begins {}", i + 1);
        graphs[i % 2].add(piece).expect("a piece");
        if is_told(piece) {
            println!("told {}", i + 1);
        }
        pause(i);
    }
    println!("done");
}

fn fold(folder: &Path) {
    let mut graph = Graph::open(folder).expect("the graph after a cut");
    loop {
        if graph.fold(&|| false).expect("a fold") == Folded::Done {
            println!("folded");
            let on_top = graph.packs.iter().filter(|pack| pack.below() != 0);
            println!("on top {}", on_top.count());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
