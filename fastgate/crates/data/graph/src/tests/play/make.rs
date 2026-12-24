//! Short ways to make what the tests write.

use crate::RunGraph;
use crate::model::*;

/// A print that looks like a hash, so that it falls anywhere in the tables.
pub(crate) fn print(kind: &str, n: u64) -> Print {
    let mut low = 0xcbf2_9ce4_8422_2325u64;
    for byte in kind.bytes().chain(n.to_le_bytes()) {
        low = (low ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    let mix = |x: u64| {
        let x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    };
    Print::from_key(u128::from(mix(low)) << 64 | u128::from(mix(low ^ n.rotate_left(32) ^ 0x9e37)))
}

pub(crate) fn name(kind: u8, text: &str) -> NewName {
    NewName {
        kind,
        print: print(text, u64::from(kind)),
        text: text.as_bytes().to_vec(),
    }
}

pub(crate) fn names(graph: &mut impl RunGraph, texts: &[&str]) -> Vec<Name> {
    let piece = Piece {
        names: texts.iter().map(|t| name(1, t)).collect(),
        ..Piece::default()
    };
    graph.add(&piece).expect("names").names
}

/// A set of names, all in the role 1.
pub(crate) fn set(graph: &mut impl RunGraph, tag: u64, names: &[Name]) -> NameSet {
    let entry = |&name| Entry { role: 1, name };
    let piece = Piece {
        sets: vec![NewSet {
            print: print("set", tag),
            entries: names.iter().map(entry).collect(),
        }],
        ..Piece::default()
    };
    graph.add(&piece).expect("a set").sets[0]
}

pub(crate) fn starts(starts: &[Start]) -> Piece {
    Piece {
        starts: starts.to_vec(),
        ..Piece::default()
    }
}

pub(crate) fn end(attempt: Attempt, how: How) -> Piece {
    Piece {
        ends: vec![End { attempt, how }],
        ..Piece::default()
    }
}

pub(crate) fn red(scope: Print) -> Piece {
    Piece {
        reds: vec![scope],
        ..Piece::default()
    }
}

/// An outcome with nothing optional in it.
pub(crate) fn outcome(state: State, proof: Print, reads: NameSet, run: u64) -> Outcome {
    Outcome {
        proof,
        asked: Print::ABSENT,
        reads,
        found: None,
        state,
        run,
        at: 1_700_000_000 + run,
        tied: Print::ABSENT,
        snapshot: None,
        made: Vec::new(),
        details: Vec::new(),
    }
}
