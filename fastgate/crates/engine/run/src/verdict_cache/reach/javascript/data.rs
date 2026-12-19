//! An inert argument is proved at its own source span. Other occurrences
//! of the same word, including other calls in this module, remain candidates.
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
    printed: Vec<Span>,
    compared: Vec<Span>,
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
        if let Some(member) = call.callee.as_member_expression()
            && member
                .static_property_name()
                .is_some_and(|key| key == "includes")
            && let Expression::ArrayExpression(array) = member.object()
        {
            for item in &array.elements {
                if let ArrayExpressionElement::StringLiteral(text) = item {
                    self.compared.push(text.span);
                }
            }
        }
        for (i, arg) in call.arguments.iter().enumerate() {
            match arg {
                Argument::SpreadElement(_) => break,
                Argument::StringLiteral(text) => {
                    if let Expression::Identifier(name) = &call.callee {
                        self.passed.push((name.name.as_str(), i, text.span));
                    } else if ["error", "warn", "log", "info", "debug"]
                        .iter()
                        .any(|m| call.callee.is_specific_member_access("console", m))
                    {
                        self.printed.push(text.span);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn spans(mut self) -> Vec<Span> {
        if self.indirect {
            return Vec::new();
        }
        if !self.bindings.contains_key("console") {
            self.compared.extend(self.printed);
        }
        if self.bindings.contains_key("Error") {
            return self.compared;
        }
        self.compared.extend(self.messages);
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
                self.compared.push(span);
            }
        }
        self.compared
    }
}
