//! What the tests share: case IDs in a known order, a sealed test target whose classes are units of
//! the seal, and a store stand-in that answers a dirty class with a chosen credit.

pub mod synthetic;

use std::collections::HashMap;

use fastgate_cut::{
    Bits, CaseId, CaseSet, Credit, DirtyClass, Expiry, RecordedCase, Relook, TestsColumn,
};
use fastgate_segment::{Node, Seal, SealBuilder, Span, Unit};

/// Units sealed ahead of the class units, so a class's unit row never equals its class number.
pub const OTHER_UNITS: u32 = 3;

/// The clock every test decides at, in seconds since the Unix epoch.
pub const NOW: u64 = 2_000_000_000;
/// How long a pass is kept: 30 days.
pub const KEEP: u64 = 30 * 86_400;
/// A pass stored a minute before [`NOW`].
pub const FRESH: Option<u64> = Some(NOW - 60);

pub fn expiry() -> Expiry {
    Expiry {
        now: NOW,
        keep: KEEP,
    }
}

/// The ID of case `n`. IDs sort in the order of `n`, so case `n` is the `n`-th case of a column
/// built from cases `0..`.
pub fn id(n: u32) -> CaseId {
    let mut bytes = [0xA5u8; 32];
    bytes[..4].copy_from_slice(&n.to_be_bytes());
    CaseId(bytes)
}

/// Case `n` of the class whose extra-question digest is `[class; 32]`, which asked `asked` beyond
/// the common labels, with its pass stored at `pass`.
pub fn case(n: u32, class: u8, asked: &[u32], pass: Option<u64>) -> RecordedCase {
    RecordedCase {
        id: id(n),
        extra: [class; 32],
        asked: asked.to_vec(),
        pass,
    }
}

/// A stand-in for the home key's HMAC of a seal's digest.
pub fn mac(digest: &[u8; 32]) -> [u8; 32] {
    let mut code = *digest;
    code.reverse();
    code[0] ^= 0x5A;
    code
}

/// The unit row the fixture gives class `class`.
pub fn row(class: u32) -> u32 {
    OTHER_UNITS + class
}

/// One test target over `labels` labels, sealed with one unit per class after [`OTHER_UNITS`]
/// other units.
pub fn seal(labels: u32, column: &TestsColumn) -> Seal {
    let mut builder = SealBuilder::new(b"/work/checkout", b"boot 1");
    for label in 0..labels {
        let name = format!("checkout/file{label}");
        builder
            .label(name.as_bytes(), &[1; 80], &[2; 32])
            .expect("a label");
    }
    let root = Node {
        label: 0,
        entries: Span::default(),
        children: Span::default(),
    };
    builder.node(&root, &[3; 32]).expect("a node");
    for other in 0..OTHER_UNITS {
        builder.unit(&unit([other as u8; 32])).expect("a unit");
    }
    let mut rows = Vec::new();
    for (class, digest) in column.classes().iter().enumerate() {
        builder.unit(&unit(*digest)).expect("a class unit");
        rows.push(row(class as u32));
    }
    column
        .write(&mut builder, &[7; 32], &rows)
        .expect("the tests column");
    let unsealed = builder.finish().expect("a seal");
    let code = mac(unsealed.digest());
    Seal::open(unsealed.seal(&code), mac).expect("an open seal")
}

fn unit(key: [u8; 32]) -> Unit {
    Unit {
        w: key,
        x: key,
        k: key,
        root: 0,
        pass: None,
        flags: 0,
    }
}

/// One question the decision asked the store: the class's unit row, its dirty cases and the
/// changed labels it asked.
pub type Asked = (u32, Vec<CaseId>, Vec<u32>);

/// A store stand-in: it answers each class row with the credit set for it, or none, and keeps
/// every question in order.
#[derive(Default)]
pub struct Store {
    pub credits: HashMap<u32, Credit>,
    pub asked: Vec<Asked>,
    pub broken: bool,
}

impl Relook for Store {
    type Error = &'static str;

    fn relook(&mut self, class: &DirtyClass<'_>) -> Result<Credit, Self::Error> {
        self.asked
            .push((class.unit, class.cases.to_vec(), class.changed.to_vec()));
        if self.broken {
            return Err("the store could not be read");
        }
        Ok(self.credits.get(&class.unit).cloned().unwrap_or_default())
    }
}

/// A credit that passed the cases `passed` and holds marks against the cases `blocked`.
pub fn credit(passed: &[u32], blocked: &[u32]) -> Credit {
    Credit {
        passed: CaseSet::new(passed.iter().map(|&n| id(n))),
        blocked: CaseSet::new(blocked.iter().map(|&n| id(n))),
    }
}

pub fn ones(bits: &Bits) -> Vec<u32> {
    bits.ones().collect()
}

pub fn ids(numbers: &[u32]) -> Vec<CaseId> {
    numbers.iter().map(|&n| id(n)).collect()
}
