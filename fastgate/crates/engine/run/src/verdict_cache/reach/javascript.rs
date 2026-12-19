//! Read program arguments of JS and TS process launches, without running the module.
use super::{Commands, shell};
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::collections::BTreeMap;
use std::path::Path;

pub(super) fn parse(path: &Path, text: &str) -> Commands {
    let allocator = Allocator::default();
    let kind = SourceType::from_path(path).unwrap_or_else(|_| SourceType::mjs());
    let parsed = Parser::new(&allocator, text, kind).parse();
    let mut js = Launches {
        text,
        aliases: BTreeMap::new(),
        commands: Commands::default(),
    };
    js.commands.unknown = !parsed.diagnostics.is_empty();
    js.visit_program(&parsed.program);
    js.commands
}

struct Launches<'a> {
    text: &'a str,
    aliases: BTreeMap<String, String>,
    commands: Commands,
}

impl<'a> Visit<'a> for Launches<'_> {
    fn visit_import_declaration(&mut self, import: &ImportDeclaration<'a>) {
        if matches!(
            import.source.value.as_str(),
            Some("bun" | "node:child_process" | "child_process")
        ) {
            for spec in import.specifiers.iter().flatten() {
                match spec {
                    ImportDeclarationSpecifier::ImportSpecifier(s) => {
                        self.aliases
                            .insert(s.local.name.to_string(), s.imported.name().to_string());
                    }
                    ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => self.module(&s.local),
                    ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                        self.module(&s.local)
                    }
                }
            }
        }
    }

    fn visit_variable_declarator(&mut self, var: &VariableDeclarator<'a>) {
        if let Some(Expression::CallExpression(call)) = &var.init
            && child_process(call)
        {
            match &var.id {
                BindingPattern::BindingIdentifier(id) => self.module(id),
                BindingPattern::ObjectPattern(pat) => {
                    for prop in &pat.properties {
                        if let BindingPattern::BindingIdentifier(id) = &prop.value
                            && let Some(name) = prop.key.static_name()
                            && let Some(name) = name.as_str()
                        {
                            self.aliases.insert(id.name.to_string(), name.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        walk::walk_variable_declarator(self, var);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let Some(name) = call.callee_name()
            && self.launcher(&call.callee)
        {
            let name = self.aliases.get(name).map_or(name, String::as_str);
            let arg = call.arguments.first().and_then(Argument::as_expression);
            match name {
                "spawn" | "spawnSync" | "execFile" | "execFileSync" | "fork" => {
                    self.spawn(call, arg)
                }
                "exec" | "execSync" => match arg.and_then(literal) {
                    Some(script) => self.commands.append(shell::parse(script)),
                    None => self.computed(call.span.start),
                },
                _ => {}
            }
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_tagged_template_expression(&mut self, tag: &TaggedTemplateExpression<'a>) {
        if tag.tag.is_specific_id("$") || tag.tag.is_specific_member_access("Bun", "$") {
            // Bun escapes interpolated values. Keep their position, without
            // parsing their contents as shell syntax.
            let mut text = String::new();
            for (i, quasi) in tag.quasi.quasis.iter().enumerate() {
                if i > 0 {
                    text.push_str("__interpolation__");
                }
                text.push_str(quasi.value.raw.as_str());
            }
            let mut commands = shell::parse(&text);
            commands.calls.retain(|argv| {
                let dynamic = argv
                    .first()
                    .is_some_and(|word| word.contains("__interpolation__"));
                if dynamic {
                    self.computed(tag.span.start);
                }
                !dynamic
            });
            self.commands.append(commands);
        }
        walk::walk_tagged_template_expression(self, tag);
    }
}

impl Launches<'_> {
    fn module(&mut self, id: &BindingIdentifier<'_>) {
        self.aliases
            .insert(id.name.to_string(), "child_process".into());
    }

    // RegExp.exec is not a shell.
    fn launcher(&self, callee: &Expression<'_>) -> bool {
        let Some(member) = callee.as_member_expression() else {
            return true;
        };
        match member.object() {
            Expression::CallExpression(call) => child_process(call),
            Expression::Identifier(id) => {
                matches!(
                    id.name.as_str(),
                    "child_process" | "childProcess" | "cp" | "Bun"
                ) || self
                    .aliases
                    .get(id.name.as_str())
                    .is_some_and(|m| m == "child_process")
            }
            _ => false,
        }
    }

    fn computed(&mut self, start: u32) {
        self.commands.computed.insert(
            1 + self.text[..start as usize]
                .bytes()
                .filter(|&c| c == b'\n')
                .count(),
        );
    }

    fn spawn(&mut self, call: &CallExpression<'_>, arg: Option<&Expression<'_>>) {
        let arg = match arg {
            Some(Expression::ObjectExpression(object)) => object.properties.iter().find_map(|p| {
                if let ObjectPropertyKind::ObjectProperty(prop) = p
                    && prop.key.static_name().is_some_and(|name| name == "cmd")
                {
                    return Some(&prop.value);
                }
                None
            }),
            _ => arg,
        };
        let mut argv = Vec::new();
        match arg {
            Some(Expression::ArrayExpression(args)) => arguments(&mut argv, args),
            Some(program) => {
                argv.push(argument(program));
                if let Some(Argument::ArrayExpression(args)) = call.arguments.get(1) {
                    arguments(&mut argv, args);
                }
            }
            _ => {}
        }
        if call.callee_name() == Some("fork") {
            argv.insert(0, "node".into());
        }
        if argv.first().is_none_or(String::is_empty) {
            self.computed(call.span.start);
        } else {
            self.commands.calls.push(argv);
        }
    }
}

fn arguments(argv: &mut Vec<String>, args: &ArrayExpression<'_>) {
    argv.extend(
        args.elements
            .iter()
            .map(|a| a.as_expression().map(argument).unwrap_or_default()),
    );
}

fn child_process(call: &CallExpression<'_>) -> bool {
    call.callee.is_specific_id("require")
        && matches!(
            call.arguments
                .first()
                .and_then(Argument::as_expression)
                .and_then(literal),
            Some("child_process" | "node:child_process")
        )
}

fn literal<'a>(expr: &Expression<'a>) -> Option<&'a str> {
    match expr.get_inner_expression() {
        Expression::StringLiteral(s) => s.value.as_str(),
        Expression::TemplateLiteral(t) => t.single_quasi()?.as_str(),
        _ => None,
    }
}

fn argument(expr: &Expression<'_>) -> String {
    if let Expression::CallExpression(call) = expr
        && matches!(call.callee_name(), Some("join" | "resolve"))
    {
        // Try the literal suffix from each possible working directory.
        let mut suffix = Vec::new();
        for arg in call.arguments.iter().rev() {
            let Some(part) = arg.as_expression().and_then(literal) else {
                break;
            };
            suffix.push(part);
        }
        suffix.reverse();
        return suffix.join("/");
    }
    literal(expr).unwrap_or_default().to_owned()
}
