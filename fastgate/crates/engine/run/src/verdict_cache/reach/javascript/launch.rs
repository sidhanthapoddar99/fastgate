//! Decode the Node and Bun argument shapes. Unknown slots stay in the command
//! so a known flag, nested interpreter or service cannot be lost.
use super::super::{
    Call,
    argv::{self, Action},
    shell,
};
use super::{Launches, literal};
use oxc_ast::ast::*;

pub(super) fn indirect(words: &[String]) -> bool {
    let program = argv::program(words);
    if program.first().is_none_or(String::is_empty) {
        return true;
    }
    match argv::action(program) {
        Action::Script(script) | Action::Shell(script) => script.is_empty(),
        Action::None => {
            matches!(
                super::super::base(&program[0]),
                "env" | "exec" | "npx" | "npm" | "pnpm" | "yarn"
            ) && program.iter().any(String::is_empty)
        }
    }
}

fn property<'a, 'b>(object: &'b ObjectExpression<'a>, key: &str) -> Option<&'b Expression<'a>> {
    object.properties.iter().find_map(|p| {
        if let ObjectPropertyKind::ObjectProperty(prop) = p
            && prop.key.static_name().is_some_and(|name| name == key)
        {
            Some(&prop.value)
        } else {
            None
        }
    })
}

impl Launches<'_> {
    pub(super) fn spawn(
        &mut self,
        call: &CallExpression<'_>,
        arg: Option<&Expression<'_>>,
        fork: bool,
        shell: bool,
    ) {
        let options = call.arguments.iter().find_map(|arg| match arg {
            Argument::ObjectExpression(o) => Some(o),
            _ => None,
        });
        let option = |key: &str| options.and_then(|o| property(o, key));
        let at = call.span.start;
        let cwd = option("cwd").map(|dir| self.argument(dir));
        if cwd.as_deref() == Some("") {
            self.computed(at);
        }
        if let Some(env) = option("env") {
            self.environment(env);
        }
        let use_shell = option("shell")
            .is_some_and(|opt| !matches!(opt,Expression::BooleanLiteral(b) if !b.value));
        let mut words = self.arguments(call, option("cmd").or(arg), shell);
        if fork {
            words.insert(0, "node".into());
        }
        if indirect(&words) {
            self.computed(at);
        }
        if shell || use_shell {
            let mut parsed = shell::parse(&words.join(" "));
            for command in &mut parsed.calls {
                command.cwd.clone_from(&cwd);
            }
            self.commands.append(parsed);
            // An unknown program may still have known test selection flags.
            if !words.first().is_none_or(String::is_empty) {
                return;
            }
        }
        if !words.is_empty() {
            self.commands.calls.push(Call {
                cwd,
                ..words.into()
            });
        }
    }

    fn arguments(
        &self,
        call: &CallExpression<'_>,
        arg: Option<&Expression<'_>>,
        shell: bool,
    ) -> Vec<String> {
        let mut words = Vec::new();
        let args = match arg {
            Some(Expression::ArrayExpression(args)) => Some(args),
            Some(program) => {
                words.push(self.argument(program));
                match call.arguments.get(1) {
                    Some(Argument::ArrayExpression(args)) => Some(args),
                    Some(Argument::ObjectExpression(_)) | None => None,
                    _ => {
                        if !shell {
                            words.push(String::new());
                        }
                        None
                    }
                }
            }
            None => None,
        };
        if let Some(args) = args {
            words.extend(args.elements.iter().map(|a| {
                a.as_expression()
                    .map(|e| self.argument(e))
                    .unwrap_or_default()
            }));
        }
        words
    }

    fn environment(&mut self, env: &Expression<'_>) {
        let Expression::ObjectExpression(object) = env else {
            return;
        };
        for prop in &object.properties {
            if let ObjectPropertyKind::ObjectProperty(prop) = prop
                && let Some(key) = prop.key.static_name()
                && let Some(name) = key.as_str()
            {
                let setting = format!("{name}={}", literal(&prop.value).unwrap_or("<computed>"));
                if super::super::super::containers::engine_setting(&setting) {
                    self.commands.settings.push(setting);
                }
            }
        }
    }
    fn argument(&self, expr: &Expression<'_>) -> String {
        if let Expression::Identifier(id) = expr
            && let Some(value) = self.constants.get(id.name.as_str())
        {
            return value.clone();
        }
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
}
