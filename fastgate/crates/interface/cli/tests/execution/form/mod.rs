//! Groups of tests and checks of a project in the files of `.fastgate/`: what their lines do in a
//! run.

mod after;
mod agree;
mod asked;
mod beside;
mod checkout;
mod folders;
mod forgotten;
mod hidden;
mod languages;
mod left_out;
mod made;
mod names;
mod not_green;
mod not_green_packages;
mod owners;
mod passes;
mod platform;
#[cfg(target_os = "linux")]
mod printed_line;
mod reads;
mod recipe_ends;
mod request;
mod reuse;
mod service_again;
mod service_alone;
mod service_copies;
mod service_crate;
mod service_memory;
mod service_words;
mod settings;
mod short_name;
#[cfg(feature = "schema")]
mod shown;
#[cfg(unix)]
mod starts;
mod two_lines;
mod typescript;
mod unnamed;
mod unsaid;
mod variables;
#[cfg(unix)]
mod wide_reads;
mod wrong_green;
mod wrong_green_form;
mod wrong_green_ignored;
mod wrong_green_imports;
mod wrong_green_recipes;
#[cfg(target_os = "linux")]
mod wrong_green_rust;
#[cfg(target_os = "linux")]
mod wrong_green_settings;
mod wrong_green_types;
mod wrong_green_unrun;

use crate::common::{Sample, commit, document};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The manifest of a Rust package that is its own workspace.
fn package(name: &str) -> String {
    format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n[workspace]\n")
}

fn lock(name: &str) -> String {
    format!("version = 4\n\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n")
}

/// A project of these files. `NOTES` in one of them is a folder that no pass counts.
struct Project {
    sample: Sample,
    notes: PathBuf,
    /// More variables for fastgate itself.
    env: Vec<(&'static str, &'static str)>,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::of(Sample::new(), files)
    }

    /// [`Self::new`] with the folders of `sample`.
    fn of(sample: Sample, files: &[(&str, &str)]) -> Self {
        let root = sample.dir.path();
        // The template's own config has the form of before.
        std::fs::remove_dir_all(root.join(".fastgate")).expect("removed");
        let _ = std::fs::remove_file(root.join("fastgate.toml"));
        let notes = root.join(".git/notes");
        std::fs::create_dir(&notes).expect("a folder");
        let project = Self {
            sample,
            notes,
            env: Vec::new(),
        };
        project.write(".gitignore", "target\n");
        for (path, text) in files {
            project.write(path, text);
        }
        project.commit("the project");
        project
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    fn write(&self, path: &str, text: &str) {
        let notes = self.notes.to_str().expect("a plain path");
        self.sample.write(path, &text.replace("NOTES", notes));
    }

    fn commit(&self, message: &str) {
        commit(self.root(), message);
    }

    /// What the tests noted since the last question, a line each.
    fn noted(&self) -> Vec<String> {
        let log = self.notes.join("log");
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(log);
        text.lines().map(str::to_owned).collect()
    }

    /// The report of `words`, and the exit.
    fn ask(&self, words: &[&str]) -> (Value, i32) {
        let mut command = self.sample.kept_command();
        let out = command
            .envs(self.env.iter().copied())
            .args(words)
            .arg("--json")
            .output();
        document(&out.expect("the binary runs"))
    }
}
