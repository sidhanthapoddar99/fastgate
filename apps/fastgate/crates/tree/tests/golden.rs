//! Golden vectors: the exact bytes and digests of a small shape, its answers, X, W and the pass
//! digest. Each expected value is framed here by hand, independently of the crate, and the hex
//! digests are pinned, so neither the format nor its description can drift unseen.

use crate::common::{Bytes, checkout, shape};
use fastgate_tree::{
    Answer, Ask, Digest, Facts, Fold, Kind, Meta, Object, Recipe, Value, pass_digest,
};

const READ: u8 = 1 << 2;
const ENTER: u8 = 1 << 5;
const META: Meta = Meta {
    mode: 0o644,
    uid: 1000,
    gid: 1000,
};

fn file(bytes: &[u8]) -> Answer {
    Answer::present(Object {
        meta: Some(META),
        content: Some(Digest::of(bytes)),
        ..Object::new(Kind::Regular)
    })
}

fn own_file(bytes: &[u8]) -> Digest {
    let mut own = Bytes::new(b"object");
    own.field(&[1])
        .field(b"meta")
        .u32(0o644)
        .u32(1000)
        .u32(1000);
    own.field(b"content").field(&Digest::of(bytes).0);
    own.digest()
}

#[test]
fn a_small_shape_has_these_bytes() {
    let q = shape(&[
        (checkout("Cargo.toml"), Ask::READ),
        (checkout("src/main.rs"), Ask::READ),
    ]);
    let mut src = Bytes::new(b"shape");
    src.u32(1).field(b"main.rs").field(&[READ]).field(&[]);
    let mut top = Bytes::new(b"shape");
    top.u32(2).field(b"Cargo.toml").field(&[READ]).field(&[]);
    top.field(b"src").field(&[ENTER]).field(&src.digest().0);
    let mut root = Bytes::new(b"shape-root");
    root.u32(1)
        .u32(1)
        .field(b"checkout")
        .field(&[ENTER])
        .field(&top.digest().0);
    let expected = vec![
        (root.digest(), root.0.clone()),
        (top.digest(), top.0.clone()),
        (src.digest(), src.0.clone()),
    ];
    assert_eq!(q.encode(), expected);
    assert_eq!(q.digest().hex(), SHAPE);
}

/// X of the small shape, folded by the crate.
fn small_x() -> Digest {
    let q = shape(&[
        (checkout("Cargo.toml"), Ask::READ),
        (checkout("src/main.rs"), Ask::READ),
    ]);
    let dir = Answer::present(Object::new(Kind::Directory));
    let answers = [
        ("", dir.clone()),
        ("src", dir),
        ("Cargo.toml", file(b"[package]\n")),
        ("src/main.rs", file(b"fn main() {}\n")),
    ];
    let mut fold = Fold::portable(&q);
    for (path, answer) in &answers {
        fold.answer(q.find(&checkout(path)).unwrap(), answer)
            .unwrap();
    }
    fold.root(&Facts::new()).unwrap()
}

#[test]
fn its_answer_root_has_this_digest() {
    let mut own_dir = Bytes::new(b"object");
    own_dir.field(&[2]);
    let mut src = Bytes::new(b"answer");
    src.u32(1).field(b"main.rs").field(&[READ]);
    src.field(&own_file(b"fn main() {}\n").0).field(&[]);
    let mut top = Bytes::new(b"answer");
    top.u32(2).field(b"Cargo.toml").field(&[READ]);
    top.field(&own_file(b"[package]\n").0).field(&[]);
    top.field(b"src").field(&[ENTER]);
    top.field(&own_dir.digest().0).field(&src.digest().0);
    let mut facts = Bytes::new(b"facts");
    facts.u32(0);
    let mut root = Bytes::new(b"root");
    root.u32(1).field(b"portable").u32(1);
    root.field(b"checkout")
        .field(&[ENTER])
        .field(&own_dir.digest().0);
    root.field(&top.digest().0).field(&facts.digest().0);
    assert_eq!(small_x(), root.digest());
    assert_eq!(small_x().hex(), ANSWERS);
}

#[test]
fn a_small_recipe_and_its_pass_have_these_digests() {
    let mut recipe = Recipe::new();
    let unit = Value::Bytes(b"lint:oxlint".to_vec());
    recipe.set("unit", unit).unwrap();
    recipe.set("env:CI", Value::Unset).unwrap();
    let mut weak = Bytes::new(b"weak");
    weak.u32(1).u32(10).u32(2).field(b"env:CI").field(b"unset");
    weak.field(b"unit").field(b"bytes").field(b"lint:oxlint");
    assert_eq!(recipe.weak(), weak.digest());
    assert_eq!(recipe.weak().hex(), WEAK);
    let mut pass = Bytes::new(b"pass");
    pass.u32(1).field(&weak.digest().0).field(&small_x().0);
    assert_eq!(pass_digest(&recipe.weak(), &small_x()), pass.digest());
    assert_eq!(pass.digest().hex(), PASS);
}

// Worked out apart from the crate, with Python's hashlib over the same framing.
const SHAPE: &str = "42dd7dca8ef33cd53050247fbc569aa8b7b7cc741257392e63e472db72c0f5b3";
const ANSWERS: &str = "b12ea3bffbc91d5fbe35cd9539d276afc505420a9206edd7ce19b514ee431468";
const WEAK: &str = "b9b1cefd18671637b0d9ca1adc6b1c996662a2fd7b864317bb4aa6587e2ff66a";
const PASS: &str = "98cbca70ee1436a258890536d9f94ff63092fe209c49a36c323f7c0d41cd38f4";
