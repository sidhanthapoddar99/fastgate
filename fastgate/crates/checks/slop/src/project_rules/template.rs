//! Compile a path with the project's glob dialect. Only named parts capture text.

use fastgate_workspace::config::build::inspect::{Part, Template};
use fastgate_workspace::select::matcher::project_glob;
use regex::bytes::Regex;
use std::collections::BTreeMap;

pub(super) type Bindings = BTreeMap<String, String>;

pub(super) struct Pattern<'a> {
    parts: &'a Template,
    pub(super) prefix: &'a str,
    pub(super) glob: bool,
    regex: Regex,
    slots: Vec<&'a str>,
}

pub(super) fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(i, _)| &path[..=i])
}

impl<'a> Pattern<'a> {
    pub(super) fn path(parts: &'a Template) -> Result<Self, String> {
        Self::compile(parts, true)
    }

    pub(super) fn value(parts: &'a Template) -> Result<Self, String> {
        Self::compile(parts, false)
    }

    fn compile(parts: &'a Template, path: bool) -> Result<Self, String> {
        // The empty pair cannot occur in literal text and survives glob compilation.
        let mut slots = Vec::new();
        let pattern = render(parts, |out, name| {
            out.push_str("<>");
            slots.push(name);
        });
        let expression = if path {
            project_glob(pattern.strip_prefix("./").unwrap_or(&pattern))?
                .regex()
                .to_owned()
        } else {
            format!("^{}$", regex::escape(&pattern))
        };
        let re = expression.replace("<>", "((?u:[^/]+?))");
        let regex = Regex::new(&re).map_err(|error| error.to_string())?;
        if regex.captures_len() != slots.len() + 1 {
            return Err(format!("cannot identify the captures in `{pattern}`"));
        }
        let prefix = match parts.first() {
            Some(Part::Text(text)) => text.split(['*', '?', '[', '{']).next().unwrap_or_default(),
            _ => "",
        };
        Ok(Self {
            parts,
            prefix,
            glob: path && pattern.contains(['*', '?', '[', '{']),
            regex,
            slots,
        })
    }

    pub(super) fn bind(&self, input: &str, known: &Bindings) -> Option<Bindings> {
        if self.slots.is_empty() {
            return self.regex.is_match(input.as_bytes()).then(|| known.clone());
        }
        let captures = self.regex.captures(input.as_bytes())?;
        let mut found = known.clone();
        for (index, &name) in self.slots.iter().enumerate() {
            let value = input.get(captures.get(index + 1)?.range())?;
            let bound = found
                .entry(name.to_owned())
                .or_insert_with(|| value.to_owned());
            if bound.as_str() != value {
                return None;
            }
        }
        Some(found)
    }

    pub(super) fn bind_folder(&self, folder: &str) -> Option<Bindings> {
        let input = if self.directory() {
            folder
        } else {
            folder.trim_end_matches('/')
        };
        self.bind(input, &Bindings::new())
    }

    pub(super) fn directory(&self) -> bool {
        matches!(self.parts.last(), Some(Part::Text(text)) if text.ends_with('/'))
    }

    /// A folder covers each proposed or existing path beneath it.
    pub(super) fn targets<'p>(&self, path: &'p str) -> impl Iterator<Item = &'p str> {
        let folder = self.directory();
        ancestors(if folder { path } else { "" }).chain((!folder).then_some(path))
    }

    /// A blocked entry can itself match or hide a match further down.
    pub(super) fn gap(&self, name: &str, known: &Bindings) -> Option<Bindings> {
        let dir = format!("{name}/");
        let path = if self.directory() { &dir } else { name };
        if let Some(bound) = self.targets(path).find_map(|p| self.bind(p, known)) {
            return Some(bound);
        }
        let prefix = self.prefix.strip_prefix("./").unwrap_or(self.prefix);
        if !name.starts_with(prefix) {
            return prefix.starts_with(&dir).then(|| known.clone());
        }
        let mut parent = self.parts.clone();
        while up(&mut parent) {
            let Ok(pattern) = Pattern::path(&parent) else {
                return Some(known.clone());
            };
            if let Some(values) = pattern.bind(&dir, known) {
                return Some(values);
            }
        }
        None
    }

    /// An exception that depends on a value cannot match before that value is read.
    pub(super) fn matches(&self, input: &str, known: &Bindings) -> bool {
        if self.slots.is_empty() {
            return self.regex.is_match(input.as_bytes());
        }
        self.bind(input, known)
            .is_some_and(|found| found.len() == known.len())
    }

    /// Keep capture names when displaying an unused exception.
    pub(super) fn fill(&self, values: &Bindings) -> String {
        render(self.parts, |out, name| match values.get(name) {
            Some(value) => out.push_str(value),
            None => out.push_str(&format!("<{name}>")),
        })
    }
}

fn render<'a>(parts: &'a Template, mut capture: impl FnMut(&mut String, &'a str)) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Capture(name) => capture(&mut out, name),
        }
    }
    out
}

/// Keep the parent and its trailing slash, including captures split across parts.
pub(super) fn up(parts: &mut Template) -> bool {
    if let Some(Part::Text(last)) = parts.last_mut()
        && last.ends_with('/')
    {
        last.pop();
    }
    while let Some(part) = parts.pop() {
        if let Part::Text(text) = part
            && let Some(end) = text.rfind('/')
        {
            let folder = &text[..=end];
            if folder == "./" {
                return false;
            }
            parts.push(Part::Text(folder.into()));
            return true;
        }
    }
    false
}
