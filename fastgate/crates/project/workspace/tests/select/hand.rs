//! What a unit that a run does not take hands on to the targets whose keys count its files.

use crate::selection::common::{M, plan};
use fastgate_workspace::select::{Compiled, Rung, SelectionKind, among, for_rung};

/// `big` covers `small`, which covers `tiny`, and both of those run by name alone. `whole` runs the
/// parts `t` and `u`.
fn model() -> Compiled {
    let named = |model: M, name: &str, covered_by: &[&str]| {
        model.target_with(name, SelectionKind::OptIn, &[], &[], covered_by)
    };
    let mut model = M::new();
    for owner in ["big", "small", "tiny", "t", "whole"] {
        model = model.owner(&[&format!("{owner}/**")], owner);
    }
    model = named(model.target("big"), "small", &["big"]);
    model = named(model, "tiny", &["small"]);
    model.whole("whole", &["t", "u"]).compile()
}

#[test]
fn a_unit_that_runs_by_name_alone_selects_what_does_its_work() {
    let c = model();
    let rows = [
        ("big/x", "big"),
        ("small/x", "big"),
        ("tiny/x", "big"),
        ("whole/x", "whole"),
    ];
    for (path, expected) in rows {
        let p = for_rung(&c, plan(&c, &[path]), Rung::Test).expect("rung plan");
        assert_eq!(p.run_names().collect::<Vec<_>>(), [expected], "{path}");
        assert_eq!(p.run[0].reasons.len(), 1, "{path} is one reason");
        assert!(p.reached[expected].contains(path), "{path}");
    }
}

/// A name that is asked runs itself, so nothing goes on from it.
#[test]
fn a_unit_beside_the_names_selects_those_that_count_its_files() {
    let c = model();
    let rows: [(&str, &[&str], &str); 11] = [
        ("small/x", &["big"], "big"),
        ("tiny/x", &["big"], "big"),
        ("tiny/x", &["big", "small"], "small"),
        ("tiny/x", &["tiny", "big"], "tiny"),
        ("big/x", &["small"], ""),
        ("whole/x", &["t"], "t"),
        ("whole/x", &["t", "u"], "t u"),
        ("whole/x", &["whole", "t"], "t whole"),
        ("t/x", &["t", "u"], "t"),
        ("t/x", &["whole"], "whole"),
        ("t/x", &["u"], ""),
    ];
    for (path, asked, expected) in rows {
        let names: Vec<_> = asked.iter().map(|name| (*name).to_owned()).collect();
        let p = among(&c, plan(&c, &[path]), &names);
        let ran = p.run_names().collect::<Vec<_>>().join(" ");
        assert_eq!(ran, expected, "{path} for {asked:?}");
    }
}
