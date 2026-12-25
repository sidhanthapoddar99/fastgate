//! What a unit that a run does not take hands on to the targets whose keys count its files.

use crate::selection::common::{M, plan};
use fastgate_workspace::select::{Compiled, Rung, among, for_rung};

/// `whole` runs the parts `t` and `u`, which run by name alone, and `big` runs beside them.
fn model() -> Compiled {
    let mut model = M::new();
    for name in ["big", "t", "whole"] {
        let globs = format!("{name}/**");
        model = model.boundary(&format!("{name}-files"), &[&globs], &[name]);
    }
    model.target("big").whole("whole", &["t", "u"]).compile()
}

#[test]
fn a_unit_that_runs_by_name_alone_selects_what_does_its_work() {
    let c = model();
    for (path, expected) in [("big/x", "big"), ("t/x", "whole"), ("whole/x", "whole")] {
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
    let rows: [(&str, &[&str], &str); 7] = [
        ("big/x", &["t"], ""),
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
