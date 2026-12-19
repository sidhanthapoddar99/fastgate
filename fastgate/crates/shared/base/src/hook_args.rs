//! The argument grammar shared by database hook validation and invocation.

/// Only non-secret identifiers may enter the command line.
#[derive(Default)]
pub struct HookArgs<'a> {
    pub database: &'a str,
    pub schema: &'a str,
    pub owner_pid: &'a str,
    pub owner_birth: &'a str,
}

impl HookArgs<'_> {
    /// Validate with empty values or bind the identifiers of a particular copy.
    pub fn expand(&self, command: &[String]) -> Result<Vec<String>, String> {
        let Some((program, args)) = command.split_first() else {
            return Err("a hook needs a program".into());
        };
        if program.contains('{') {
            return Err("only hook arguments can contain placeholders, not the program".into());
        }
        let mut result = Vec::with_capacity(command.len());
        result.push(program.clone());
        for arg in args {
            result.push(self.argument(arg)?);
        }
        Ok(result)
    }

    fn argument(&self, mut rest: &str) -> Result<String, String> {
        let mut out = String::with_capacity(rest.len());
        while let Some(at) = rest.find(['{', '}']) {
            out.push_str(&rest[..at]);
            let after = &rest[at + 1..];
            if rest.as_bytes()[at] == b'}' {
                out.push('}');
                rest = after.strip_prefix('}').unwrap_or(after);
                continue;
            }
            if let Some(tail) = after.strip_prefix('{') {
                out.push('{');
                rest = tail;
                continue;
            }
            let (name, tail) = after.split_once('}').ok_or("unclosed hook placeholder")?;
            out.push_str(match name {
                "database" => self.database,
                "schema" => self.schema,
                "owner-pid" => self.owner_pid,
                "owner-birth" => self.owner_birth,
                _ => return Err(format!("unknown hook placeholder `{{{name}}}`")),
            });
            rest = tail;
        }
        out.push_str(rest);
        Ok(out)
    }
}
