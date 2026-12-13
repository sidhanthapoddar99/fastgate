use super::*;

impl Theme {
    /// The scheme as a terminal with 256 colours draws it.
    pub(crate) fn table(scheme: Scheme) -> Self {
        Self {
            scheme,
            depth: Depth::Table,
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
    let others = [t.base(), t.rail(), t.past(), t.pill(), t.selected()];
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
        .chain([t.base(), t.past(), t.pill(), t.selected(), t.rail()])
    {
        for c in [style.fg, style.bg].into_iter().flatten() {
            assert_eq!(c, Color::Reset);
        }
    }
}

#[test]
fn the_open_page_the_selected_row_and_a_late_bar_stand_out_in_every_theme() {
    for t in every() {
        let name = t.scheme.name();
        let (pill, past, selected) = (t.pill(), t.past(), t.selected());
        assert!(pill.add_modifier.contains(Modifier::BOLD), "{name}");
        assert_ne!(pill.bg, t.base().bg, "{name}");
        assert_ne!(pill.bg, pill.fg, "{name}");
        assert_ne!(past.bg, t.base().bg, "{name}");
        assert_ne!(past.bg, pill.bg, "{name}: late is not open");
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
            let same = t.phase(pair[0]).fg == t.phase(pair[1]).fg;
            // The terminal has one magenta for two parts, and their fills tell them apart.
            assert!(!same || t.scheme == Scheme::Terminal, "{name}: {pair:?}");
            assert_ne!(pair[0].glyph(), pair[1].glyph());
        }
    }
}
