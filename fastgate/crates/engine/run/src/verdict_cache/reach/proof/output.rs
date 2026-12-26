//! Literal shell diagnostics. Stdout can become another interpreter's
//! input. Only accept an explicit sink and a known builtin binding.
use super::super::Commands;
use brush_parser::ast::*;
use std::ops::Range;

#[derive(Default)]
pub(in super::super) struct Output {
    resolved: Vec<(Range<usize>, String)>,
    shadowed: bool,
    stderr_redirected: bool,
    pending: Vec<(usize, Vec<Range<usize>>)>,
}

impl Output {
    pub(in super::super) fn function(&mut self, name: &str) {
        self.shadowed |= matches!(name, "echo" | "printf");
    }

    pub(in super::super) fn redirect(&mut self, redirect: &IoRedirect) {
        self.stderr_redirected |= matches!(
            redirect,
            IoRedirect::File(Some(2), _, _) | IoRedirect::OutputAndError(..)
        );
    }

    pub(in super::super) fn call(&mut self, simple: &SimpleCommand, index: usize, direct: bool) {
        let Some(name) = &simple.word_or_name else {
            return;
        };
        self.shadowed |= matches!(
            brush_parser::unquote_str(&name.value).as_str(),
            "alias" | "source" | "." | "eval" | "enable"
        );
        if !direct || simple.prefix.is_some() || !matches!(name.value.as_str(), "echo" | "printf") {
            return;
        }
        let Some(suffix) = &simple.suffix else { return };
        let Some((redirect, words)) = suffix.0.split_last() else {
            return;
        };
        use CommandPrefixOrSuffixItem::{IoRedirect as Redirect, Word};
        let Redirect(IoRedirect::File(
            None | Some(1),
            IoFileRedirectKind::DuplicateOutput,
            IoFileRedirectTarget::Duplicate(fd),
        )) = redirect
        else {
            return;
        };
        if fd.value != "2" {
            return;
        }
        let mut ranges = Vec::new();
        for word in words {
            let Word(w) = word else { return };
            let Some(loc) = &w.loc else { return };
            if !literal(&w.value) || brush_parser::unquote_str(&w.value).starts_with('-') {
                return;
            }
            ranges.push(loc.start.byte_offset..loc.start.byte_offset + w.value.len());
        }
        self.pending.push((index, ranges));
    }

    /// A parsed path already carries its base. Scanning its suffix as a second path
    /// could follow an unrelated script in the caller's directory.
    pub(in super::super) fn resolved(&mut self, word: &Word) {
        if let Some(loc) = &word.loc {
            let start = loc.start.byte_offset;
            self.resolved
                .push((start..start + word.value.len(), word.value.clone()));
        }
    }

    pub(in super::super) fn scan(self, commands: &mut Commands, text: &str) {
        let mut spans = Vec::new();
        if !self.shadowed && !commands.unknown && !self.stderr_redirected {
            for (index, ranges) in self.pending {
                let args = &mut commands.calls[index].words;
                if ranges.len() != args.len() - 1
                    || ranges.iter().zip(&args[1..]).any(|(range, arg)| {
                        text.get(range.clone())
                            .is_none_or(|raw| brush_parser::unquote_str(raw) != *arg)
                    })
                {
                    continue;
                }
                spans.extend(ranges);
                args.truncate(1);
            }
        }
        let resolved = self
            .resolved
            .into_iter()
            .filter_map(|(range, word)| (text.get(range.clone()) == Some(&word)).then_some(range));
        super::partition(
            commands,
            text,
            spans.into_iter().map(|s| (s, true)),
            resolved,
        );
    }
}

fn literal(raw: &str) -> bool {
    !raw.contains(['$', char::from(96), '\\', '\n', '*', '?', '[', '{', '~'])
}
