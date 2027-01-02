use super::choices::{Machine, Spot, defs, ram_gib};
use super::write::{Now, changes, plan, write};
use super::*;
use fastgate_base::config_files::MAIN;
use fastgate_store::{Located, Source};
use fastgate_tui::Scheme;
use fastgate_tui::setup::Move;
use fastgate_workspace::config::edit::{Edit, Setting, edited};
use fastgate_workspace::config::form::home::faults;

mod sample;

const EVERYTHING: Machine = Machine {
    cleans_builds: true,
    ram_builds: true,
    ram_gib: Some(4),
    ram_most_gib: Some(16),
    threads: Some(16),
    disk: Some((32 << 30, "/dev/shm")),
    room_gib: Some(32),
    memory_bytes: Some(64 << 30),
    used_gib: Some(20),
    ci: false,
    reserve_cpu: None,
};

fn located(dir: &std::path::Path) -> Located {
    Located {
        path: dir.join("home"),
        source: Source::Variable,
    }
}

/// The defs and the form over the home at `located`, as `run` makes them.
fn read(located: &Located, machine: &Machine) -> (Vec<Def>, Now, Form, Vec<Option<Setting>>) {
    let now = Now::read(&located.path).expect("read");
    let mut defs = defs(machine);
    let (form, set) = form(&mut defs, &now, machine).expect("form");
    (defs, now, form, set)
}

fn at(form: &Form, key: &str) -> usize {
    form.choices
        .iter()
        .position(|c| c.key == key)
        .expect("choice")
}

#[test]
fn every_choice_recommends_fastgates_default_and_the_theme_offers_every_scheme() {
    let defaults = fastgate_workspace::config::form::keys::home::Home::default();
    let defs = defs(&EVERYTHING);
    let keys: Vec<&str> = defs.iter().map(|d| d.spot.name()).collect();
    assert_eq!(
        keys,
        [
            "theme",
            "reserve.cpu",
            "reserve.memory",
            "reserve.idle-cores",
            "reserve.priority",
            "show-insights",
            "retention.max-pass-bytes",
            "retention.history-days",
            "retention.cache-days",
            "retention.old-builds-after-days",
            "retention.old-builds-keep",
            "ram.budget",
            "ram.empty-after",
        ]
    );
    let recommended = |key: &str| {
        let def = defs.iter().find(|d| d.spot.name() == key).expect("def");
        def.options[def.recommended].value.clone()
    };
    assert_eq!(
        recommended("theme"),
        Some(Setting::Text(Scheme::Violet.name().into()))
    );
    let theme = &defs[0];
    assert_eq!(theme.options.len(), Scheme::ALL.len(), "read from the code");
    assert_eq!(
        recommended("show-insights"),
        Some(Setting::Flag(
            defaults.show_insights.is_none_or(|s| s.value)
        ))
    );
    let kept = &defaults.retention;
    for (key, days) in [
        ("retention.history-days", kept.history_days),
        ("retention.cache-days", kept.cache_days),
    ] {
        assert_eq!(recommended(key), Some(Setting::Number(days.into())));
    }
    assert_eq!(
        recommended("retention.old-builds-after-days"),
        Some(Setting::Number(
            defaults.retention.old_builds_after_days.into()
        ))
    );
    assert_eq!(
        recommended("retention.old-builds-keep"),
        Some(Setting::Number(defaults.retention.old_builds_keep.into()))
    );
    for (key, default) in [
        ("reserve.idle-cores", "keep"),
        ("reserve.priority", "normal"),
        ("ram.empty-after", "4h"),
    ] {
        assert_eq!(recommended(key), Some(Setting::Text(default.into())));
    }
    assert_eq!(recommended("ram.budget"), None, "off: builds stay on disk");
    assert!(defs.iter().all(|d| !d.helps.is_empty()));
}

/// The two belong together: each says what it does in cores here, and that lending the reserve
/// at the normal priority is the bad pair for a machine a person works on.
#[test]
fn the_two_rules_for_a_busy_machine_say_their_cores_and_name_the_bad_pair() {
    let defs = defs(&EVERYTHING);
    let def = |key: &str| defs.iter().find(|d| d.spot.name() == key).expect("def");
    let (idle, priority) = (def("reserve.idle-cores"), def("reserve.priority"));
    let says = |def: &Def, at: usize| def.options[at].says.clone();
    assert!(
        says(idle, 0).contains("12 of 16 cores"),
        "{}",
        says(idle, 0)
    );
    assert!(
        says(idle, 1).contains("16 of 16 cores"),
        "{}",
        says(idle, 1)
    );
    assert!(says(idle, 1).contains("takes longer"), "{}", says(idle, 1));
    assert!(idle.helps.contains("priority `low`"), "{}", idle.helps);
    assert!(priority.helps.contains("`lend`"), "{}", priority.helps);
    assert!(
        says(priority, 1).contains("time limit"),
        "{}",
        says(priority, 1)
    );
    assert!(
        says(priority, 1).contains("container"),
        "{}",
        says(priority, 1)
    );
}

#[test]
fn the_cores_a_lone_run_uses_follow_the_reserve_set_now() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    std::fs::write(
        located.path.join("fastgate.yaml"),
        "reserve:\n  cpu: \"2\"\n",
    )
    .expect("seed");
    let (ground, _) = ground_at(located, EVERYTHING.clone()).expect("ground");
    let idle = ground
        .defs
        .iter()
        .find(|d| d.spot.name() == "reserve.idle-cores");
    let says = &idle.expect("def").options[0].says;
    assert!(says.contains("14 of 16 cores"), "{says}");
}

#[test]
fn a_system_without_the_feature_is_not_offered_it() {
    let keys: Vec<&str> = defs(&Machine {
        cleans_builds: false,
        ram_builds: false,
        ram_gib: None,
        ram_most_gib: None,
        threads: None,
        disk: None,
        room_gib: None,
        memory_bytes: None,
        used_gib: None,
        ci: false,
        reserve_cpu: None,
    })
    .iter()
    .map(|d| d.spot.name())
    .collect();
    assert!(
        !keys
            .iter()
            .any(|k| k.starts_with("ram.") || k.starts_with("retention.old-builds"))
    );
    assert_eq!(
        ram_gib(7 << 30),
        None,
        "a quarter under 2 GiB offers nothing"
    );
    assert_eq!(ram_gib(8 << 30), Some(2));
    assert_eq!(ram_gib(1 << 40), Some(256), "no most of its own");
}

/// The person decides how much memory builds may keep: a recommendation warns and hides nothing.
#[test]
fn every_size_of_rust_builds_in_memory_can_be_picked_and_only_warns_past_the_recommendation() {
    let sizes = |machine: &Machine| -> Vec<(String, bool, String)> {
        let defs = defs(machine);
        let def = defs.iter().find(|d| d.spot.name() == "ram.budget");
        let options = &def.expect("offered on every Linux computer").options;
        let manual = options.iter().filter(|o| o.row.is_some());
        manual
            .map(|o| (o.label.clone(), o.warns, o.says.clone()))
            .collect()
    };
    let small = sizes(&Machine {
        ram_gib: None,
        ram_most_gib: Some(0),
        room_gib: Some(7),
        memory_bytes: Some(14 << 30),
        ..EVERYTHING
    });
    assert_eq!(small.len(), 14, "up to all the memory");
    assert!(small.iter().all(|(_, warns, _)| *warns));
    assert!(small[1].2.contains("less than 32 GB"), "{}", small[1].2);
    assert!(!small[6].2.contains("7 GiB free"), "{}", small[6].2);
    assert!(small[7].2.contains("7 GiB free"), "{}", small[7].2);
    let large = sizes(&EVERYTHING);
    assert_eq!(large.len(), 64);
    assert!(large[63].2.contains("size=64G /dev/shm"));
    let first = large.iter().find(|(_, warns, _)| *warns).expect("one");
    assert_eq!(first.0, "17 GiB");
    assert!(first.2.contains("16 GiB recommended"), "{}", first.2);
}

#[test]
fn an_empty_home_picks_every_recommendation_and_taking_them_writes_nothing() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    let (defs, now, form, set) = read(&located, &EVERYTHING);
    assert!(form.choices.iter().all(|c| c.picked == c.recommended));
    assert!(set.iter().all(Option::is_none));
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    let none = changes(&defs, &picked, &set);
    assert!(none.is_empty());
    assert_eq!(plan(&none), ["nothing: every choice stays as it is"]);
    assert!(write(&located, &now, &none).expect("write").is_empty());
    assert!(!located.path.exists(), "the home is not even made");
}

#[test]
fn a_changed_pick_writes_only_that_key_keeping_comments_and_the_theme_goes_to_tui_toml() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.yaml");
    std::fs::write(&global, "# mine\nreserve:\n  # keep\n  memory: 8GiB\n").expect("seed");
    let (defs, now, mut form, set) = read(&located, &EVERYTHING);
    // One page each, in order: the second option of each.
    for key in [
        "theme",
        "reserve.cpu",
        "reserve.idle-cores",
        "reserve.priority",
        "show-insights",
    ] {
        if key == "reserve.idle-cores" {
            form.step(Move::Next);
        }
        assert_eq!(
            form.page(),
            fastgate_tui::setup::Page::Choice(at(&form, key))
        );
        form.step(Move::Down);
        form.step(Move::Next);
    }
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    let made = changes(&defs, &picked, &set);
    let second = Scheme::ALL[(defs[0].recommended + 1) % Scheme::ALL.len()].name();
    assert_eq!(
        plan(&made),
        [
            format!("tui.toml: theme = \"{second}\""),
            "fastgate.yaml: reserve.cpu: 50%".to_owned(),
            "fastgate.yaml: reserve.idle-cores: lend".to_owned(),
            "fastgate.yaml: reserve.priority: low".to_owned(),
            "fastgate.yaml: show-insights: false".to_owned(),
        ]
    );
    let files = write(&located, &now, &made).expect("write");
    assert_eq!(files, [global.clone(), located.path.join("tui.toml")]);
    let text = std::fs::read_to_string(&global).expect("read");
    assert_eq!(
        text,
        "# mine\nreserve:\n  # keep\n  memory: 8GiB\n  cpu: 50%\n  idle-cores: lend\n  \
         priority: low\n\nshow-insights: false\n"
    );
    assert_eq!(
        crate::commands::tui::settings::saved_theme(&located.path)
            .expect("theme")
            .as_deref(),
        Some(second)
    );
    let (defs, _, form, set) = read(&located, &EVERYTHING);
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert!(
        changes(&defs, &picked, &set).is_empty(),
        "read back, nothing more to write"
    );
}

#[test]
fn a_set_value_is_kept_even_when_it_is_no_option_and_turning_ram_off_removes_its_key() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.yaml");
    std::fs::write(&global, "reserve:\n  cpu: 40%\n\nram:\n  budget: 4GiB\n").expect("seed");
    let (defs, now, mut form, set) = read(&located, &EVERYTHING);
    let cpu = &form.choices[at(&form, "reserve.cpu")];
    assert_eq!(
        cpu.picked_label(),
        "9 cores (set now)",
        "40% of 16 kept free"
    );
    assert!(
        cpu.options[cpu.picked + 1].row.is_some(),
        "before the manual row, which stays last"
    );
    assert_eq!(
        form.choices[at(&form, "ram.budget")].picked_label(),
        "4 GiB"
    );
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert!(changes(&defs, &picked, &set).is_empty(), "--yes keeps both");
    for _ in 0..at(&form, "ram.budget") {
        form.step(Move::Next);
    }
    form.step(Move::Up);
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    let made = changes(&defs, &picked, &set);
    assert_eq!(
        plan(&made),
        ["fastgate.yaml: remove ram.budget, so the default holds"]
    );
    write(&located, &now, &made).expect("write");
    let text = std::fs::read_to_string(&global).expect("read");
    assert_eq!(text, "reserve:\n  cpu: 40%\n");
}

#[test]
fn a_count_of_cores_is_picked_on_the_manual_row_and_its_arrows_change_it() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    std::fs::write(
        located.path.join("fastgate.yaml"),
        "reserve:\n  cpu: \"3\"\n",
    )
    .expect("seed");
    let (defs, _, mut form, set) = read(&located, &EVERYTHING);
    let cpu = at(&form, "reserve.cpu");
    assert_eq!(
        form.choices[cpu].picked_label(),
        "13 cores",
        "3 of 16 kept free"
    );
    assert_eq!(
        form.choices[cpu].options.len(),
        4 + 16,
        "1 to 16 of 16 cores"
    );
    form.step(Move::Next);
    form.step(Move::Right);
    assert_eq!(form.choices[cpu].picked_label(), "14 cores");
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert_eq!(
        plan(&changes(&defs, &picked, &set)),
        ["fastgate.yaml: reserve.cpu: \"2\""]
    );
    form.step(Move::Up);
    assert_eq!(
        form.choices[cpu].picked_label(),
        "All of this computer",
        "up leaves the row"
    );
    form.step(Move::Down);
    assert_eq!(
        form.choices[cpu].picked_label(),
        "12 cores",
        "and comes back on the count the recommended share uses"
    );
}

#[test]
fn a_global_file_fastgate_refuses_is_never_picked_over() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    std::fs::write(located.path.join("fastgate.yaml"), "reserve:\n  cpu: [1]\n").expect("seed");
    assert!(Now::read(&located.path).is_err());
}

/// Each choice is a key that the file knows, and an option that fastgate reads there.
#[test]
fn every_option_is_a_value_the_homes_file_takes() {
    for def in defs(&EVERYTHING) {
        let Spot::Home(key) = def.spot else { continue };
        let options = def.options.iter().filter_map(|o| o.value.clone());
        for to in options.map(Some) {
            let text = edited("", &[Edit { key, to }]).expect("written");
            let read = faults(&text, MAIN.as_ref());
            assert!(read.is_empty(), "{text}: {read:#?}");
        }
    }
}

#[test]
fn with_no_terminal_the_text_says_how_to_run_it_and_how_to_teach_an_agent() {
    let shown = text(How::NotAsked, &[], &[], &[], None);
    assert!(shown.contains("nothing was changed"), "{shown}");
    assert!(shown.contains("`fastgate setup`"), "{shown}");
    assert!(shown.contains("sids-plugin-marketplace"), "{shown}");
}

/// The recommended value is the default by whichever row it was picked, a number typed by hand too.
#[test]
fn the_recommended_value_picked_on_another_row_also_removes_the_key() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let text = "reserve:\n  cpu: 50%\n";
    std::fs::write(located.path.join("fastgate.yaml"), text).expect("seed");
    let (mut defs, _, form, set) = read(&located, &EVERYTHING);
    let cpu = form.choices.iter().position(|c| c.key == "reserve.cpu");
    let cpu = cpu.expect("offered");
    let def = &mut defs[cpu];
    def.options.push(def.options[def.recommended].clone());
    let mut picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    picked[cpu] = def.options.len() - 1;
    assert_eq!(
        plan(&changes(&defs, &picked, &set)),
        ["fastgate.yaml: remove reserve.cpu, so the default holds"]
    );
}

/// The view takes the recommended option by taking keys out of the file: a choice that is set
/// otherwise, and any other setting for itself.
#[test]
fn the_recommended_options_of_several_settings_are_the_keys_to_take_out() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let text =
        "reserve:\n  cpu: 50%\n  idle-cores: lend\n\nretention:\n  old-builds-after-days: 0\n";
    std::fs::write(located.path.join("fastgate.yaml"), text).expect("seed");
    let take = |keys: &[&str]| {
        let keys: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
        let (ground, form) = ground_at(located.clone(), EVERYTHING).expect("ground");
        recommended_in(&ground, form, &keys)
    };
    assert_eq!(
        take(&["reserve.cpu", "log.keep"]),
        ["reserve.cpu", "log.keep"]
    );
    assert_eq!(take(&["ram.budget"]), [""; 0]);
    let after = "retention.old-builds-after-days";
    assert_eq!(take(&[after]), [after]);
}

/// A person's file that can't be edited in place stays byte for byte, and the error names the line.
#[test]
fn a_file_that_cannot_be_edited_stays_as_it_is() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let file = located.path.join("fastgate.yaml");
    let mine = "# mine\nreserve: { cpu: 25%,\n  memory: 8GiB }\n";
    std::fs::write(&file, mine).expect("seed");
    let (ground, form) = ground_at(located, EVERYTHING).expect("ground");
    let low = 1;
    let Err(Failure(why)) = save_in(ground, form, "reserve.priority", low) else {
        panic!("written");
    };
    let line = why[0].location.as_ref().and_then(|at| at.line);
    assert_eq!(line, Some(2), "{why:#?}");
    assert!(why[0].cause.contains("change line 2 by hand"), "{why:#?}");
    assert_eq!(std::fs::read_to_string(&file).expect("read"), mine);
}

#[test]
fn the_live_view_saves_one_choice_and_writes_only_its_key() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.yaml");
    std::fs::write(&global, "# mine\nreserve:\n  memory: 8GiB\n").expect("seed");
    let save = |key: &str, picked: usize| {
        let (ground, form) = ground_at(located.clone(), EVERYTHING).expect("ground");
        save_in(ground, form, key, picked)
    };
    let (_, offered) = ground_at(located.clone(), EVERYTHING).expect("ground");
    let tips = &offered.choices[at(&offered, "show-insights")];
    let off = tips
        .options
        .iter()
        .position(|o| o.label == "off")
        .expect("off");
    assert_eq!(
        save("show-insights", off).expect("saved"),
        std::slice::from_ref(&global)
    );
    let text = std::fs::read_to_string(&global).expect("read");
    assert_eq!(
        text, "# mine\nreserve:\n  memory: 8GiB\n\nshow-insights: false\n",
        "every other choice, recommended or not, is left as it is"
    );
    assert!(
        !located.path.join("tui.toml").exists(),
        "the theme is not written"
    );
    let again = save("show-insights", off).expect("saved");
    assert!(again.is_empty(), "nothing changed, so nothing is written");
    let (_, read) = ground_at(located.clone(), EVERYTHING).expect("ground");
    assert_eq!(read.choices[at(&read, "show-insights")].picked, off);
    assert!(save("show-insights", 99).is_err(), "no such option");
    assert!(save("no.such-key", 0).is_err(), "no such choice");
}

#[test]
fn all_of_this_computer_sets_both_reserves_to_zero() {
    for ci in [false, true] {
        let machine = Machine { ci, ..EVERYTHING };
        let dir = tempfile::tempdir().unwrap();
        let home = located(dir.path());
        let (defs, now, form, set) = read(&home, &machine);
        let mut picks: Vec<_> = form.choices.iter().map(|c| c.picked).collect();
        for key in ["reserve.cpu", "reserve.memory"] {
            let i = at(&form, key);
            let all = defs[i]
                .options
                .iter()
                .position(|o| o.label == "All of this computer")
                .unwrap();
            assert_eq!(picks[i] == all, ci);
            picks[i] = all;
        }
        let changes = changes(&defs, &picks, &set);
        if ci {
            assert!(changes.is_empty());
            continue;
        }
        write(&home, &now, &changes).unwrap();
        let config = fastgate_workspace::config::load_global(&home.path).unwrap();
        assert_eq!(config.global.reserve.cpu.value, "0%");
        assert_eq!(config.global.reserve.memory.unwrap().value, "0%");
    }
}

#[test]
fn the_ram_cache_keeps_existing_limits_and_idle_settings() {
    for budget in ["0GiB", "4GiB", "25%"] {
        let dir = tempfile::tempdir().expect("temp");
        let located = located(dir.path());
        std::fs::create_dir_all(&located.path).unwrap();
        let path = located.path.join("fastgate.yaml");
        let original = format!("# mine\nram: {{ budget: {budget}, empty-after: never }}\n");
        std::fs::write(&path, &original).unwrap();
        let (defs, now, form, set) = read(&located, &EVERYTHING);
        assert_eq!(
            form.choices[at(&form, "ram.budget")].title,
            "RAM cache limit"
        );
        assert_eq!(
            form.choices[at(&form, "ram.empty-after")].picked_label(),
            "never"
        );
        let picked: Vec<_> = form.choices.iter().map(|c| c.picked).collect();
        let made = changes(&defs, &picked, &set);
        assert!(made.is_empty(), "{budget}");
        write(&located, &now, &made).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    }
}
