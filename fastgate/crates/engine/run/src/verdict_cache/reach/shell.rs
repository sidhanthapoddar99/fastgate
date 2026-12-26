//! Shell commands in pipelines, branches and substitutions. A quoted argument
//! stays one argument. Only the shell's own command positions start programs.
use super::{Call, Commands};
use brush_parser::{
    Parser, ParserOptions,
    ast::*,
    word::{self, WordPiece, WordPieceWithSource},
};
use std::ops::Range;

/// Stands in a word for the output of a command that makes part of a name.
const HOLE: char = '\u{fffc}';

pub(super) fn parse(text: &str) -> Commands {
    let mut commands = parse_with_settings(text);
    // Only an engine setting changes the meaning of a later command.
    commands
        .settings
        .retain(|word| super::super::containers::engine_setting(word));
    commands
}

pub(super) fn parse_with_settings(text: &str) -> Commands {
    let mut commands = Commands::default();
    let mut shell = Shell {
        commands: &mut commands,
        nested: 0,
        assigned: Default::default(),
        output: Default::default(),
        piped: false,
        cds: Vec::new(),
    };
    shell.parse(text);
    shell.output.scan(&mut commands, text);
    commands
}

struct Shell<'a> {
    commands: &'a mut Commands,
    nested: usize,
    output: super::proof::output::Output,
    piped: bool,
    assigned: std::collections::BTreeMap<String, String>,
    cds: Vec<String>,
}

impl Shell<'_> {
    fn parse(&mut self, text: &str) {
        // Capture the whole input before parsing. A quoted here-document
        // can be the next shell's program even without any expansion.
        if self.nested > 0 {
            self.commands.possible.extend(super::script(text));
        }
        if self.nested >= 8 {
            self.commands.unknown = true;
            return;
        }
        let mut parser = Parser::new(text.as_bytes(), &ParserOptions::default());
        let Ok(program) = parser.parse_program() else {
            self.commands.unknown = true;
            return;
        };
        self.nested += 1;
        self.apart(|shell| {
            for list in &program.complete_commands {
                shell.list(list);
            }
        });
        self.nested -= 1;
    }

    /// Reads the commands of a shell of its own, whose `cd` moves no command after it.
    fn apart(&mut self, read: impl FnOnce(&mut Self)) {
        let outer = self.cds.len();
        read(self);
        self.cds.truncate(outer);
    }

    fn list(&mut self, list: &CompoundList) {
        for item in &list.0 {
            for (_, pipeline) in &item.0 {
                let outer = self.piped;
                self.piped |= pipeline.seq.len() > 1;
                for command in &pipeline.seq {
                    self.command(command);
                }
                self.piped = outer;
            }
        }
    }

    fn command(&mut self, command: &Command) {
        match command {
            Command::Simple(simple) => self.simple(simple),
            Command::Compound(body, redirects) => {
                self.compound(body);
                self.redirects(redirects.as_ref());
            }
            Command::Function(function) => {
                self.output.function(&function.fname.value);
                self.compound(&function.body.0);
                self.redirects(function.body.1.as_ref());
            }
        }
    }

    fn compound(&mut self, body: &CompoundCommand) {
        use CompoundCommand::*;
        match body {
            BraceGroup(group) => self.list(&group.list),
            Subshell(body) => self.apart(|shell| shell.list(&body.list)),
            ForClause(clause) => {
                for value in clause.values.iter().flatten() {
                    self.word(value);
                }
                self.list(&clause.body.list);
            }
            ArithmeticForClause(clause) => {
                for expr in [&clause.initializer, &clause.condition, &clause.updater]
                    .into_iter()
                    .flatten()
                {
                    self.expansions(&expr.value);
                }
                self.list(&clause.body.list);
            }
            CaseClause(clause) => {
                self.word(&clause.value);
                for case in &clause.cases {
                    for pattern in &case.patterns {
                        self.word(pattern);
                    }
                    if let Some(list) = &case.cmd {
                        self.list(list);
                    }
                }
            }
            IfClause(clause) => {
                self.list(&clause.condition);
                self.list(&clause.then);
                for other in clause.elses.iter().flatten() {
                    if let Some(condition) = &other.condition {
                        self.list(condition);
                    }
                    self.list(&other.body);
                }
            }
            WhileClause(clause) | UntilClause(clause) => {
                self.list(&clause.0);
                self.list(&clause.1.list);
            }
            Coprocess(process) => self.command(&process.body),
            ExtendedTest(test) => self.test(&test.expr),
            Arithmetic(expr) => {
                self.expansions(&expr.expr.value);
            }
        }
    }

    fn simple(&mut self, simple: &SimpleCommand) {
        let mut argv = Vec::new();
        for item in simple.prefix.iter().flat_map(|p| &p.0) {
            if let Some(value) = self.item(item) {
                if let Some((name, rhs)) = value.split_once('=')
                    && simple.word_or_name.is_none()
                {
                    self.assigned.insert(name.into(), rhs.into());
                }
                self.commands.possible.extend(super::script(&value));
                self.commands.settings.push(value);
            }
        }
        if let Some(program) = &simple.word_or_name {
            argv.push(self.word(program));
        }
        for item in simple.suffix.iter().flat_map(|s| &s.0) {
            if let Some(value) = self.item(item) {
                argv.push(value);
            }
        }
        if argv.first().is_some_and(|p| p == "export") {
            self.commands.settings.extend_from_slice(&argv[1..]);
        }
        if !argv.is_empty() {
            let at = simple
                .word_or_name
                .as_ref()
                .and_then(|w| w.loc.as_ref())
                .map_or(1, |s| s.start.line);
            self.resolve(&mut argv, at);
            self.output.call(
                simple,
                self.commands.calls.len(),
                self.nested == 1 && !self.piped,
            );
            let cd = argv[0] == "cd";
            let to = match &argv[1..] {
                [folder] => folder.clone(),
                _ => String::new(),
            };
            self.commands.calls.push(Call {
                cds: self.cds.clone(),
                ..argv.into()
            });
            self.cds.extend(cd.then_some(to));
        }
    }

    fn resolve(&mut self, argv: &mut [String], at: usize) {
        use super::argv::{self, Action};
        let command = argv::program(argv);
        let dynamic = |word: &str| word.is_empty() || word.contains('$');
        let name = |word: &str| dynamic(word) || word.contains(HOLE);
        let operand = match argv::action(command) {
            // The output is mostly an argument of a command in it.
            Action::Shell(body) => {
                dynamic(body) || body.contains(HOLE) && !parse(body).computed.is_empty()
            }
            Action::Script(path) => name(path),
            Action::None => false,
        };
        if name(&command[0]) || operand {
            self.commands.computed.insert(at);
        }
        for word in argv {
            word.retain(|part| part != HOLE);
            if let Some(name) = word.strip_prefix('$')
                && let Some(value) = self.assigned.get(name)
            {
                *word = value.clone();
            }
        }
    }

    fn redirects(&mut self, redirects: Option<&RedirectList>) {
        for redirect in redirects.into_iter().flat_map(|r| &r.0) {
            self.redirect(redirect);
        }
    }

    fn redirect(&mut self, redirect: &IoRedirect) {
        use IoFileRedirectTarget::*;
        self.output.redirect(redirect);
        match redirect {
            IoRedirect::File(_, _, Filename(w) | Duplicate(w))
            | IoRedirect::HereString(_, w)
            | IoRedirect::OutputAndError(w, _) => {
                self.word(w);
            }
            IoRedirect::File(_, _, ProcessSubstitution(_, sub)) => self.list(&sub.list),
            IoRedirect::HereDocument(_, here) if here.requires_expansion => {
                self.word(&here.doc);
            }
            _ => {}
        }
    }

    fn test(&mut self, test: &ExtendedTestExpr) {
        use ExtendedTestExpr::*;
        match test {
            And(a, b) | Or(a, b) => {
                self.test(a);
                self.test(b);
            }
            Not(expr) | Parenthesized(expr) => self.test(expr),
            UnaryTest(_, word) => {
                self.word(word);
            }
            BinaryTest(_, left, right) => {
                self.word(left);
                self.word(right);
            }
        }
    }

    fn item(&mut self, item: &CommandPrefixOrSuffixItem) -> Option<String> {
        use CommandPrefixOrSuffixItem::*;
        match item {
            Word(word) => return Some(self.word(word)),
            AssignmentWord(_, word) => return Some(self.word(word).replace(HOLE, "")),
            ProcessSubstitution(_, sub) => self.list(&sub.list),
            IoRedirect(redirect) => self.redirect(redirect),
        }
        None
    }

    fn word(&mut self, word: &Word) -> String {
        self.expansions(&word.value)
    }

    fn expansions(&mut self, value: &str) -> String {
        if (value.contains("$(") || value.contains(char::from(96)))
            && let Ok(pieces) = word::parse(value, &ParserOptions::default())
        {
            let mut rendered = value.to_owned();
            self.substitutions(&pieces, &mut rendered);
            return brush_parser::unquote_str(&rendered);
        }
        brush_parser::unquote_str(value)
    }

    fn substitutions(&mut self, pieces: &[WordPieceWithSource], value: &mut String) {
        use WordPiece::*;
        for piece in pieces.iter().rev() {
            match &piece.piece {
                CommandSubstitution(body) | BackquotedCommandSubstitution(body) => {
                    self.parse(body);
                    let range = piece.start_index..piece.end_index;
                    if value.get(range.clone()).is_some() {
                        let hole = match names_folder(value, &range, body) {
                            true => String::new(),
                            false => HOLE.to_string(),
                        };
                        value.replace_range(range, &hole);
                    }
                }
                DoubleQuotedSequence(parts) | GettextDoubleQuotedSequence(parts) => {
                    self.substitutions(parts, value)
                }
                ParameterExpansion(_) => {
                    if let Some(inner) = value.get(piece.start_index..piece.end_index) {
                        self.nested_command(inner);
                    }
                }
                // The opening of an arithmetic expansion shares the command
                // substitution prefix. Inspect only the expression it encloses.
                ArithmeticExpression(expr) => self.nested_command(&expr.value),
                _ => {}
            }
        }
    }

    fn nested_command(&mut self, inner: &str) {
        if inner.contains("$(") || inner.contains(char::from(96)) {
            self.commands.possible.extend(super::script(inner));
            self.commands.unknown = true;
        }
    }
}

/// Only the script's own directory lets us follow the literal suffix beside the script.
/// An arbitrary substitution before a slash can put that file anywhere.
fn names_folder(word: &str, range: &Range<usize>, body: &str) -> bool {
    let quote = |part: char| part == '"';
    let before = word[..range.start].trim_matches(quote);
    let after = word[range.end..].trim_matches(quote);
    if !before.is_empty() || !after.starts_with('/') {
        return false;
    }
    let mut words = body.split_ascii_whitespace();
    matches!(
        (words.next(), words.next(), words.next()),
        (
            Some("dirname"),
            Some("$0" | "\"$0\"" | "${0}" | "\"${0}\""),
            None
        )
    )
}
