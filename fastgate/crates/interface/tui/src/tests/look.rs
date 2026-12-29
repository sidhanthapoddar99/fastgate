//! Temporary: prints screens that `LOOK` names, as `80x24|3;120x40|3 enter`.
use crate::testing::projects::with_trials;
use crate::testing::{Stage, story};

#[test]
#[ignore = "only to look at a screen"]
fn look() {
    let asked = std::env::var("LOOK").unwrap_or_default();
    for one in asked.split(';').filter(|one| !one.is_empty()) {
        let (size, keys) = one.split_once('|').expect("size|keys");
        let (w, h) = size.split_once('x').expect("wxh");
        let (w, h) = (w.parse().expect("w"), h.parse().expect("h"));
        let mut s = Stage::new(with_trials(story()));
        s.screen(w, h);
        for part in keys.split("  ") {
            s.press(part);
        }
        println!("== {size} {keys}\n{}", s.screen(w, h));
    }
}
