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

impl FastIgnore {
    pub fn has_exceptions(&self) -> bool {
        !self.rules.exceptions.is_empty()
    }

    /// Suggest an exact exception, keeping siblings excluded when an ancestor must reopen.
    pub fn hint(&self, path: &Path) -> Option<String> {
        let path = path.strip_prefix(&self.prefix).ok()?;
        let local = self.prefixed(Path::new(""));
        if local.keeps(path, false) || local.keeps(path, true) {
            return None;
        }
        // A deeper rule can override anything added to the project root. Append
        // in the deepest applicable file, above any currently excluded parent.
        let base = path
            .ancestors()
            .skip(1)
            .find(|p| self.rules.folders.contains_key(*p) && !local.skips(p, true))
            .unwrap_or(Path::new(""));
        let file = fastgate_base::path::slashes(&base.join(".fastignore"))?;
        if file.contains('`') || file.contains(char::is_control) {
            return None;
        }
        let line = literal(path.strip_prefix(base).ok()?)?;
        let mut parents = Vec::new();
        let mut keep = Vec::new();
        for parent in path
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            if local.skips(parent, true) {
                parents.push(parent)
            }
        }
        for parent in parents.into_iter().rev() {
            let folder = literal(parent.strip_prefix(base).ok()?)?;
            keep.push(format!("!{folder}/"));
            keep.push(format!("{folder}/*"));
        }
        keep.push(format!("!{line}"));
        let keep = keep.join("`, then `");
        Some(format!(
            "{START}{line}` to `{file}`. If a test reads it, add `{keep}` to keep it counted and silence this hint. {END}"
        ))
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
