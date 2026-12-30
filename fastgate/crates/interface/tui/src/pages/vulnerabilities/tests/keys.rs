//! The same page while the key check is on, unavailable or off.

use super::{at, stage, story};
use fastgate_status::{KeyGap, LeakedKey, Part, SecretChecks, Status};

fn checks(doc: &mut Status) -> &mut SecretChecks {
    match &mut doc.secrets {
        Some(Part::Read(checks)) => checks,
        _ => panic!("the story checks keys"),
    }
}

fn with_key() -> Status {
    let mut doc = story();
    checks(&mut doc).checkouts[0].findings.push(LeakedKey {
        location: "web/settings.ts:8".into(),
        rule: "github-pat".into(),
        sure: "high".into(),
        place: "not committed".into(),
        way_out: "Take it out of the change and read it from the environment or a secret store."
            .into(),
        reason: None,
        until: None,
    });
    doc
}

fn message() -> Status {
    let mut doc = with_key();
    let key = &mut checks(&mut doc).checkouts[0].findings[0];
    key.location = "commit message:3".into();
    key.place = "message of 1a2b3c4 pushed".into();
    key.way_out = "Make a new key and turn the old one off, because others may have it.".into();
    doc
}

fn unchecked() -> Status {
    let mut doc = story();
    checks(&mut doc).checkouts[0].unknown = Some(KeyGap {
        why: "Betterleaks is not installed.".into(),
        way_out: "Install Betterleaks and run fastgate secrets again.".into(),
    });
    doc
}

pub(super) fn off() -> Status {
    let mut doc = story();
    checks(&mut doc).checkouts.clear();
    doc
}

pub(super) fn screens() -> Vec<(&'static str, String)> {
    let mut screens = Vec::new();
    for size in [(80, 24), (120, 40)] {
        let page = |doc| at(doc, Some("harbor"), "", size);
        screens.push(("a leaked key", page(with_key())));
        screens.push(("a key in a pushed message", page(message())));
        screens.push(("keys not checked", page(unchecked())));
        screens.push(("key checks off", page(off())));
    }
    screens
}

#[test]
fn the_keys_leave_room_for_the_first_step_and_unknown_never_says_clean() {
    for size in [(80, 24), (120, 40)] {
        let page = |doc| at(doc, Some("harbor"), "", size);
        let key = page(with_key());
        for word in [
            "Leaked keys",
            "web/settings.ts:8",
            "github-pat",
            "not committed",
            "Take it out of the change",
            "Update 2 packages",
        ] {
            assert!(key.contains(word), "{word}\n{key}");
        }
        let unknown = page(unchecked());
        assert!(unknown.contains("not checked"), "{unknown}");
        assert!(
            unknown.contains("Betterleaks is not installed"),
            "{unknown}"
        );
        let disabled = page(off());
        for other in [&unknown, &key, &disabled] {
            assert!(!other.contains("No leaked keys"), "{other}");
        }
        let clean = page(story());
        assert!(clean.contains("No leaked keys"), "{clean}");
        assert!(disabled.contains("Key checks off"));
    }
}

#[test]
fn when_only_the_scanner_skips_files_the_page_and_help_say_so() {
    for size in [(80, 24), (120, 40)] {
        let mut doc = story();
        checks(&mut doc).checkouts[0].left_out = 2;
        let mut view = stage(doc, Some("harbor"), "", size);
        let page = view.screen(size.0, size.1);
        assert!(page.contains("2 skipped"), "{page}");
        assert!(!page.contains("No leaked keys"), "{page}");
        view.press("?");
        let help = view.screen(size.0, size.1);
        assert!(help.contains("2 left out"), "{help}");
        assert!(help.contains("Betterleaks"), "{help}");
    }
}

#[test]
fn even_a_short_list_shows_the_place_and_whether_it_was_pushed() {
    for size in [(80, 24), (120, 40)] {
        let screen = at(message(), Some("harbor"), "", size);
        let row = screen.lines().find(|line| line.contains("github-pat"));
        let row = row.unwrap_or_else(|| panic!("{screen}"));
        assert!(row.contains("commit message:3"), "{screen}");
        assert!(row.contains("message of 1a2b3c4 pushed"), "{screen}");
        assert!(screen.contains("Make a new key"), "{screen}");
    }
}
