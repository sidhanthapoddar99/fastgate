use crate::app::App;
use crate::fmt;
use crate::widgets;
use fastgate_status::insights::Insight;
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
    let found = read
        .projects
        .iter()
        .filter(|project| app.shows(&project.project))
        .flat_map(|project| project.suggestions.iter().map(move |item| (project, item)));
    let count = found.clone().count();
    let mut lines = Vec::new();
    if count == 0 {
        lines.push(Line::styled(
            "No suggestions for the projects in view",
            app.theme.s_dim(),
        ));
    } else {
        let room = usize::from(inner.height);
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
    f.render_widget(Paragraph::new(lines), inner);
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
    fn insights_fit_at_minimum_size_and_follow_the_project_filter() {
        let mut view = app(fixture());
        view.page = Page::Analytics;
        view.filter = Some("studio-3c1d2e4f5a6b".into());
        let shown = screen(&view, crate::ui::MIN_W, crate::ui::MIN_H);
        assert!(shown.contains("Project insights"), "{shown}");
        assert!(shown.contains("FG6916"), "{shown}");
        assert!(!shown.contains("FG6910"), "{shown}");
    }
}
