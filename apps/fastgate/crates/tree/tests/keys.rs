//! The weak key W, the facts, the pass digest and the gate root G.

use crate::common::{checkout, full_x, shape};
use fastgate_tree::{Ask, Digest, Error, Facts, Fold, Gate, Recipe, Value, pass_digest};

fn recipe(fields: &[(&str, Value)]) -> Recipe {
    let mut recipe = Recipe::new();
    for (name, value) in fields {
        recipe.set(name, value.clone()).unwrap();
    }
    recipe
}

#[test]
fn an_unset_value_differs_from_an_empty_one() {
    let unset = recipe(&[("env:CI", Value::Unset)]).weak();
    let empty = recipe(&[("env:CI", Value::Bytes(Vec::new()))]).weak();
    let empty_list = recipe(&[("env:CI", Value::List(Vec::new()))]).weak();
    assert_ne!(unset, empty);
    assert_ne!(empty, empty_list);
    assert_ne!(unset, empty_list);
}

#[test]
fn w_does_not_depend_on_the_order_fields_are_set_and_refuses_a_second_value() {
    let a = ("unit", Value::Bytes(b"lint:oxlint".to_vec()));
    let b = (
        "argv",
        Value::List(vec![b"oxlint".to_vec(), b"--quiet".to_vec()]),
    );
    assert_eq!(
        recipe(&[a.clone(), b.clone()]).weak(),
        recipe(&[b, a.clone()]).weak()
    );
    let mut twice = recipe(std::slice::from_ref(&a));
    assert_eq!(twice.set(a.0, a.1), Err(Error::Duplicate("recipe fields")));
    let token = |t: &[u8]| recipe(&[("reset", Value::Bytes(t.to_vec()))]).weak();
    assert_ne!(token(b"one"), token(b"two"), "a new reset token is a new W");
}

#[test]
fn facts_enter_x() {
    let q = shape(&[(checkout("a.rs"), Ask::READ)]);
    let x = |facts: &Facts| {
        let mut fold = Fold::portable(&q);
        for id in q.labels() {
            fold.answer(id, &crate::common::present(&q, id, 1)).unwrap();
        }
        fold.root(facts).unwrap()
    };
    let mut cores = Facts::new();
    cores.insert("cpu.cores", b"8").unwrap();
    assert_eq!(x(&Facts::new()), full_x(&q, 1));
    assert_ne!(x(&cores), x(&Facts::new()));
    assert_eq!(
        cores.insert("cpu.cores", b"16"),
        Err(Error::Duplicate("facts"))
    );
}

#[test]
fn the_pass_digest_names_both_w_and_x() {
    let (w, x) = (Digest::of(b"w"), Digest::of(b"x"));
    assert_ne!(pass_digest(&w, &x), pass_digest(&x, &w));
    assert_ne!(pass_digest(&w, &x), pass_digest(&w, &w));
}

fn gate(hook: Option<&'static [u8]>) -> Gate<'static> {
    Gate {
        mode: "changed",
        base: Some("4753ce66"),
        selection: b"apps/fastgate",
        hook,
    }
}

#[test]
fn g_does_not_depend_on_the_order_units_are_listed_in() {
    let units = [
        ("lint:oxlint", Digest::of(b"1")),
        ("test:fastgate", Digest::of(b"2")),
    ];
    let reversed = [units[1], units[0]];
    let g = gate(None).root(&units).unwrap();
    assert_eq!(g, gate(None).root(&reversed).unwrap());
    let other_key = [units[0], ("test:fastgate", Digest::of(b"3"))];
    assert_ne!(g, gate(None).root(&other_key).unwrap());
    assert_ne!(
        g,
        gate(Some(b"")).root(&units).unwrap(),
        "an empty hook is still a hook"
    );
    let no_base = Gate {
        base: None,
        ..gate(None)
    };
    assert_ne!(g, no_base.root(&units).unwrap());
    let twice = [units[0], units[0]];
    assert_eq!(gate(None).root(&twice), Err(Error::Duplicate("units")));
}
