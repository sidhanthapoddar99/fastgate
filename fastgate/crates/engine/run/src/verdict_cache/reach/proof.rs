//! An inert argument is proved at its own source span. Other occurrences
//! of the same word, including other calls in this module, remain candidates.
pub(super) mod output;
use oxc_ast::{AstKind, ast::*};
use oxc_span::Span;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Uses<'a> {
    bindings: BTreeMap<&'a str, usize>,
    references: BTreeMap<&'a str, usize>,
    errors: BTreeMap<&'a str, usize>,
    parameters: BTreeMap<(&'a str, usize), &'a str>,
    passed: Vec<(&'a str, usize, Span)>,
    messages: Vec<Span>,
    indirect: bool,
}

impl<'a> Uses<'a> {
    pub(super) fn note(&mut self, node: AstKind<'a>) {
        match node {
            AstKind::BindingIdentifier(id) => {
                *self.bindings.entry(id.name.as_str()).or_default() += 1
            }
            AstKind::IdentifierReference(id) => {
                *self.references.entry(id.name.as_str()).or_default() += 1;
                self.indirect |= matches!(id.name.as_str(), "arguments" | "eval");
            }
            AstKind::Function(f) if f.r#type == FunctionType::FunctionDeclaration => {
                if let Some(name) = &f.id {
                    for (i, param) in f.params.items.iter().enumerate() {
                        if let BindingPattern::BindingIdentifier(id) = &param.pattern {
                            self.parameters
                                .insert((name.name.as_str(), i), id.name.as_str());
                        }
                    }
                }
            }
            AstKind::ThrowStatement(stmt) => {
                if let Expression::NewExpression(call) = &stmt.argument
                    && call.callee.is_specific_id("Error")
                {
                    match call.arguments.first() {
                        Some(Argument::StringLiteral(text)) => self.messages.push(text.span),
                        Some(Argument::Identifier(id)) => {
                            *self.errors.entry(id.name.as_str()).or_default() += 1
                        }
                        _ => {}
                    }
                }
            }
            AstKind::CallExpression(call) => self.call(call),
            _ => {}
        }
    }

    fn call(&mut self, call: &CallExpression<'a>) {
        for (i, arg) in call.arguments.iter().enumerate() {
            match arg {
                Argument::SpreadElement(_) => break,
                Argument::StringLiteral(text) => {
                    if let Expression::Identifier(name) = &call.callee {
                        self.passed.push((name.name.as_str(), i, text.span));
                    }
                }
                _ => {}
            }
        }
    }

    fn spans(mut self) -> Vec<Span> {
        if self.indirect || self.bindings.contains_key("Error") {
            return Vec::new();
        }
        // A uniquely bound local function whose only use is this call, and
        // whose parameter is used only to construct a thrown error. Counting
        // across the whole module makes shadowed names fail this proof.
        for (name, slot, span) in self.passed {
            if self.bindings.get(name) != Some(&1) || self.references.get(name) != Some(&1) {
                continue;
            }
            let Some(param) = self.parameters.get(&(name, slot)) else {
                continue;
            };
            if self.bindings.get(param) == Some(&1)
                && self.errors.contains_key(param)
                && self.references.get(param) == self.errors.get(param)
            {
                self.messages.push(span);
            }
        }
        self.messages
    }
}

/// The only way to mark a route inert is to carry the actual words of
/// an occurrence proved by a successful parse. A name is never exempt.
#[derive(Clone)]
pub(super) struct Inert(std::sync::Arc<[String]>);

impl Inert {
    pub(super) fn words(&self) -> &[String] {
        &self.0
    }
}

impl Uses<'_> {
    pub(super) fn scan(self, commands: &mut super::Commands, text: &str, comments: &[Comment]) {
        let spans = self
            .spans()
            .into_iter()
            .chain(comments.iter().map(|c| c.span))
            .map(|span| span.start as usize..span.end as usize);
        partition(commands, text, spans);
    }
}

fn partition(
    commands: &mut super::Commands,
    text: &str,
    spans: impl IntoIterator<Item = std::ops::Range<usize>>,
) {
    let mut possible = text.as_bytes().to_vec();
    if !commands.unknown {
        for range in spans {
            let words = super::script(&text[range.clone()]);
            if !words.is_empty() {
                commands.data.push(Inert(words.into()));
            }
            possible[range].fill(b' ');
        }
    }
    commands.possible.extend(super::script(
        std::str::from_utf8(&possible).unwrap_or(text),
    ));
}

/// A project can vouch for a bare filename in this one script. Only
/// classify the conservative occurrences. Parsed launches always add
/// independent evidence, even for a name on this list.
pub(super) fn declared(commands: &mut super::Commands, names: &[String]) {
    if commands.unknown {
        return;
    }
    commands.possible.retain(|word| {
        if !names.contains(word) {
            return true;
        }
        commands.declared.insert(word.clone());
        false
    });
    if !commands.declared.is_empty() {
        commands
            .data
            .push(Inert(commands.declared.iter().cloned().collect()));
    }
}

/// Check only the declared files. Missing or outdated promises are warnings
/// because a missing word cannot remove any evidence.
pub fn check_data_names(
    loaded: &fastgate_workspace::config::Loaded,
) -> Vec<fastgate_diag::Diagnostic> {
    use fastgate_diag::{Diagnostic, codes::select::STALE_DATA_NAME};
    use std::io::Read;
    let mut notes = Vec::new();
    let entries = &loaded.project.cache.data_names;
    if entries.is_empty() {
        return notes;
    }
    let root = fastgate_base::fs::Beneath::open(&loaded.root);
    for (file, names) in entries {
        let mut text = String::new();
        let read = root
            .as_ref()
            .ok()
            .and_then(|dir| dir.open_regular(std::path::Path::new(file)).ok())
            .and_then(|f| {
                f.take(super::source::LARGEST as u64 + 1)
                    .read_to_string(&mut text)
                    .ok()
            });
        if read.is_none_or(|n| n > super::source::LARGEST) {
            notes.push(Diagnostic::warning(
                &STALE_DATA_NAME,
                format!("cache.data-names cannot inspect {file}"),
            ));
            continue;
        }
        let words = super::script(&text);
        for name in &names.value {
            if !words.contains(name) {
                notes.push(Diagnostic::warning(
                    &STALE_DATA_NAME,
                    format!("cache.data-names no longer finds {name} in {file}"),
                ));
            }
        }
    }
    notes
}
