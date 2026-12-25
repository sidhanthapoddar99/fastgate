//! What each program of a target gets for its own, when the target asks for it.

use super::{Asked, give_back, values};
use fastgate_workspace::config::Run;
use fastgate_workspace::config::keys::{service::PROJECT, words::expand};
use std::collections::BTreeMap;
use std::path::Path;

/// What a target asks for.
#[derive(Debug)]
pub(crate) struct Requests {
    asked: Asked,
    /// The target's variables whose text names something of it.
    texts: BTreeMap<String, String>,
    root: Option<String>,
}

impl Requests {
    pub(crate) fn of(run: &Run, root: &Path) -> Option<Self> {
        let asked = run.requests.asked.clone();
        (!asked.is_empty()).then(|| Self {
            asked,
            texts: run.requests.env.clone(),
            root: root.to_str().map(str::to_owned),
        })
    }

    /// New values for one program. `served` knows what the target's services gave.
    pub(crate) fn draw(
        &self,
        served: impl Fn(&str) -> Option<String>,
    ) -> Result<Given<'_>, String> {
        let mut given = Given {
            asked: &self.asked,
            values: values(&self.asked, &std::env::temp_dir())?,
            texts: BTreeMap::new(),
        };
        for (name, text) in &self.texts {
            let text = expand(text, |inner| {
                let value = match inner {
                    PROJECT => self.root.clone(),
                    _ => given.values.get(inner).cloned().or_else(|| served(inner)),
                };
                value.ok_or_else(|| format!("nothing gave `{inner}`, which `{name}` needs"))
            })?;
            given.texts.insert(name.clone(), text);
        }
        Ok(given)
    }
}

/// The values of one program. They are its own until this is dropped, so it must have ended then.
pub(crate) struct Given<'a> {
    asked: &'a Asked,
    values: BTreeMap<String, String>,
    pub(crate) texts: BTreeMap<String, String>,
}

impl Given<'_> {
    pub(crate) fn variables(&self) -> impl Iterator<Item = (String, String)> + '_ {
        let all = self.values.iter().chain(&self.texts);
        all.map(|(name, value)| (name.clone(), value.clone()))
    }

    /// The command with each `{NAME}` in it replaced.
    pub(crate) fn words(&self, argv: &[String]) -> Vec<String> {
        let word = |word: &String| {
            self.values
                .iter()
                .fold(word.clone(), |word, (name, value)| {
                    word.replace(&format!("{{{name}}}"), value)
                })
        };
        argv.iter().map(word).collect()
    }
}

impl Drop for Given<'_> {
    fn drop(&mut self) {
        give_back(self.asked, &self.values);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::Requested;

    #[test]
    fn two_programs_at_once_share_nothing_and_a_folder_goes_with_its_program() {
        let texts = [("URL", "{BASE}/{SCHEMA}?at={project}")];
        let texts = texts.map(|(name, text)| (name.to_owned(), text.to_owned()));
        let requests = Requests {
            asked: BTreeMap::from([
                ("PORT".to_owned(), Requested::Port),
                ("SCHEMA".to_owned(), Requested::Name),
                ("WORK".to_owned(), Requested::Folder),
            ]),
            texts: BTreeMap::from(texts),
            root: Some("/w".to_owned()),
        };
        let served = |name: &str| (name == "BASE").then(|| "db://h".to_owned());
        let [one, two] = [(); 2].map(|()| requests.draw(served).expect("values"));
        for name in ["PORT", "SCHEMA", "WORK"] {
            assert_ne!(one.values[name], two.values[name], "{name}");
        }
        let url = format!("db://h/{}?at=/w", one.values["SCHEMA"]);
        assert_eq!(one.texts["URL"], url);
        let command = ["serve", "--port={PORT}", "{OTHER}"].map(str::to_owned);
        let port = format!("--port={}", one.values["PORT"]);
        assert_eq!(one.words(&command), ["serve", &port, "{OTHER}"]);
        let [gone, there] = [&one, &two].map(|given| given.values["WORK"].clone());
        std::fs::write(Path::new(&gone).join("left"), "").expect("a file");
        drop(one);
        assert!(!Path::new(&gone).exists());
        assert!(Path::new(&there).is_dir());
        let missing = requests.draw(|_| None).err();
        let why = "nothing gave `BASE`, which `URL` needs";
        assert_eq!(missing.as_deref(), Some(why));
    }
}
