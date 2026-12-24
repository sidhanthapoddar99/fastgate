use super::choices::{Machine, Spot, defs, ram_gib};
use super::write::{Now, changes, plan, write};
use super::*;
use fastgate_store::{Located, Source};
use fastgate_tui::Scheme;
use fastgate_tui::setup::Move;
use fastgate_workspace::config::edit::Setting;
use fastgate_workspace::config::load_global;

mod sample;

const EVERYTHING: Machine = Machine {
    cleans_builds: true,
    ram_gib: Some(4),
    threads: Some(16),
    room_gib: Some(32),
    memory_gib: Some(64),
    used_gib: Some(20),
    reserve_cpu: None,
};

fn located(dir: &std::path::Path) -> Located {
    Located {
        path: dir.join("home"),
        source: Source::Variable,
    }
}

/// The defs and the form over the home at `located`, as `run` makes them.
fn read(located: &Located, machine: &Machine) -> (Vec<Def>, Now, Form, Vec<Held>) {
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
    let defaults = fastgate_workspace::config::global::GlobalFile::default();
    let defs = defs(&EVERYTHING);
    let keys: Vec<String> = defs.iter().map(|d| d.spot.name()).collect();
    assert_eq!(
        keys,
        [
            "theme",
            "reserve.cpu",
            "reserve.idle-cores",
            "reserve.priority",
            "general.show-insights",
            "retention.max-pass-bytes",
            "retention.history-days",
            "retention.cache-days",
            "retention.old-builds-after-days",
            "retention.old-builds-keep",
            "ram.budget"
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
        recommended("general.show-insights"),
        Some(Setting::Flag(
            defaults.general.show_insights.is_none_or(|s| s.value)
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
        located.path.join("fastgate.toml"),
        "[reserve]\ncpu = \"2\"\n",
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
    let keys: Vec<String> = defs(&Machine {
        cleans_builds: false,
        ram_gib: None,
        threads: None,
        room_gib: None,
        memory_gib: None,
        used_gib: None,
        reserve_cpu: None,
    })
    .iter()
    .map(|d| d.spot.name())
    .collect();
    assert!(
        !keys
            .iter()
            .any(|k| k == "ram.budget" || k.starts_with("retention.old-builds"))
    );
    assert_eq!(
        ram_gib(7 << 30),
        None,
        "a quarter under 2 GiB offers nothing"
    );
    assert_eq!(ram_gib(8 << 30), Some(2));
    assert_eq!(ram_gib(1 << 40), Some(256), "no most of its own");
}

#[test]
fn an_empty_home_picks_every_recommendation_and_taking_them_writes_nothing() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    let (defs, now, form, set) = read(&located, &EVERYTHING);
    assert!(form.choices.iter().all(|c| c.picked == c.recommended));
    assert!(set.iter().all(|h| *h == Held::default()));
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
    let global = located.path.join("fastgate.toml");
    std::fs::write(&global, "# mine\n[reserve]\n# keep\nmemory = \"8GiB\"\n").expect("seed");
    let (defs, now, mut form, set) = read(&located, &EVERYTHING);
    // One page each, in order: the second option of each.
    for key in [
        "theme",
        "reserve.cpu",
        "reserve.idle-cores",
        "reserve.priority",
        "general.show-insights",
    ] {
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
            "fastgate.toml: reserve.cpu = \"50%\"".to_owned(),
            "fastgate.toml: reserve.idle-cores = \"lend\"".to_owned(),
            "fastgate.toml: reserve.priority = \"low\"".to_owned(),
            "fastgate.toml: general.show-insights = false".to_owned(),
        ]
    );
    let files = write(&located, &now, &made).expect("write");
    assert_eq!(files, [global.clone(), located.path.join("tui.toml")]);
    let text = std::fs::read_to_string(&global).expect("read");
    assert!(
        text.starts_with("# mine\n[reserve]\n# keep\nmemory = \"8GiB\"\ncpu = \"50%\"\nidle-cores = \"lend\"\npriority = \"low\"\n"),
        "{text}"
    );
    let loaded = load_global(&located.path).expect("loads");
    assert_eq!(
        loaded.global.general.show_insights.map(|s| s.value),
        Some(false)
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
    let global = located.path.join("fastgate.toml");
    std::fs::write(
        &global,
        "[reserve]\ncpu = \"40%\"\n\n[ram]\nbudget = \"4GiB\"\n",
    )
    .expect("seed");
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
        ["fastgate.toml: remove ram.budget, so the default holds"]
    );
    write(&located, &now, &made).expect("write");
    let text = std::fs::read_to_string(&global).expect("read");
    assert_eq!(text, "[reserve]\ncpu = \"40%\"\n");
    assert_eq!(
        load_global(&located.path).expect("loads").global.ram.budget,
        None
    );
}

#[test]
fn a_count_of_cores_is_picked_on_the_manual_row_and_its_arrows_change_it() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    std::fs::write(
        located.path.join("fastgate.toml"),
        "[reserve]\ncpu = \"3\"\n",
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
        3 + 16,
        "1 to 16 of 16 cores"
    );
    form.step(Move::Next);
    form.step(Move::Right);
    assert_eq!(form.choices[cpu].picked_label(), "14 cores");
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert_eq!(
        plan(&changes(&defs, &picked, &set)),
        ["fastgate.toml: reserve.cpu = \"2\""]
    );
    form.step(Move::Up);
    assert_eq!(
        form.choices[cpu].picked_label(),
        "14 cores (90%)",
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
    std::fs::write(located.path.join("fastgate.toml"), "[reserve]\ncpu = [1]\n").expect("seed");
    assert!(Now::read(&located.path).is_err());
}

#[test]
fn the_key_names_match_the_global_schema() {
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../schemas/fastgate.global.schema.json"
    ))
    .expect("schema");
    let text = schema.to_string();
    for def in defs(&EVERYTHING) {
        if let Spot::Global(key) = def.spot {
            assert!(text.contains(&format!("\"{}\"", key.name)), "{key}");
            assert!(text.contains(&format!("\"{}\"", key.table)), "{key}");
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

#[test]
fn passes_off_writes_reuse_false_turning_them_on_removes_it_and_a_reuse_set_by_hand_stays() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.toml");
    let (defs, now, form, set) = read(&located, &EVERYTHING);
    let passes = at(&form, "retention.max-pass-bytes");
    let pick = |label: &str| {
        let mut picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
        picked[passes] = form.choices[passes]
            .options
            .iter()
            .position(|o| o.label == label)
            .expect("offered");
        picked
    };
    let off = changes(&defs, &pick("off"), &set);
    assert_eq!(plan(&off), ["fastgate.toml: cache.reuse = false"]);
    write(&located, &now, &off).expect("write");
    assert_eq!(
        load_global(&located.path)
            .expect("loads")
            .global
            .cache
            .reuse
            .value,
        fastgate_workspace::config::keys::reuse::Reuse::Nothing
    );

    let (defs, _, form, set) = read(&located, &EVERYTHING);
    assert_eq!(
        form.choices[passes].picked_label(),
        "off",
        "read back as off"
    );
    let mut picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    picked[passes] = form.choices[passes].recommended;
    assert_eq!(
        plan(&changes(&defs, &picked, &set)),
        ["fastgate.toml: remove cache.reuse, so the default holds"]
    );

    std::fs::write(&global, "[cache]\nreuse = \"whole\"\n").expect("seed");
    let (defs, _, form, set) = read(&located, &EVERYTHING);
    assert_eq!(form.choices[passes].picked_label(), "512 MiB");
    let picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert!(changes(&defs, &picked, &set).is_empty(), "\"whole\" stays");
}

/// The recommended value is the default by whichever row it was picked, a number typed by hand too.
#[test]
fn the_recommended_value_picked_on_another_row_also_removes_the_key() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let text = "[reserve]\ncpu = \"50%\"\n";
    std::fs::write(located.path.join("fastgate.toml"), text).expect("seed");
    let (mut defs, _, form, set) = read(&located, &EVERYTHING);
    let cpu = form.choices.iter().position(|c| c.key == "reserve.cpu");
    let cpu = cpu.expect("offered");
    let def = &mut defs[cpu];
    def.options.push(def.options[def.recommended].clone());
    let mut picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    picked[cpu] = def.options.len() - 1;
    assert_eq!(
        plan(&changes(&defs, &picked, &set)),
        ["fastgate.toml: remove reserve.cpu, so the default holds"]
    );
}

/// The view takes the recommended option by taking keys out of the file: a choice stands for
/// every key it changes, by its name of today, and any other setting for itself.
#[test]
fn the_recommended_options_of_several_settings_are_the_keys_to_take_out() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let text = "[reserve]\ncpu = \"50%\"\nidle-cores = \"lend\"\n\n[cache]\nreuse = false\n\n\
                [retention]\nclean-old-builds = false\n";
    std::fs::write(located.path.join("fastgate.toml"), text).expect("seed");
    let take = |keys: &[&str]| {
        let keys: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
        let (ground, form) = ground_at(located.clone(), EVERYTHING).expect("ground");
        recommended_in(&ground, form, &keys)
    };
    assert_eq!(
        take(&["reserve.cpu", "log.keep"]),
        ["reserve.cpu", "log.keep"]
    );
    assert_eq!(take(&["retention.max-pass-bytes"]), ["cache.reuse"]);
    assert_eq!(
        take(&["retention.old-builds-after-days"]),
        ["retention.old-builds-after-days"]
    );
}

#[test]
fn an_old_cleanup_switch_reads_as_off_and_a_new_pick_replaces_it() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.toml");
    std::fs::write(&global, "[retention]\nclean-old-builds = false\n").expect("seed");
    let (defs, now, form, set) = read(&located, &EVERYTHING);
    let after = at(&form, "retention.old-builds-after-days");
    assert_eq!(form.choices[after].picked_label(), "off");
    let mut picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert!(changes(&defs, &picked, &set).is_empty(), "off stays off");
    picked[after] = form.choices[after].recommended;
    let made = changes(&defs, &picked, &set);
    assert_eq!(
        plan(&made),
        ["fastgate.toml: remove retention.old-builds-after-days, so the default holds"]
    );
    write(&located, &now, &made).expect("write");
    assert_eq!(std::fs::read_to_string(&global).expect("read"), "");
}

/// Every older name that a load still takes is what the file says, not only the switch above.
#[test]
fn a_choice_that_the_file_holds_by_an_older_name_is_read_and_replaced() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.toml");
    let kept = "# mine\n[reserve]\nmemory = \"8GiB\"\n";
    let old = "[builds]\nram-budget = \"8GiB\"\n\n[cache]\nmax-pass-bytes = 2147483648\n";
    std::fs::write(&global, format!("{kept}\n{old}")).expect("seed");
    let (defs, now, form, set) = read(&located, &EVERYTHING);
    let (memory, passes) = (
        at(&form, "ram.budget"),
        at(&form, "retention.max-pass-bytes"),
    );
    assert_eq!(set[memory].value, Some(Setting::Text("8GiB".into())));
    assert_eq!(set[passes].value, Some(Setting::Number(2 << 30)));
    let mut picked: Vec<usize> = form.choices.iter().map(|c| c.picked).collect();
    assert!(changes(&defs, &picked, &set).is_empty(), "all stays");
    picked[memory] = form.choices[memory].recommended;
    picked[passes] = defs[passes]
        .options
        .iter()
        .position(|o| o.value == Some(Setting::Number(1 << 30)))
        .expect("1 GiB is offered");
    write(&located, &now, &changes(&defs, &picked, &set)).expect("write");
    assert_eq!(
        std::fs::read_to_string(&global).expect("read"),
        format!("{kept}\n[retention]\nmax-pass-bytes = 1073741824\n")
    );
}

#[test]
fn the_live_view_saves_one_choice_and_writes_only_its_key() {
    let dir = tempfile::tempdir().expect("temp");
    let located = located(dir.path());
    std::fs::create_dir_all(&located.path).expect("home");
    let global = located.path.join("fastgate.toml");
    std::fs::write(&global, "# mine\n[reserve]\nmemory = \"8GiB\"\n").expect("seed");
    let save = |key: &str, picked: usize| {
        let (ground, form) = ground_at(located.clone(), EVERYTHING).expect("ground");
        save_in(ground, form, key, picked)
    };
    let (_, offered) = ground_at(located.clone(), EVERYTHING).expect("ground");
    let tips = &offered.choices[at(&offered, "general.show-insights")];
    let off = tips
        .options
        .iter()
        .position(|o| o.label == "off")
        .expect("off");
    assert_eq!(
        save("general.show-insights", off).expect("saved"),
        std::slice::from_ref(&global)
    );
    let text = std::fs::read_to_string(&global).expect("read");
    assert_eq!(
        text, "# mine\n[reserve]\nmemory = \"8GiB\"\n\n[general]\nshow-insights = false\n",
        "every other choice, recommended or not, is left as it is"
    );
    assert!(
        !located.path.join("tui.toml").exists(),
        "the theme is not written"
    );
    let again = save("general.show-insights", off).expect("saved");
    assert!(again.is_empty(), "nothing changed, so nothing is written");
    let (_, read) = ground_at(located.clone(), EVERYTHING).expect("ground");
    assert_eq!(read.choices[at(&read, "general.show-insights")].picked, off);
    assert!(save("general.show-insights", 99).is_err(), "no such option");
    assert!(save("no.such-key", 0).is_err(), "no such choice");
}
