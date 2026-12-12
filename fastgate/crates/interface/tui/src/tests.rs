//! Screens drawn on ratatui's test backend from a fixed document, compared with the committed
//! screens in `tests/screens.txt`. `FASTGATE_WRITE_SCREENS=1` writes that file again after a
//! deliberate change to a page; read its diff before committing it.

use crate::app::{Actions, App, Overlay};
use crate::pages::Page;
use crate::theme::{Scheme, Theme};
use crate::ui;
use fastgate_status::{Part, Status};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

const FIXTURE: &str = include_str!("../../../data/status/tests/fixtures/status.json");
const SCREENS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/screens.txt");
const W: u16 = 132;
const H: u16 = 40;

pub(super) fn fixture() -> Status {
    serde_json::from_str(FIXTURE).expect("the fixture is a status document")
}

pub(super) fn app(status: Status) -> App {
    let mut app = App::new(Theme::exact(Scheme::Violet));
    app.now_ms = status.at_ms + 3_000;
    app.status = Some(status);
    app
}

/// The screen as text, one line per row, trailing blanks cut.
pub(super) fn screen(app: &App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("a test terminal");
    term.draw(|f| ui::draw(f, app)).expect("a frame");
    let buf = term.backend().buffer();
    let mut out = String::new();
    for y in 0..h {
        let mut line = String::new();
        for x in 0..w {
            line.push_str(buf[(x, y)].symbol());
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[derive(Default)]
struct Fake {
    saved: RefCell<Vec<Scheme>>,
    logs: RefCell<Vec<PathBuf>>,
}

impl Actions for Fake {
    fn log(&self, path: &Path, _max: usize) -> Result<String, String> {
        self.logs.borrow_mut().push(path.to_owned());
        Ok("compiling api\ntest billing::invoices::rounds_half_even ... FAILED\nleft: 1.25 right: 1.24".into())
    }
    fn save_theme(&self, scheme: Scheme) -> Result<String, String> {
        self.saved.borrow_mut().push(scheme);
        Ok("/home/u/.fastgate/fastgate.toml".into())
    }
}

fn press(app: &mut App, actions: &Fake, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE), actions);
}

/// Every screen the committed file holds, by name.
fn screens() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for page in Page::ALL {
        let mut a = app(fixture());
        a.page = page;
        out.push((page.title().to_owned(), screen(&a, W, H)));
    }
    let fake = Fake::default();
    let mut a = app(fixture());
    a.page = Page::History;
    press(&mut a, &fake, KeyCode::Enter);
    out.push(("History, a run opened".into(), screen(&a, W, H)));
    let mut a = app(fixture());
    a.overlay = Some(Overlay::Help);
    out.push(("Help".into(), screen(&a, W, H)));
    out.push(("Every part unknown".into(), screen(&app(unknown()), W, H)));
    out.push(("Too small".into(), screen(&app(fixture()), 60, 12)));
    out
}

fn joined(screens: &[(String, String)]) -> String {
    screens
        .iter()
        .map(|(name, text)| format!("=== {name} ===\n{text}"))
        .collect()
}

#[test]
fn every_screen_matches_the_committed_screens() {
    let now = joined(&screens());
    if std::env::var_os("FASTGATE_WRITE_SCREENS").is_some() {
        std::fs::write(SCREENS, &now).expect("writing the screens");
        return;
    }
    let committed = std::fs::read_to_string(SCREENS).unwrap_or_default();
    if committed != now {
        let first = committed
            .lines()
            .zip(now.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(committed.lines().count().min(now.lines().count()));
        let context: Vec<&str> = now.lines().skip(first.saturating_sub(2)).take(6).collect();
        panic!(
            "the screens differ from {SCREENS} at line {}:\n{}\nrun with FASTGATE_WRITE_SCREENS=1 to write them again",
            first + 1,
            context.join("\n")
        );
    }
}

/// A document where nothing could be read.
fn unknown() -> Status {
    let mut s = fixture();
    let why = || "the queue's folder could not be read".to_owned();
    s.machine = Part::Unknown { why: why() };
    s.queue = Part::Unknown { why: why() };
    s.share = Part::Unknown { why: why() };
    s.history = Part::Unknown { why: why() };
    s.timings = Part::Unknown { why: why() };
    s.analytics = Part::Unknown { why: why() };
    s.insights = Some(Part::Unknown { why: why() });
    s.config = Part::Unknown { why: why() };
    s.capabilities
        .iter_mut()
        .for_each(|c| c.state = fastgate_status::Switch::Unknown);
    for p in &mut s.recent {
        p.busy_threads = None;
        p.memory_available = None;
        p.fastgate_cpu = None;
        p.fastgate_memory = None;
    }
    s
}

#[test]
fn a_part_that_cannot_be_read_shows_as_unknown_never_as_zero_or_idle() {
    for page in Page::ALL {
        let mut a = app(unknown());
        a.page = page;
        let text = screen(&a, W, H);
        if page != Page::Remote {
            assert!(text.contains("unknown"), "{}:\n{text}", page.title());
        }
        for idle in ["0 B", "0.0 of", "nothing runs or waits", "0 runs"] {
            assert!(
                !text.contains(idle),
                "{} shows {idle:?}:\n{text}",
                page.title()
            );
        }
    }
}

#[test]
fn an_unmeasured_run_makes_the_share_unknown_with_its_floor() {
    let text = screen(&app(fixture()), W, H);
    assert!(text.contains("CPU unknown (≥ 7.6 threads)"), "{text}");
    assert!(text.contains("memory unknown (≥ 9.0 GiB)"), "{text}");
}

#[test]
fn a_masked_value_is_drawn_masked() {
    let mut a = app(fixture());
    a.page = Page::Config;
    let text = screen(&a, W, H);
    assert!(text.contains("[redacted]"), "{text}");
}

#[test]
fn a_lease_whose_holder_ended_is_drawn_stale_not_running() {
    let mut status = fixture();
    if let Part::Read(q) = &mut status.queue {
        q.running[0].holder_alive = false;
    }
    let a = app(status);
    let text = screen(&a, W, H);
    assert!(text.contains("◌ stale  studio-3c1d2e4f5a6b"), "{text}");
    assert!(text.contains("● run    fastgate-77ab01cd23ef"), "{text}");
    assert!(text.contains("1 stale lease"), "{text}");
}

#[test]
fn an_unreadable_lease_is_named_and_no_project_reads_as_idle() {
    let mut status = fixture();
    if let Part::Read(share) = &mut status.share {
        share.unreadable_leases = 1;
        share.unmeasured += 1;
        for p in &mut share.projects {
            (p.cpu_threads, p.memory) = (None, None);
        }
    }
    let mut a = app(status);
    assert!(screen(&a, W, H).contains("1 unreadable lease"));
    a.page = Page::Machine;
    let text = screen(&a, W, H);
    assert!(text.contains("1 lease unreadable"), "{text}");
    assert!(text.contains("1 run could not be measured"), "{text}");
    assert!(!text.contains("using 0"), "{text}");
}

#[test]
fn a_filter_that_hides_every_share_says_so_for_that_project() {
    let mut a = app(fixture());
    a.page = Page::Machine;
    a.filter = Some("billing".into());
    let text = screen(&a, W, H);
    assert!(text.contains("no run of billing holds a lease"), "{text}");
}

#[test]
fn a_document_the_reader_stopped_sending_is_marked_stale() {
    let mut a = app(fixture());
    assert!(!screen(&a, W, H).contains("stale ·"));
    a.now_ms += 9_000;
    assert!(screen(&a, W, H).contains("stale · updated"));
}

#[test]
fn charts_with_no_scale_say_unknown_instead_of_a_flat_line() {
    // Earlier points were read, but the machine's size no longer is, so nothing gives the scale.
    let mut status = fixture();
    status.machine = Part::Unknown {
        why: "/proc/meminfo could not be read".into(),
    };
    let mut a = app(status);
    a.page = Page::Machine;
    let text = screen(&a, W, H);
    assert!(text.contains("CPU busy       unknown"), "{text}");
    assert!(text.contains("memory used    unknown"), "{text}");
}

#[test]
fn at_the_smallest_size_settings_still_shows_the_themes_enter_saves() {
    let mut a = app(fixture());
    a.page = Page::Settings;
    let text = screen(&a, 80, 20);
    assert!(text.contains("violet"), "{text}");
    assert!(text.contains("terminal"), "{text}");
}

#[test]
fn esc_clears_the_search_then_the_filter_and_never_quits() {
    let fake = Fake::default();
    let mut a = app(fixture());
    a.page = Page::History;
    a.search = "billing".into();
    a.filter = Some("studio-3c1d2e4f5a6b".into());
    press(&mut a, &fake, KeyCode::Esc);
    assert_eq!((a.search.as_str(), a.filter.is_some()), ("", true));
    press(&mut a, &fake, KeyCode::Esc);
    assert!(a.filter.is_none());
    press(&mut a, &fake, KeyCode::Esc);
    assert!(!a.quit, "Esc goes back; q quits");
}

#[test]
fn keys_move_between_pages_and_rows() {
    let fake = Fake::default();
    let mut a = app(fixture());
    press(&mut a, &fake, KeyCode::Char('4'));
    assert_eq!(a.page, Page::History);
    press(&mut a, &fake, KeyCode::Tab);
    assert_eq!(a.page, Page::Timings);
    press(&mut a, &fake, KeyCode::BackTab);
    press(&mut a, &fake, KeyCode::BackTab);
    assert_eq!(a.page, Page::Machine);
    press(&mut a, &fake, KeyCode::Char('4'));
    press(&mut a, &fake, KeyCode::Down);
    press(&mut a, &fake, KeyCode::Down);
    press(&mut a, &fake, KeyCode::Down);
    assert_eq!(a.selected(), 2, "the selection stops at the last run");
    press(&mut a, &fake, KeyCode::Char('q'));
    assert!(a.quit);
}

#[test]
fn opening_a_run_shows_its_failed_targets_log() {
    let fake = Fake::default();
    let mut a = app(fixture());
    a.page = Page::History;
    press(&mut a, &fake, KeyCode::Enter);
    let Some(Overlay::Run(view)) = &a.overlay else {
        panic!("no run opened");
    };
    assert_eq!(view.target, 0, "the failed target comes first");
    assert_eq!(
        fake.logs.borrow().as_slice(),
        [PathBuf::from(
            "/home/u/.fastgate/runs/studio-3c1d2e4f5a6b/20261201T100930-77c1/api.log"
        )]
    );
    let text = screen(&a, W, H);
    assert!(
        text.contains("billing::invoices::rounds_half_even ... FAILED"),
        "{text}"
    );
    press(&mut a, &fake, KeyCode::Right);
    assert_eq!(fake.logs.borrow().len(), 2, "the next target's log is read");
    press(&mut a, &fake, KeyCode::Esc);
    assert!(a.overlay.is_none());
    assert!(!a.quit, "Esc closes the run before it quits");
}

#[test]
fn the_project_filter_steps_through_projects_then_all() {
    let fake = Fake::default();
    let mut a = app(fixture());
    a.page = Page::History;
    press(&mut a, &fake, KeyCode::Char('p'));
    assert_eq!(a.filter.as_deref(), Some("fastgate-77ab01cd23ef"));
    assert_eq!(a.page.rows(&a), 1);
    press(&mut a, &fake, KeyCode::Char('p'));
    assert_eq!(a.filter.as_deref(), Some("studio-3c1d2e4f5a6b"));
    assert_eq!(a.page.rows(&a), 2);
    press(&mut a, &fake, KeyCode::Char('p'));
    assert_eq!(a.filter, None);
    assert_eq!(a.page.rows(&a), 3);
}

#[test]
fn search_keeps_the_runs_that_name_a_failed_case() {
    let fake = Fake::default();
    let mut a = app(fixture());
    a.page = Page::History;
    press(&mut a, &fake, KeyCode::Char('/'));
    for c in "half_even".chars() {
        press(&mut a, &fake, KeyCode::Char(c));
    }
    press(&mut a, &fake, KeyCode::Enter);
    assert!(!a.searching);
    assert_eq!(a.page.rows(&a), 1);
    press(&mut a, &fake, KeyCode::Char('/'));
    press(&mut a, &fake, KeyCode::Esc);
    assert_eq!(a.page.rows(&a), 3, "Esc clears the search");
}

#[test]
fn choosing_a_theme_saves_it_through_the_command_code() {
    let fake = Fake::default();
    let mut a = app(fixture());
    a.page = Page::Settings;
    press(&mut a, &fake, KeyCode::Down);
    press(&mut a, &fake, KeyCode::Enter);
    assert_eq!(fake.saved.borrow().as_slice(), [Scheme::Blue]);
    assert_eq!(a.theme.scheme, Scheme::Blue);
    assert!(
        a.toast
            .as_ref()
            .is_some_and(|(t, _)| t.contains("theme blue saved"))
    );
}

#[test]
fn refresh_is_asked_of_the_reader_not_done_on_the_screen() {
    let fake = Fake::default();
    let mut a = app(fixture());
    press(&mut a, &fake, KeyCode::Char('r'));
    assert!(a.refresh_asked);
}

#[test]
fn a_claim_is_drawn_as_a_claim_and_not_counted_as_running() {
    let mut status = fixture();
    let fastgate_status::Part::Read(q) = &mut status.queue else {
        panic!("the fixture's queue is read");
    };
    let mut claim = q.running[0].clone();
    (claim.claim, claim.threads, claim.memory) = (true, 0, 0);
    claim.target = "outputs of a run".into();
    let runs = q.running.len();
    q.running.push(claim);
    let mut a = app(status);
    a.page = Page::Queue;
    let text = screen(&a, W, H);
    assert!(text.contains("◇ claim"), "{text}");
    assert!(
        text.contains(&format!("· {runs} running and 1 claim ·")),
        "{text}"
    );
}

#[test]
fn the_badge_beside_now_counts_runs_and_not_their_claims() {
    let mut status = fixture();
    let fastgate_status::Part::Read(q) = &mut status.queue else {
        panic!("the fixture's queue is read");
    };
    let runs = q.running.len();
    for r in q.running.clone() {
        let mut claim = r;
        (claim.claim, claim.threads, claim.memory) = (true, 0, 0);
        q.running.push(claim);
    }
    let text = screen(&app(status), W, H);
    let now = text
        .lines()
        .find(|l| l.contains("1 Now"))
        .expect("the sidebar's Now");
    let badge = now.split('│').nth(1).expect("the sidebar cell").trim();
    assert!(badge.ends_with(&format!(" {runs}")), "{now}");
}

#[test]
fn a_project_whose_runs_all_run_inside_another_projects_run_does_not_read_as_idle() {
    let mut status = fixture();
    let fastgate_status::Part::Read(share) = &mut status.share else {
        panic!("the fixture's share is read");
    };
    let parent = share.projects[0].project.clone();
    let mut nested = share.projects[0].clone();
    nested.project = "nested-b".into();
    (
        nested.charged_runs,
        nested.threads_granted,
        nested.memory_granted,
    ) = (0, 0, 0);
    (nested.cpu_threads, nested.memory) = (None, None);
    nested.counted_in = vec![parent.clone()];
    // A project with its own unmeasured run and a nested one still says its own use is unknown.
    let mut both = nested.clone();
    both.project = "both-c".into();
    (both.runs, both.charged_runs, both.threads_granted) = (2, 1, 2);
    share.projects.extend([nested, both]);
    let mut a = app(status);
    a.page = Page::Machine;
    let text = screen(&a, W, H);
    let line = |name: &str| {
        text.lines()
            .find(|l| l.contains(name))
            .unwrap_or_else(|| panic!("{name}'s line in\n{text}"))
            .to_owned()
    };
    let nested = line("nested-b");
    let inside = format!("1 run · granted and measured inside {parent}'s run");
    assert!(nested.contains(&inside), "{nested}");
    let both = line("both-c");
    assert!(both.contains("2 runs · granted 2 threads"), "{both}");
    assert!(both.contains("· using unknown"), "{both}");
    // The other project's run goes on a line of its own, so a long name cannot cut it off.
    let more = format!("and more inside {parent}'s run");
    let below = text.lines().skip_while(|l| !l.contains("both-c")).nth(1);
    assert!(below.is_some_and(|l| l.contains(&more)), "{text}");
}

#[test]
fn a_run_inside_another_run_names_that_runs_project_on_the_queue_page() {
    let mut status = fixture();
    let fastgate_status::Part::Read(q) = &mut status.queue else {
        panic!("the fixture's queue is read");
    };
    (q.running[0].charged, q.running[0].parent_project) = (false, Some("parent-a".into()));
    let mut a = app(status);
    a.page = Page::Queue;
    let text = screen(&a, W, H);
    assert!(text.contains("· inside parent-a's run"), "{text}");
}

#[test]
fn analytics_says_where_a_nested_projects_use_is_as_the_machine_page_does() {
    let mut status = fixture();
    let fastgate_status::Part::Read(analytics) = &mut status.analytics else {
        panic!("the fixture's analytics are read");
    };
    let parent = analytics.projects[0].project.clone();
    let mut nested = analytics.projects[1].clone();
    nested.project = "nested-b".into();
    (nested.cache_hits, nested.saved_ms) = (Some(3), Some(60_000));
    (nested.cpu_threads, nested.memory) = (None, None);
    (nested.charged_runs, nested.counted_in) = (0, vec![parent.clone()]);
    let mut both = nested.clone();
    both.project = "both-c".into();
    both.charged_runs = 1;
    analytics.projects.extend([nested, both]);
    let mut a = app(status);
    a.page = Page::Analytics;
    let text = screen(&a, W, H);
    let row = text
        .lines()
        .find(|l| l.contains("nested-b") && !l.contains("granted"))
        .unwrap_or_else(|| panic!("nested-b's row in\n{text}"));
    assert_eq!(row.matches("inside").count(), 2, "{row}");
    let both = text
        .lines()
        .find(|l| l.contains("both-c") && !l.contains("more"))
        .unwrap_or_else(|| panic!("both-c's row in\n{text}"));
    assert_eq!(both.matches("unknown").count(), 2, "{both}");
    let all = format!("nested-b                granted and measured inside {parent}'s run");
    let some = format!("both-c                  and more inside {parent}'s run");
    assert!(text.contains(&all) && text.contains(&some), "{text}");
}
