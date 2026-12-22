use super::*;

impl Theme {
    /// The scheme as a terminal with 256 colours draws it.
    pub(crate) fn table(scheme: Scheme) -> Self {
        Self {
            scheme,
            depth: Depth::Table,
            signs: true,
        }
    }
}

fn every() -> Vec<Theme> {
    Scheme::ALL
        .into_iter()
        .flat_map(|s| [Theme::exact(s), Theme::table(s)])
        .collect()
}

#[test]
fn every_theme_is_found_by_its_name() {
    for s in Scheme::ALL {
        assert_eq!(Scheme::named(s.name()), Some(s));
    }
    assert_eq!(Scheme::named("pink"), None);
}

#[test]
fn enter_goes_through_every_theme_and_round_again() {
    let mut s = Scheme::Violet;
    let mut seen = Vec::new();
    for _ in Scheme::ALL {
        seen.push(s);
        s = s.next();
    }
    assert_eq!(seen, Scheme::ALL);
    assert_eq!(s, Scheme::Violet);
}

#[test]
fn the_terminal_theme_uses_only_the_terminals_own_colours() {
    let t = Theme::exact(Scheme::Terminal);
    let roles = [Role::Text, Role::Dim, Role::Accent, Role::Ok, Role::Warn]
        .into_iter()
        .chain([Role::Bad, Role::Measure])
        .map(|r| t.style(r));
    let phases = Phase::ALL.into_iter().map(|p| t.phase(p));
    let others = [t.base(), t.rail(), t.past(), t.selected()];
    for style in roles.chain(phases).chain(others) {
        for c in [style.fg, style.bg].into_iter().flatten() {
            assert!(!matches!(c, Color::Rgb(..) | Color::Indexed(_)), "{c:?}");
        }
    }
}

#[test]
fn greyscale_has_no_hue_and_what_needs_you_is_brighter() {
    let t = Theme::exact(Scheme::Grey);
    let light = |c: Color| match c {
        Color::Rgb(r, g, b) => {
            assert!(r == g && g == b, "{c:?}");
            r
        }
        other => panic!("{other:?}"),
    };
    for p in Phase::ALL {
        light(t.phase(p).fg.unwrap());
    }
    assert!(light(t.ok()) < light(t.warn()) && light(t.warn()) < light(t.bad()));
}

#[test]
fn without_colour_nothing_has_a_colour() {
    let t = Theme::plain(Scheme::Violet);
    let roles = [Role::Dim, Role::Accent, Role::Ok, Role::Warn, Role::Bad].map(|r| t.style(r));
    for style in roles
        .into_iter()
        .chain([t.base(), t.past(), t.selected(), t.rail()])
    {
        for c in [style.fg, style.bg].into_iter().flatten() {
            assert_eq!(c, Color::Reset);
        }
    }
}

#[test]
fn the_selected_row_and_a_late_bar_stand_out_in_every_theme() {
    for t in every() {
        let name = t.scheme.name();
        let (past, selected) = (t.past(), t.selected());
        assert_ne!(past.bg, t.base().bg, "{name}");
        assert!(
            selected.add_modifier.contains(Modifier::BOLD)
                || (selected.bg != t.base().bg && selected.bg.is_some()),
            "{name}"
        );
        for role in [Role::Text, Role::Dim, Role::Ok, Role::Warn, Role::Bad] {
            assert_ne!(t.style(role).fg, selected.bg, "{name}: {role:?} vanishes");
        }
    }
}

#[test]
fn signs_and_parts_that_stand_side_by_side_never_share_a_colour() {
    for t in every() {
        let name = t.scheme.name();
        let fg = |role| t.style(role).fg;
        let mut signs = vec![Role::Text, Role::Ok, Role::Warn, Role::Bad];
        // Greyscale has only lightness: its accent is as white as its worst sign.
        if t.scheme != Scheme::Grey {
            signs.push(Role::Accent);
        }
        for (i, a) in signs.iter().enumerate() {
            for b in &signs[i + 1..] {
                assert_ne!(fg(*a), fg(*b), "{name}: {a:?} and {b:?}");
            }
        }
        for other in [Role::Warn, Role::Bad, Role::Text] {
            assert_ne!(fg(Role::Measure), fg(other), "{name}: a bar and {other:?}");
        }
        assert_ne!(fg(Role::Measure), t.rail().fg, "{name}: a bar and its rail");
        for pair in Phase::ALL.windows(2) {
            assert_ne!(t.phase(pair[0]).fg, t.phase(pair[1]).fg, "{name}: {pair:?}");
            assert_ne!(pair[0].glyph(), pair[1].glyph());
        }
    }
}

#[test]
fn no_word_has_the_colour_of_the_empty_part_of_a_bar() {
    let roles = [
        Role::Text,
        Role::Dim,
        Role::Accent,
        Role::Ok,
        Role::Warn,
        Role::Bad,
        Role::Measure,
        Role::Info,
    ];
    let agents = ["Claude Code", "Codex", "Antigravity", "Grok"];
    // Enough names to meet every colour a project can have.
    let projects: Vec<String> = (0..64).map(|n| format!("project-{n}")).collect();
    for t in every() {
        let words = roles.iter().map(|role| t.style(*role));
        let words = words.chain(agents.iter().filter_map(|agent| t.agent(agent)));
        let words = words.chain(projects.iter().map(|project| t.project(project)));
        for word in words {
            assert_ne!(word.fg, t.rail().fg, "{t:?}");
        }
    }
}

#[test]
fn the_colours_of_a_legend_can_be_told_apart_in_every_theme() {
    for t in every() {
        let name = t.scheme.name();
        for (i, a) in Activity::ALL.into_iter().enumerate() {
            for b in &Activity::ALL[i + 1..] {
                // Greyscale has only lightness, and 256 colours hold one grey for these two.
                if t.scheme == Scheme::Grey && (a, *b) == (Activity::Wait, Activity::Build) {
                    continue;
                }
                assert_ne!(
                    t.swatch(a).style.fg,
                    t.swatch(*b).style.fg,
                    "{name}: {a:?}, {b:?}"
                );
            }
        }
    }
}

#[test]
fn a_bar_and_the_legend_have_the_same_colour_and_without_colour_the_same_fill() {
    for t in every() {
        for phase in Phase::ALL {
            assert_eq!(t.swatch(phase.activity()).style.fg, t.phase(phase).fg);
        }
    }
    let plain = Theme::plain(Scheme::Violet);
    let said = Activity::ALL.map(|a| plain.swatch(a).content.into_owned());
    assert_eq!(said.concat(), "·▓█░▒", "each fill once");
}
