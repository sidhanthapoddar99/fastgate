//! `fastgate tui --last-page` opens where the view was left, however that view ended.

use super::*;
use std::path::PathBuf;

const LAST_PAGE: [&str; 2] = ["tui", "--last-page"];

fn home(sample: &Sample) -> PathBuf {
    sample.home.path().join("fastgate")
}

fn file(sample: &Sample) -> PathBuf {
    home(sample).join("last-page")
}

/// The page that is kept, in the words of the file.
fn page(sample: &Sample) -> Option<String> {
    let text = std::fs::read_to_string(file(sample)).ok()?;
    let line = text.lines().find_map(|line| line.strip_prefix("page="));
    line.map(str::to_owned)
}

/// A home that is set up, as any run leaves it.
pub(super) fn sample() -> Arc<Sample> {
    let sample = Sample::new();
    let made = sample.run(&["home", "init"]);
    assert!(made.status.success(), "{made:?}");
    Arc::new(sample)
}

/// A view that takes keys.
pub(super) fn ready(sample: &Arc<Sample>, args: &[&str]) -> View {
    let view = View::start(Arc::clone(sample), args);
    // Its keys are in the menu's rows, so the first frame is there.
    view.wait_for("first frame", |v| {
        v.is_raw() && v.text().contains("Integrations")
    });
    view
}

/// Goes one page on and gives the page that is kept then, which tells where the view was.
fn turn(view: &View, sample: &Sample) -> String {
    let before = std::fs::read(file(sample)).ok();
    view.press("\t");
    view.wait_for("place kept anew", |_| {
        std::fs::read(file(sample)).ok() != before
    });
    page(sample).expect("a page")
}

fn killed(mut view: View, signal: Signal) {
    view.signal(signal);
    view.ends_within(ENDS);
}

/// The view is killed on each page, and the next one goes on from there: one key brings it to the
/// page after that one.
#[test]
fn a_view_that_is_killed_on_any_page_opens_there_again() {
    in_session(|| {
        let sample = sample();
        let all = {
            let view = ready(&sample, &["tui"]);
            let turns = fastgate_tui::Page::ALL.map(|_| turn(&view, &sample));
            killed(view, Signal::KILL);
            turns
        };
        assert_eq!(all.last().map(String::as_str), Some("Now"), "once around");
        let signals = [Signal::KILL, Signal::HUP].into_iter().cycle();
        for (next, signal) in all.iter().zip(signals) {
            let view = ready(&sample, &LAST_PAGE);
            assert_eq!(&turn(&view, &sample), next);
            killed(view, signal);
        }
    });
}

#[test]
fn a_view_whose_terminal_closes_opens_there_again_and_a_plain_one_opens_on_now() {
    in_session(|| {
        let sample = sample();
        let mut view = ready(&sample, &["tui"]);
        view.press("3");
        view.wait_for("page kept", |_| page(&sample).as_deref() == Some("Errors"));
        view.close();
        view.ends_within(ENDS);
        killed(ready(&sample, &["tui"]), Signal::KILL);
        assert_eq!(
            page(&sample).as_deref(),
            Some("Errors"),
            "a view that nobody touched keeps nothing"
        );
        let view = ready(&sample, &LAST_PAGE);
        assert_eq!(turn(&view, &sample), "Speed", "the page after Errors");
        killed(view, Signal::KILL);
        let view = ready(&sample, &["tui"]);
        assert_eq!(turn(&view, &sample), "Runs", "the page after Now");
    });
}

#[test]
fn of_two_views_the_last_change_counts() {
    in_session(|| {
        let sample = sample();
        let views = [(); 2].map(|()| ready(&sample, &["tui"]));
        for (view, key, name) in [
            (&views[0], "3", "Errors"),
            (&views[1], "5", "Disk"),
            (&views[0], "2", "Runs"),
        ] {
            view.press(key);
            view.wait_for("page kept", |_| page(&sample).as_deref() == Some(name));
        }
        let [first, second] = views;
        killed(first, Signal::KILL);
        killed(second, Signal::HUP);
        let view = ready(&sample, &LAST_PAGE);
        assert_eq!(turn(&view, &sample), "Errors", "the page after Runs");
    });
}

/// A file that is broken, and a home that takes no file, change nothing a person sees.
#[test]
fn a_broken_place_or_a_home_that_takes_no_file_does_not_disturb_the_view() {
    use std::os::unix::fs::PermissionsExt;
    in_session(|| {
        let sample = sample();
        let view = ready(&sample, &["tui"]);
        turn(&view, &sample);
        killed(view, Signal::KILL);
        let broken = b"\0\0\xff no place\npage=\n";
        std::fs::write(file(&sample), broken).expect("write");
        let mut view = ready(&sample, &LAST_PAGE);
        view.wait_for("the first page", |v| first_page(&v.text()));
        let mode = |bits| std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(home(&sample), mode(0o500)).expect("read-only");
        let refuses = std::fs::write(home(&sample).join("probe"), "").is_err();
        view.press("3");
        view.wait_for("the page", |v| v.text().contains("Errors"));
        view.press("q");
        let status = view.ends_within(ENDS);
        std::fs::set_permissions(home(&sample), mode(0o700)).expect("as before");
        assert!(status.success());
        view.is_given_back();
        let said = view.text().to_lowercase();
        assert!(!said.contains("last-page"), "nobody is told");
        if refuses {
            let now = std::fs::read(file(&sample)).expect("the file");
            assert_eq!(now, broken, "the file is as it was");
        }
    });
}
