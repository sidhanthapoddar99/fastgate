use crate::app::App;
use crate::fmt;
use crate::widgets;
use fastgate_status::insights::Insight;
use fastgate_status::insights::speculation::Metrics;
use fastgate_status::{InsightProject, Part, ProjectInsights};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

pub(super) fn draw(f: &mut Frame, area: Rect, part: &Part<ProjectInsights>, app: &App) {
    let title = match part.read() {
        Some(read) => format!(
            "Project insights · read {}",
            fmt::ago(read.read_at_ms, app.now_ms)
        ),
        None => "Project insights".into(),
    };
    let inner = widgets::card(f, area, &title, &app.theme);
    let Some(read) = widgets::part(f, inner, part, &app.theme) else {
        return;
    };
    let projects = read
        .projects
        .iter()
        .filter(|project| app.shows(&project.project));
    let room = usize::from(inner.height);
    let mut lines: Vec<_> = projects
        .clone()
        .flat_map(|project| {
            [
                project
                    .pregate
                    .map(|m| pregate(project, m, inner.width, app)),
                project.cross_checkout.map(|credit| {
                    let hits = fmt::count(credit.hits, "cross-worktree hit");
                    activity(project, &format!("{hits} (partial)"), "", inner.width, app)
                }),
            ]
            .into_iter()
            .flatten()
        })
        .take(room)
        .collect();
    let found =
        projects.flat_map(|project| project.suggestions.iter().map(move |item| (project, item)));
    let remaining = room.saturating_sub(lines.len());
    lines.extend(advice(found, remaining, lines.is_empty(), app));
    f.render_widget(Paragraph::new(lines), inner);
}

fn advice<'a>(
    found: impl Iterator<Item = (&'a InsightProject, &'a Insight)> + Clone,
    room: usize,
    empty: bool,
    app: &App,
) -> Vec<Line<'static>> {
    let count = found.clone().count();
    let mut lines = Vec::new();
    if count == 0 {
        if empty {
            lines.push(Line::styled(
                "No suggestions for the projects in view",
                app.theme.s_dim(),
            ));
        }
    } else if room > 0 {
        let more = count > room / 2;
        let visible = room.saturating_sub(usize::from(more)) / 2;
        for (project, item) in found.take(visible) {
            lines.extend(info(project, item, app));
        }
        if more {
            lines.push(Line::styled(
                format!("+{} more", count - visible),
                app.theme.s_faint(),
            ));
        }
    }
    lines
}

fn pregate(project: &InsightProject, m: Metrics, width: u16, app: &App) -> Line<'static> {
    let unmeasured = if m.unmeasured_runs > 0 {
        format!(" · {} unmeasured", m.unmeasured_runs)
    } else {
        String::new()
    };
    let cpu = if m.unmeasured_runs > 0 && m.unmeasured_runs == m.runs {
        "CPU unknown".into()
    } else {
        let since = if m.unmeasured_runs == 0 { "" } else { "≥" };
        format!(
            "{since}{}.{:02} CPU s",
            m.cpu_usec / 1_000_000,
            m.cpu_usec / 10_000 % 100
        )
    };
    let hits = fmt::count(m.foreground_hits, "foreground hit");
    let summary = format!("pre-gate · {cpu} · {hits}");
    activity(project, &summary, &unmeasured, width, app)
}

fn activity(
    project: &InsightProject,
    summary: &str,
    suffix: &str,
    width: u16,
    app: &App,
) -> Line<'static> {
    let remaining = usize::from(width).saturating_sub(summary.chars().count() + 3);
    let name = fmt::fit(&project.project.replace(char::is_control, " "), remaining);
    Line::styled(format!("{summary} · {name}{suffix}"), app.theme.s_dim())
}

fn info(project: &InsightProject, item: &Insight, app: &App) -> [Line<'static>; 2] {
    let t = &app.theme;
    let mut context = format!("{} · {}", project.project, item.target);
    if let Some(subject) = &item.subject {
        context.push_str(" · ");
        context.push_str(subject);
    }
    [
        Line::from(vec![
            Span::styled(
                format!("{} ", item.code.replace(char::is_control, " ")),
                t.s(t.warn()),
            ),
            Span::styled(item.message.replace(char::is_control, " "), t.s_text()),
        ]),
        Line::styled(context.replace(char::is_control, " "), t.s_dim()),
    ]
}

#[cfg(test)]
mod tests {
    use crate::pages::Page;
    use crate::tests::{app, fixture, screen};

    #[test]
    fn insights_show_pregate_cpu_and_hits_even_without_advice() {
        let mut document = serde_json::to_value(fixture()).unwrap();
        document["insights"] = serde_json::json!({
            "state": "read",
            "read_at_ms": 0,
            "projects": [{
                "project": "speculation-test",
                "read_at_ms": 0,
                "suggestions": [],
                "pregate": {
                    "runs": 2,
                    "cpu_usec": 1250000,
                    "unmeasured_runs": 1,
                    "foreground_hits": 3
                }
            }]
        });
        let mut view = app(serde_json::from_value(document).unwrap());
        view.page = Page::Analytics;
        let drawn = screen(&view, 132, 40);
        for label in [
            "speculation-test",
            "pre-gate",
            "1.25 CPU s",
            "3 foreground hits",
        ] {
            assert!(drawn.contains(label), "{drawn}");
        }
        assert!(drawn.contains("1 unmeasured"), "{drawn}");
        let narrow = screen(&view, crate::ui::MIN_W, crate::ui::MIN_H);
        assert!(narrow.contains("1.25 CPU s"), "{narrow}");
        assert!(narrow.contains("3 foreground hits"), "{narrow}");

        view.filter = Some("another-project".into());
        let drawn = screen(&view, 132, 40);
        assert!(!drawn.contains("3 foreground hits"), "{drawn}");
    }

    #[test]
    fn insights_fit_at_minimum_size_and_follow_the_project_filter() {
        let mut view = app(fixture());
        view.page = Page::Analytics;
        view.filter = Some("studio-3c1d2e4f5a6b".into());
        let shown = screen(&view, crate::ui::MIN_W, crate::ui::MIN_H);
        assert!(shown.contains("Project insights"), "{shown}");
        assert!(shown.contains("FG6916"), "{shown}");
        assert!(!shown.contains("FG6910"), "{shown}");
    }

    #[test]
    fn insights_show_cross_checkout_hits_as_partial_without_pregating() {
        let mut document = serde_json::to_value(fixture()).unwrap();
        document["insights"] = serde_json::json!({
            "state": "read",
            "read_at_ms": 0,
            "projects": [{
                "project": "cross-checkout-test",
                "read_at_ms": 0,
                "suggestions": [],
                "cross_checkout": { "hits": 4, "coverage": "partial" }
            }]
        });
        let mut view = app(serde_json::from_value(document).unwrap());
        view.page = Page::Analytics;
        let shown = screen(&view, crate::ui::MIN_W, crate::ui::MIN_H);
        assert!(shown.contains("4 cross-worktree hits (partial)"), "{shown}");
        assert!(!shown.contains("pre-gate"), "{shown}");
    }
}
