use super::*;

const START: &str = "If no test reads it, add `";
const END: &str = "A bare name applies at every depth.";

fn literal(path: &Path) -> Option<String> {
    let mut line = String::new();
    for component in path.iter() {
        line.push('/');
        for c in component.to_str()?.chars() {
            if c.is_control() || c == '`' {
                return None;
            }
            if "*?[]\\ ".contains(c) {
                line.push('\\')
            }
            line.push(c);
        }
    }
    (!line.is_empty()).then_some(line)
}

fn rule_file(base: &Path) -> Option<String> {
    let file = fastgate_base::path::slashes(&base.join(".fastignore"))?;
    (!file.contains('`') && !file.contains(char::is_control)).then_some(file)
}

impl FastIgnore {
    pub fn has_exceptions(&self) -> bool {
        !self.rules.exceptions.is_empty()
    }

    /// A folder exclusion belongs in the nearest applicable rule file.
    /// Never contradict an exception in this tree.
    pub fn unused_folder_hint(&self, path: &Path) -> Option<String> {
        if self.skips(path, true) || self.keeps(path, true) || self.may_keep_below(path) {
            return None;
        }
        let path = path.strip_prefix(&self.prefix).ok()?;
        let local = self.prefixed(Path::new(""));
        let base = local.rule_base(path);
        let line = literal(path.strip_prefix(base).ok()?)?;
        let file = rule_file(base)?;
        Some(format!(
            "If no recipe or test reads anything there, add `{line}/` to `{file}`."
        ))
    }

    // A deeper rule can override anything added to the project root.
    fn rule_base<'a>(&self, path: &'a Path) -> &'a Path {
        path.ancestors()
            .skip(1)
            .find(|p| self.rules.folders.contains_key(*p) && !self.skips(p, true))
            .unwrap_or(Path::new(""))
    }

    /// Suggest an exact exception, keeping siblings excluded when an ancestor must reopen.
    pub fn hint(&self, path: &Path) -> Option<String> {
        let path = path.strip_prefix(&self.prefix).ok()?;
        let local = self.prefixed(Path::new(""));
        if local.keeps(path, false) || local.keeps(path, true) {
            return None;
        }
        let base = local.rule_base(path);
        let file = rule_file(base)?;
        let line = literal(path.strip_prefix(base).ok()?)?;
        let keep = local.reopen(base, path)?;
        Some(format!(
            "{START}{line}` to `{file}`. If a test reads it, add {keep} to keep it counted and silence this hint. {END}"
        ))
    }

    /// Every parent we reopen activates its own rules. Start a new group
    /// there so older exceptions cannot also expose the child's siblings.
    fn reopen<'p>(&self, mut base: &'p Path, path: &'p Path) -> Option<String> {
        let closed = path
            .ancestors()
            .skip(1)
            .take_while(|p| *p != base)
            .collect::<Vec<_>>();
        let mut steps = Vec::new();
        let mut lines = Vec::new();
        for parent in closed
            .into_iter()
            .rev()
            .skip_while(|p| !self.skips(p, true))
        {
            let folder = literal(parent.strip_prefix(base).ok()?)?;
            lines.push(format!("!{folder}/"));
            if self.rules.folders.contains_key(parent) {
                steps.push(format!(
                    "`{}` to `{}`",
                    lines.join("`, then `"),
                    rule_file(base)?
                ));
                base = parent;
                lines.clear();
                lines.push("/*".to_owned());
            } else {
                lines.push(format!("{folder}/*"));
            }
        }
        lines.push(format!("!{}", literal(path.strip_prefix(base).ok()?)?));
        let mut last = format!("`{}`", lines.join("`, then `"));
        if !steps.is_empty() {
            last.push_str(&format!(" to `{}`", rule_file(base)?))
        }
        steps.push(last);
        Some(steps.join(", then add "))
    }

    /// The advice alone, without unrelated output from the saved run.
    pub fn current_hint(&self, why: &str) -> Option<String> {
        let mut text = why.to_owned();
        self.refresh_hints(&mut text);
        let start = text.find(START)?;
        let end = text[start..].find(END)?;
        Some(text[start..start + end + END.len()].to_owned())
    }

    /// A historical refusal stands. Drop advice the current project already followed.
    pub fn refresh_hints(&self, text: &mut String) {
        let mut pos = 0;
        while let Some(start) = text[pos..].find(START).map(|i| pos + i) {
            let tail = &text[start + START.len()..];
            let Some((line, rest)) = tail.split_once("` to `") else {
                break;
            };
            let Some(end) = tail.find(END) else { break };
            let end = start + START.len() + end + END.len();
            let mut literal = String::new();
            let mut chars = line.trim_start_matches('/').chars();
            while let Some(c) = chars.next() {
                literal.push(if c == '\\' {
                    chars.next().unwrap_or(c)
                } else {
                    c
                })
            }
            let Some((file, _)) = rest.split_once('`') else {
                break;
            };
            let Some(base) = Path::new(file).parent() else {
                break;
            };
            let own = base.join(literal);
            let path = own.as_path();
            if self.keeps(path, false) || self.keeps(path, true) || self.skips(path, true) {
                pos = start - usize::from(text[..start].ends_with(' '));
                text.replace_range(pos..end, "");
            } else {
                pos = end
            }
        }
    }
}
