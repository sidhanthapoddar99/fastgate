//! An inert argument is proved at its own source span. Other occurrences
//! of the same word, including other calls in this module, remain candidates.
pub(super) mod output;
use oxc_ast::{AstKind, ast::*};
use oxc_span::Span;

/// Only the interpreter launched directly by the runner has known
/// diagnostic routing. A wrapper, startup file or imported shell function
/// can change the meaning of the program or reuse what it prints.
pub(super) fn direct(argv: &[String], env: &std::collections::BTreeMap<String, String>) -> bool {
    let Some(program) = argv.first() else {
        return false;
    };
    matches!(program.as_str(), "sh" | "bash" | "node" | "bun")
        && argv
            .get(1)
            .is_some_and(|arg| !arg.starts_with('-') || arg == "-c")
        && !env.keys().any(|key| {
            matches!(key.as_str(), "BASH_ENV" | "ENV" | "NODE_OPTIONS")
                || key.starts_with("BASH_FUNC_")
        })
}

/// Only a top-level, uncaught throw can end the lifetime of a literal.
/// A caller can catch anything escaping a function or an imported file.
#[derive(Default)]
pub(super) struct Uses {
    messages: Vec<Span>,
    indirect: bool,
    enclosing: usize,
}

fn may_escape(node: AstKind<'_>) -> bool {
    match node {
        AstKind::Function(_) | AstKind::ArrowFunctionExpression(_) => true,
        AstKind::TryStatement(stmt) => stmt.handler.is_some(),
        _ => false,
    }
}

/// An uncaught error can still deliver its message to a process handler.
/// A literal unrelated event does not intercept the throw.
fn intercepts_error(call: &CallExpression<'_>) -> bool {
    match call.callee_name() {
        Some("setUncaughtExceptionCaptureCallback") => true,
        Some("on" | "once" | "addListener" | "prependListener" | "prependOnceListener") => {
            let event = call
                .arguments
                .first()
                .and_then(Argument::as_expression)
                .and_then(super::javascript::literal);
            match event {
                Some(name) => matches!(name, "uncaughtException" | "uncaughtExceptionMonitor"),
                None => call
                    .callee
                    .as_member_expression()
                    .is_some_and(|member| member.object().is_specific_id("process")),
            }
        }
        _ => false,
    }
}

impl Uses {
    pub(super) fn note(&mut self, node: AstKind<'_>) {
        if may_escape(node) {
            self.enclosing += 1;
        }
        match node {
            AstKind::BindingIdentifier(id) => self.indirect |= id.name == "Error",
            AstKind::IdentifierReference(id) => self.indirect |= id.name == "eval",
            AstKind::CallExpression(call) => self.indirect |= intercepts_error(call),
            AstKind::ThrowStatement(stmt) if self.enclosing == 0 => {
                if let Expression::NewExpression(call) = &stmt.argument
                    && call.callee.is_specific_id("Error")
                    && let Some(Argument::StringLiteral(text)) = call.arguments.first()
                {
                    self.messages.push(text.span);
                }
            }
            _ => {}
        }
    }

    pub(super) fn leave(&mut self, node: AstKind<'_>) {
        if may_escape(node) {
            self.enclosing -= 1;
        }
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

impl Uses {
    pub(super) fn scan(self, commands: &mut super::Commands, text: &str, comments: &[Comment]) {
        let comments = comments.iter().map(|c| (c.span, false));
        let messages = self
            .messages
            .into_iter()
            .filter(|_| !self.indirect)
            .map(|span| (span, true));
        partition(
            commands,
            text,
            comments
                .chain(messages)
                .map(|(span, terminal)| (span.start as usize..span.end as usize, terminal)),
            [],
        );
    }
}

fn partition(
    commands: &mut super::Commands,
    text: &str,
    spans: impl IntoIterator<Item = (std::ops::Range<usize>, bool)>,
    resolved: impl IntoIterator<Item = std::ops::Range<usize>>,
) {
    let mut possible = text.as_bytes().to_vec();
    if !commands.unknown {
        for range in resolved {
            possible[range].fill(b' ');
        }
        for (range, terminal) in spans {
            let words = super::script(&text[range.clone()]);
            if !words.is_empty() {
                let group = if terminal {
                    &mut commands.diagnostics
                } else {
                    &mut commands.data
                };
                group.push(Inert(words.into()));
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
pub(super) fn declared(commands: &mut super::Commands, names: &[String], is_shell: bool) {
    let mut keep = |word: &String| {
        if !names.contains(word) {
            return true;
        }
        commands.declared.insert(word.clone());
        false
    };
    commands.possible.retain(&mut keep);
    // Shell output is a candidate whenever a caller controls stderr.
    // A declaration can cover just a filename within that output.
    if is_shell {
        for output in &mut commands.diagnostics {
            output.0 = output
                .words()
                .iter()
                .filter(|word| keep(word))
                .cloned()
                .collect();
        }
    }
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
            let why = format!("`checks.data-names` names {file}, which cannot be read");
            notes.push(Diagnostic::warning(&STALE_DATA_NAME, why).about(file));
            continue;
        }
        let words = match super::source::parse(std::path::Path::new(file), text, &names.value) {
            super::source::Source::Program(commands) => commands.declared,
            _ => Default::default(),
        };
        for name in &names.value {
            if !words.contains(name) {
                let why =
                    format!("`checks.data-names` names {name}, which no longer stands in {file}");
                let warning = Diagnostic::warning(&STALE_DATA_NAME, why);
                notes.push(warning.about(format!("{name} in {file}")));
            }
        }
    }
    notes
}

impl super::Reach {
    pub(super) fn record_data(
        &mut self,
        root: &std::path::Path,
        parent: &super::Line,
        names: &std::collections::BTreeSet<String>,
    ) {
        if names.is_empty() {
            return;
        }
        let Some(source) = &parent.from else { return };
        self.data_files.insert(root.join(source));
        for folder in &parent.folders {
            self.data_in(folder, names);
        }
        self.declarations
            .extend(names.iter().map(|name| (source.clone(), name.clone())));
    }

    /// A literal change of directory adds another place the same script
    /// can read its data. Keep the original possibilities as well.
    pub(super) fn data_in(
        &mut self,
        folder: &std::path::Path,
        names: &std::collections::BTreeSet<String>,
    ) {
        self.declared_paths
            .extend(names.iter().map(|name| folder.join(name)));
    }

    /// Count the filename in every resolution context, even if it names
    /// binary data, exceeds the parser limit or does not exist yet.
    pub(in crate::verdict_cache) fn count_data(
        &self,
        root: &std::path::Path,
        files: &mut Vec<std::path::PathBuf>,
        facts: &mut Vec<(String, String)>,
    ) -> Result<(), fastgate_cache::Unkeyable> {
        use fastgate_cache::Unkeyable;
        files.extend(self.data_files.iter().cloned());
        if self.declared_paths.is_empty() {
            return Ok(());
        }
        let dir =
            fastgate_base::fs::Beneath::open(root).map_err(|e| Unkeyable::new(e.to_string()))?;
        for path in &self.declared_paths {
            let invalid = || {
                Unkeyable::new(format!(
                    "cannot verify the file {} that `checks.data-names` names",
                    path.display()
                ))
            };
            if fastgate_base::forbidden(path) {
                return Err(invalid());
            }
            let name = fastgate_base::path::slashes(path).ok_or_else(invalid)?;
            match dir.regular(path) {
                Ok(Some(true)) => {
                    let file = root.join(path);
                    if !self.data_files.contains(&file) {
                        files.push(file);
                    }
                }
                Ok(None) => facts.push((fastgate_cache::ordinary::facts::ABSENT.into(), name)),
                _ => return Err(invalid()),
            }
        }
        Ok(())
    }
}
