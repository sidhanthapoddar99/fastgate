//! Shared helpers: labels, answers that fit their questions, framed bytes written by hand, and a
//! seeded random source so every random test replays exactly.

use fastgate_tree::{
    Answer, Ask, Digest, Facts, Fold, Kind, Label, Listing, Meta, Name, Object, RawEntry, RawMeta,
    Root, Shape, ShapeBuilder,
};

pub fn label(root: Root, path: &str) -> Label {
    Label::new(root, path.as_bytes()).expect("a valid label")
}

pub fn checkout(path: &str) -> Label {
    label(Root::Checkout, path)
}

pub fn name(text: &str) -> Name {
    Name::new(text.as_bytes()).expect("a valid name")
}

/// Builds a shape from `(label, ask)` questions.
pub fn shape(questions: &[(Label, Ask)]) -> Shape {
    let mut builder = ShapeBuilder::new();
    for (label, ask) in questions {
        builder.ask(label, *ask).expect("a valid question");
    }
    builder.finish().expect("a valid shape")
}

/// An object of `kind` holding exactly the fields `ask` asks for. `salt` varies every field that
/// can vary, so two salts give two different answers.
pub fn object(ask: Ask, kind: Kind, salt: u64) -> Object {
    let wants_meta = ask.intersects(Ask::STAT | Ask::READ | Ask::EXEC);
    let mut object = Object::new(kind);
    if wants_meta {
        let mode = if ask.contains(Ask::EXEC) {
            0o755
        } else {
            0o644
        };
        object.meta = Some(Meta {
            mode,
            uid: 1000,
            gid: 1000,
        });
    }
    if kind == Kind::Regular && wants_meta {
        object.content = Some(Digest::of(&salt.to_le_bytes()));
    }
    if kind == Kind::Regular && ask.contains(Ask::EXEC) {
        object.exec = Some(0o111);
    }
    if kind == Kind::Symlink {
        object.link = Some(format!("../target-{salt}").into_bytes());
    }
    if kind == Kind::Directory && ask.contains(Ask::LIST) {
        object.listing = Some(listing(salt));
    }
    object.raw = Some(RawMeta {
        ino: salt,
        nlink: 1,
        ..RawMeta::default()
    });
    object
}

/// A two-entry listing in native order, whose inode numbers vary with `salt` and whose names do
/// not.
pub fn listing(salt: u64) -> Listing {
    let entry = |text: &str, ino| RawEntry {
        name: name(text),
        kind: Kind::Regular,
        ino,
        offset: 1,
    };
    Listing::native(vec![entry("b", salt), entry("a", salt + 1)]).expect("a valid listing")
}

/// The answer a label gets when everything asked about exists: a directory where the shape has a
/// child node, a regular file elsewhere.
pub fn present(shape: &Shape, label: fastgate_tree::LabelId, salt: u64) -> Answer {
    let ask = shape.ask(label);
    let kind = if shape.child(label).is_some() {
        Kind::Directory
    } else {
        Kind::Regular
    };
    Answer::present(object(ask, kind, salt))
}

/// X for `shape` with every label present, under the portable projection.
pub fn full_x(shape: &Shape, salt: u64) -> Digest {
    let mut fold = Fold::portable(shape);
    for id in shape.labels() {
        fold.answer(id, &present(shape, id, salt))
            .expect("a fitting answer");
    }
    fold.root(&Facts::new()).expect("every label answered")
}

/// SplitMix64: small, seeded and the same on every machine.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Framed bytes written by hand, independently of the crate, to pin the format.
pub struct Bytes(pub Vec<u8>);

impl Bytes {
    pub fn new(tag: &[u8]) -> Self {
        let mut bytes = Self(Vec::new());
        bytes.field(tag);
        bytes
    }

    pub fn field(&mut self, value: &[u8]) -> &mut Self {
        self.0
            .extend_from_slice(&(value.len() as u64).to_le_bytes());
        self.0.extend_from_slice(value);
        self
    }

    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.field(&value.to_le_bytes())
    }

    pub fn digest(&self) -> Digest {
        Digest::of(&self.0)
    }
}

/// A `shape` node of `(name, ask bits, child)` entries.
pub fn flat(entries: &[(&[u8], u8, Option<Digest>)]) -> Vec<u8> {
    let mut bytes = Bytes::new(b"shape");
    bytes.u32(entries.len() as u32);
    for (name, ask, child) in entries {
        bytes.field(name).field(&[*ask]);
        bytes.field(child.as_ref().map_or(&[][..], |d| &d.0[..]));
    }
    bytes.0
}

/// A `shape-root` record of `(class, ask bits, child)` roots.
pub fn root_record(roots: &[(&[u8], u8, Option<Digest>)]) -> Vec<u8> {
    let mut bytes = Bytes::new(b"shape-root");
    bytes.u32(1).u32(roots.len() as u32);
    for (class, ask, child) in roots {
        bytes.field(class).field(&[*ask]);
        bytes.field(child.as_ref().map_or(&[][..], |d| &d.0[..]));
    }
    bytes.0
}
