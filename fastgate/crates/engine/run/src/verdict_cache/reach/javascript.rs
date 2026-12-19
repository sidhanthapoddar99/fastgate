//! Read program arguments of JS and TS process launches, without running the module.
mod data;
mod launch;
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
        uses: Default::default(),
        aliases: BTreeMap::new(),
        constants: BTreeMap::new(),
        commands: Commands::default(),
    };
    js.commands.unknown = !parsed.diagnostics.is_empty();
    js.visit_program(&parsed.program);
    let mut possible = text.as_bytes().to_owned();
    if !js.commands.unknown {
        for span in js
            .uses
            .spans()
            .into_iter()
            .chain(parsed.program.comments.iter().map(|c| c.span))
        {
            let range = span.start as usize..span.end as usize;
            js.commands.data.extend(super::script(&text[range.clone()]));
            possible[range].fill(b' ');
        }
    }
    js.commands.possible.extend(super::script(
        std::str::from_utf8(&possible).unwrap_or(text),
    ));
    js.commands
}

struct Launches<'a> {
    text: &'a str,
    uses: data::Uses<'a>,
    aliases: BTreeMap<String, String>,
    constants: BTreeMap<String, String>,
    commands: Commands,
}

impl<'a> Visit<'a> for Launches<'a> {
    fn enter_node(&mut self, node: oxc_ast::AstKind<'a>) {
        self.uses.note(node);
    }

    fn visit_object_property(&mut self, property: &ObjectProperty<'a>) {
        if let Some(key) = property.key.static_name()
            && let Some(name) = key.as_str()
        {
            let setting = format!("{name}=<possible override>");
            if super::super::containers::engine_setting(&setting) {
                self.commands.settings.push(setting);
            }
        }
        walk::walk_object_property(self, property);
    }

    fn visit_import_declaration(&mut self, import: &ImportDeclaration<'a>) {
        walk::walk_import_declaration(self, import);
        if !import.import_kind.is_type() {
            self.import(import.source.value.as_str(), import.span.start);
        }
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

    fn visit_import_expression(&mut self, node: &ImportExpression<'a>) {
        self.import(literal(&node.source), node.span.start);
        walk::walk_import_expression(self, node);
    }
    fn visit_export_from_declaration(&mut self, node: &ExportFromDeclaration<'a>) {
        if !node.export_kind.is_type() {
            self.import(node.source.value.as_str(), node.span.start);
        }
    }
    fn visit_export_all_declaration(&mut self, node: &ExportAllDeclaration<'a>) {
        if !node.export_kind.is_type() {
            self.import(node.source.value.as_str(), node.span.start);
        }
    }

    fn visit_variable_declaration(&mut self, decl: &VariableDeclaration<'a>) {
        if decl.kind == VariableDeclarationKind::Const {
            for variable in &decl.declarations {
                if let BindingPattern::BindingIdentifier(id) = &variable.id
                    && let Some(value) = variable.init.as_ref().and_then(literal)
                {
                    self.constants.insert(id.name.to_string(), value.into());
                }
            }
        }
        walk::walk_variable_declaration(self, decl);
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
                "require" => self.import(arg.and_then(literal), call.span.start),
                "spawn" | "spawnSync" | "execFile" | "execFileSync" | "fork" | "exec"
                | "execSync" => {
                    let fork = name == "fork";
                    let shell = matches!(name, "exec" | "execSync");
                    self.spawn(call, arg, fork, shell);
                }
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
            for call in &mut commands.calls {
                for word in &mut call.words {
                    if word.contains("__interpolation__") {
                        word.clear();
                    }
                }
                if launch::indirect(&call.words) {
                    self.computed(tag.span.start);
                }
            }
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

    fn import(&mut self, name: Option<&str>, start: u32) {
        match name {
            Some(path) if path.starts_with('.') => self
                .commands
                .calls
                .push(vec!["node".to_owned(), path.into()].into()),
            None => self.computed(start),
            _ => {}
        }
    }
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
