//! Each page's sections in their order, the choices' columns lined up, and the project's other
//! files as rows.

use super::{GLOBAL, LOCAL, PROJECT, line, on_with, rows_of};
use crate::app::Msg;
use crate::catalogue::{Catalogue, Entry, From, Held, Kind, Layer};
use crate::cx::Offered;
use crate::testing::catalogue::story as settings_story;
use crate::testing::{Stage, story};
use crate::theme::{Role, Scheme, Theme};

/// The column where `text` starts on the screen's line that holds `row`.
fn column(screen: &str, row: &str, text: &str) -> usize {
    let line = line(screen, row);
    let at = line
        .find(text)
        .unwrap_or_else(|| panic!("no {text:?} in {line}"));
    line[..at].chars().count()
}

#[test]
fn global_shows_its_sections_in_order_with_storage_remote_and_experimental() {
    let screen = on_with(settings_story(), story(), GLOBAL, "", (200, 200)).screen(200, 200);
    let boxes = [
        "│ ╭ General ",
        "│ ╭ Test ",
        "│ ╭ Resources ",
        "│ ╭ Abilities ",
        "│ ╭ Storage ",
        "│ ╭ Remote ",
        "│ ╭ Experimental ",
    ];
    let rows = rows_of(&screen, &boxes);
    assert!(rows.is_sorted(), "{rows:?}\n{screen}");
    // Setup's choices stand in their sections, with no box of their own.
    assert!(!screen.contains("╭ Setup"), "{screen}");
    let [general, test, resources] = [rows[0], rows[1], rows[2]];
    let [theme, cores] = [
        rows_of(&screen, &["Colours of the live view"])[0],
        rows_of(&screen, &["Cores tests may use"])[0],
    ];
    assert!(general < theme && theme < test, "{screen}");
    assert!(resources < cores && cores < rows[3], "{screen}");
    for said in [
        "Build folders",
        "Room left",
        "fastgate cache prune --apply",
        "fastgate db gc",
        "Nothing to set yet",
        "Nothing is experimental in this version.",
    ] {
        assert!(screen.contains(said), "{said}\n{screen}");
    }
}

#[test]
fn a_storage_command_is_copied_by_enter() {
    let stage = super::at_row(story(), "command:2", "enter", (160, 120));
    let sent = format!("{:?}", stage.did);
    assert!(sent.contains("fastgate cache prune --apply"), "{sent}");
    assert!(stage.screen(160, 120).contains("Build folders"));
}

#[test]
fn the_pick_and_the_recommendation_line_up_and_the_recommended_one_is_green() {
    let stage = super::stage(story(), "", 200, 80);
    let screen = stage.screen(200, 80);
    let titles = ["Cores tests may use", "Tips after a run", "Stored passes"];
    let marks: Vec<usize> = titles
        .iter()
        .map(|t| column(&screen, t, "✓ recommended"))
        .collect();
    assert!(
        marks.windows(2).all(|w| w[0] == w[1]),
        "{marks:?}\n{screen}"
    );
    // Every pick stands in one column, whatever its section.
    let pick = column(&screen, "Tips after a run", "on ");
    assert_eq!(
        column(&screen, "Cores tests may use", "24 cores"),
        pick,
        "{screen}"
    );
    let buffer = stage.styled(200, 80);
    let row = rows_of(&screen, &["Cores tests may use"])[0];
    let x = u16::try_from(marks[0]).expect("fits");
    let ok = Theme::exact(Scheme::Violet).span(Role::Ok, "✓").style.fg;
    let row = u16::try_from(row).expect("fits");
    assert_eq!(Some(buffer[(x, row)].fg), ok, "{screen}");
}

#[test]
fn a_pick_off_the_recommended_one_shows_that_one_dim_in_the_same_column() {
    let mut choices = crate::testing::choices::all();
    let cores = choices.iter_mut().find(|c| c.key == "reserve.cpu");
    let cores = cores.expect("the story offers it");
    cores.picked = (cores.recommended + 1) % cores.options.len();
    let recommended = cores.options[cores.recommended].label.clone();
    let mut stage = Stage::new(story()).theme(Theme::exact(Scheme::Violet));
    stage.settings = settings_story();
    stage.send(Msg::Catalogue(Ok(settings_story())));
    stage.app().offered = Offered::Read(choices);
    stage.press(GLOBAL);
    let screen = stage.screen(200, 80);
    let at = column(&screen, "Cores tests may use", &recommended);
    assert_eq!(
        at,
        column(&screen, "Tips after a run", "✓ recommended"),
        "{screen}"
    );
    assert!(
        !line(&screen, "Cores tests may use").contains('✓'),
        "{screen}"
    );
}

/// The story's settings with a boundary's file of the project, a person's own file, a value set
/// in the boundary's file and a language's setting.
fn with_files() -> Catalogue {
    let mut catalogue = settings_story();
    let root = catalogue.root.clone().unwrap_or_default();
    let web = format!("{root}/.fastgate/boundaries/web.toml");
    let parallel = catalogue
        .entries
        .iter_mut()
        .find(|e| e.key == "test.parallel");
    parallel.expect("the story has it").set = vec![Held {
        value: "false".into(),
        from: From::Layer(Layer::Project),
        file: format!("{web}:3"),
    }];
    catalogue.entries.push(Entry {
        key: "rust.features".into(),
        group: "rust".into(),
        about: "The Cargo features the checks build with.".into(),
        kind: Kind::List,
        default: None,
        name: "features".into(),
        files: [Layer::Project, Layer::Local]
            .map(|layer| (layer, "fastgate.yaml".into()))
            .into(),
        set: Vec::new(),
        note: None,
        setup: None,
    });
    catalogue
}

#[test]
fn the_project_s_other_files_are_rows_and_a_value_set_there_names_its_file() {
    let page = |keys: &str| on_with(with_files(), story(), keys, "", (200, 90)).screen(200, 90);
    let (project, local) = (page(PROJECT), page(LOCAL));
    let files = |page: &str, file: &str| {
        let at = rows_of(page, &["╭ Files"])[0];
        page.lines().skip(at).any(|row| row.contains(file))
    };
    assert!(
        files(&project, ".fastgate/boundaries/web.toml"),
        "{project}"
    );
    // A person's own page lists only their own files.
    assert!(!files(&local, "boundaries/web.toml"), "{local}");
    assert!(
        line(&local, ".fastgate/local/mine.toml").contains("1 setting"),
        "{local}"
    );
    assert!(
        line(&project, "parallel ").contains(".fastgate/boundaries/web.toml"),
        "{project}"
    );
    // The project's own shape comes first, and its files last.
    let rows = rows_of(
        &project,
        &["╭ General", "╭ Boundary core", "╭ Rules", "╭ Test"],
    );
    assert!(rows.is_sorted(), "{rows:?}\n{project}");
    let [languages, files] = [
        rows_of(&project, &["╭ Languages "])[0],
        rows_of(&project, &["╭ Files"])[0],
    ];
    assert!(rows[3] < languages && languages < files, "{project}");
}

#[test]
fn the_languages_are_one_box_with_a_heading_for_each_and_every_rust_setting_under_rust() {
    let screen = on_with(with_files(), story(), GLOBAL, "", (200, 200)).screen(200, 200);
    assert_eq!(screen.matches("╭ Languages").count(), 1, "{screen}");
    let start = rows_of(&screen, &["╭ Languages "])[0];
    let names: Vec<String> = screen
        .lines()
        .skip(start + 1)
        .filter_map(|line| line.split('│').nth(3))
        .take_while(|row| !row.is_empty())
        .map(|row| row.split_whitespace().next().unwrap_or("").to_owned())
        .collect();
    let wanted = [
        "Rust",
        "no-deps",
        "test.doctests",
        "",
        "Python",
        "paths",
        "",
        "TypeScript",
        "runner",
        "",
        "Go",
        "tags",
    ];
    assert_eq!(names[..wanted.len().min(names.len())], wanted, "{screen}");
}

#[test]
fn a_heading_comes_into_view_with_its_first_row_and_is_no_row_itself() {
    let mut stage = on_with(with_files(), story(), GLOBAL, "", (120, 30));
    let before = super::to(&mut stage, "setting:python.paths");
    let before = before.split_whitespace().count();
    let all = stage.app().shown.as_ref().expect("rows").rows.len();
    // From the page's end up to it, so the row comes in at the top of the window.
    let up = vec!["up"; all - 1 - before].join(" ");
    stage.press(&format!("G {up}"));
    let screen = stage.screen(120, 30);
    assert!(screen.contains("▌paths"), "{screen}");
    let rows = rows_of(&screen, &["Python ", "▌paths"]);
    assert_eq!(rows[1], rows[0] + 1, "{screen}");
}

#[test]
fn a_file_s_row_copies_its_path() {
    let mut stage = on_with(with_files(), story(), PROJECT, "", (200, 90));
    let down = super::to(&mut stage, "file:");
    stage.press(&format!("{down} c"));
    let sent = format!("{:?}", stage.did);
    assert!(
        sent.contains(
            "Copy(\"/home/dev/projects/fastgate/.worktrees/slot-3/ci/fastgate.ci.toml\")"
        ),
        "{sent}"
    );
}
