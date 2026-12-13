//! What stands out in a line of a log: that it names a failure, the text that is looked for, and
//! the two values that differ.

use crate::app::opened::Opened;
use crate::cx::Cx;
use crate::theme::Role;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// A cause shorter than this, such as `failed`, stands in lines that are about something else.
const TELLING: usize = 8;
/// How the tools of different languages say that a test failed.
const FAILED: [&str; 5] = ["FAIL", "not ok", "✗", "✕", "×"];

pub(super) struct Marks {
    /// Texts that only a line about the failure holds.
    said: Vec<String>,
    /// The failing tests. Their names also stand in lines that say nothing is wrong.
    tests: Vec<String>,
    find: Vec<char>,
    value: Style,
}

impl Marks {
    /// From the failures of the selected target.
    pub(super) fn of(cx: &Cx<'_>, opened: &Opened) -> Self {
        let (mut said, mut tests) = (Vec::new(), Vec::new());
        for failure in opened.failures() {
            let cause = failure.cause.iter().map(|l| l.trim().to_owned());
            said.extend(
                cause
                    .into_iter()
                    .find(|l| !l.is_empty())
                    .filter(|l| l.len() >= TELLING),
            );
            said.extend(failure.location.clone().filter(|l| !l.is_empty()));
            tests.extend(failure.case_id.clone().filter(|name| !name.is_empty()));
            tests.extend(
                failure
                    .same_cases
                    .iter()
                    .filter(|name| !name.is_empty())
                    .cloned(),
            );
        }
        Self {
            said,
            tests,
            find: opened.find.chars().flat_map(char::to_lowercase).collect(),
            value: cx.theme.style(Role::Measure),
        }
    }

    /// Whether the line names a failure of the target.
    pub(super) fn failed(&self, line: &str) -> bool {
        self.said.iter().any(|text| line.contains(text.as_str()))
            || FAILED.iter().any(|word| line.contains(word))
                && self.tests.iter().any(|name| line.contains(name.as_str()))
    }

    /// Where in the line the text that is looked for begins, else what it says of a failure, as
    /// a number of characters.
    pub(super) fn place(&self, line: &str) -> Option<usize> {
        let low = line.to_lowercase();
        let find: String = self.find.iter().collect();
        let found = Some(find).filter(|find| !find.is_empty());
        let found = found.and_then(|find| Some(low[..low.find(&find)?].chars().count()));
        let said = || self.said.iter().find_map(|text| line.find(text.as_str()));
        found.or_else(|| Some(line[..said()?].chars().count()))
    }

    /// A piece of a line that begins at its character `from`, with the matches in reverse.
    pub(super) fn spans(
        &self,
        line: &str,
        from: usize,
        piece: &str,
        here: bool,
    ) -> Vec<Span<'static>> {
        let base = self.side(line);
        if self.find.is_empty() {
            return vec![Span::styled(piece.to_owned(), base)];
        }
        let matched = self.matched(line, from + piece.chars().count());
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut last = None;
        for (n, c) in piece.chars().enumerate() {
            let on = matched.get(from + n).copied().unwrap_or(false);
            if last == Some(on)
                && let Some(span) = spans.last_mut()
            {
                span.content.to_mut().push(c);
                continue;
            }
            let mut style = base;
            if on {
                style = style.add_modifier(Modifier::REVERSED);
                if here {
                    style = style.add_modifier(Modifier::BOLD);
                }
            }
            spans.push(Span::styled(c.to_string(), style));
            last = Some(on);
        }
        spans
    }

    /// The two values of a test in one colour, because the log does not say which of them the
    /// test wanted.
    fn side(&self, line: &str) -> Style {
        let text = line.trim_start();
        let value = ["left: ", "right: "].iter().any(|s| text.starts_with(s));
        match value && !self.tests.is_empty() {
            true => self.value,
            false => Style::new(),
        }
    }

    /// For each of the first characters of the line, whether it is part of a match.
    fn matched(&self, line: &str, until: usize) -> Vec<bool> {
        // One sign can become two in lower case, so each keeps the place it came from.
        let far = until + self.find.len();
        let low: Vec<(char, usize)> = line
            .chars()
            .take(far)
            .enumerate()
            .flat_map(|(at, c)| c.to_lowercase().map(move |c| (c, at)))
            .collect();
        let mut matched = vec![false; far.min(line.len())];
        for window in low.windows(self.find.len()) {
            if window.iter().map(|(c, _)| c).eq(&self.find) {
                for (_, at) in window {
                    if let Some(on) = matched.get_mut(*at) {
                        *on = true;
                    }
                }
            }
        }
        matched
    }
}
