//! Shell commands in pipelines, branches and substitutions. A quoted argument
//! stays one argument. Only the shell's own command positions start programs.
use super::Commands;
use brush_parser::{
    Parser, ParserOptions,
    ast::*,
    word::{self, WordPiece, WordPieceWithSource},
};

pub(super) fn parse(text: &str) -> Commands {
    let mut commands = Commands::default();
    Shell {
        commands: &mut commands,
        nested: 0,
    }
    .parse(text);
    // Only an engine setting changes the meaning of a later command.
    commands
        .settings
        .retain(|word| super::super::containers::engine_setting(word));
    commands
}

struct Shell<'a> {
    commands: &'a mut Commands,
    nested: usize,
}

impl Shell<'_> {
    fn parse(&mut self, text: &str) {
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
        for list in program.complete_commands {
            self.list(&list);
        }
        self.nested -= 1;
    }

    fn list(&mut self, list: &CompoundList) {
        for item in &list.0 {
            for (_, pipeline) in &item.0 {
                for command in &pipeline.seq {
                    self.command(command);
                }
            }
        }
    }

    fn command(&mut self, command: &Command) {
        match command {
            Command::Simple(simple) => self.simple(simple),
            Command::Compound(body, _) => self.compound(body),
            Command::Function(function) => self.compound(&function.body.0),
        }
    }

    fn compound(&mut self, body: &CompoundCommand) {
        use CompoundCommand::*;
        match body {
            BraceGroup(group) => self.list(&group.list),
            Subshell(shell) => self.list(&shell.list),
            ForClause(clause) => self.list(&clause.body.list),
            ArithmeticForClause(clause) => self.list(&clause.body.list),
            CaseClause(clause) => {
                for list in clause.cases.iter().filter_map(|case| case.cmd.as_ref()) {
                    self.list(list);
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
            ExtendedTest(_) | Arithmetic(_) => {}
        }
    }

    fn simple(&mut self, simple: &SimpleCommand) {
        let mut argv = Vec::new();
        self.commands.unknown |= simple
            .word_or_name
            .as_ref()
            .is_some_and(|w| matches!(w.value.as_str(), "." | "source" | "sh" | "bash"))
            && simple.suffix.iter().flat_map(|s| &s.0).any(
                |item| matches!(item, CommandPrefixOrSuffixItem::Word(w) if w.value.contains('$')),
            );
        for item in simple.prefix.iter().flat_map(|p| &p.0) {
            if let Some(value) = self.item(item) {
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
            self.commands.calls.push(argv);
        }
    }

    fn item(&mut self, item: &CommandPrefixOrSuffixItem) -> Option<String> {
        use CommandPrefixOrSuffixItem::*;
        match item {
            Word(word) | AssignmentWord(_, word) => return Some(self.word(word)),
            ProcessSubstitution(_, sub) => self.list(&sub.list),
            IoRedirect(_) => {}
        }
        None
    }

    fn word(&mut self, word: &Word) -> String {
        let value = &word.value;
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
                    // The result may supply the directory of a sourced file.
                    // Keep the literal suffix for resolution beside this script.
                    if value.get(piece.start_index..piece.end_index).is_some() {
                        value.replace_range(piece.start_index..piece.end_index, "");
                    }
                }
                DoubleQuotedSequence(parts) | GettextDoubleQuotedSequence(parts) => {
                    self.substitutions(parts, value)
                }
                _ => {}
            }
        }
    }
}
