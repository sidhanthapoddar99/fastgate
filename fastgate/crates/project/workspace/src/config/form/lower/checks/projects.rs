//! The calls of a type check that takes its files from a project file: one for each project that it
//! has to look at.

use super::absent::Lack;
use super::tools::Chosen;
use super::word_of;
use crate::config::form::facts::project_name;
use crate::config::form::keys::words::Text;
use crate::config::form::lower::Model;
use crate::config::form::lower::out::placed;
use crate::config::keys::target::Runner;
use crate::init::tree::{folder, join, name, resolve, within};

/// One call of the tool.
pub(super) struct Call {
    pub(super) root: Text,
    /// The project file in `root`. `None` for the one that the tool finds.
    pub(super) project: Option<Text>,
    pub(super) tool: Chosen,
    pub(super) part: Part,
}

/// What a call is called when it looks at one of several projects. Empty when it looks at all.
#[derive(Clone, Default)]
pub(crate) struct Part {
    /// As seen from the code of the boundary, such as `packages-api`.
    pub(crate) of_code: String,
    /// As seen from the folder of the call, such as `node` for `tsconfig.node.json`.
    pub(crate) of_root: String,
}

/// The calls for the code in `root`. `named` are the project files that the config names.
pub(super) fn calls(
    model: &mut Model<'_>,
    (root, runner, tool): (&Text, Runner, Chosen),
    named: &[Text],
) -> Result<Vec<Call>, Lack> {
    let whole = |project: Option<&Text>| Call {
        root: root.clone(),
        project: project.cloned(),
        tool: tool.clone(),
        part: Part::default(),
    };
    let Some(usual) = project_name(runner) else {
        return Ok(vec![whole(named.first())]);
    };
    let mut files: Vec<String> = named.iter().map(|at| main(model, root, at)).collect();
    if files.is_empty() {
        match model.facts.check_project(runner, &root.value) {
            Ok(file) => files.extend(file),
            Err(name) if tool.implicit => return Err(Lack::Project(name)),
            Err(_) => return Ok(vec![whole(None)]),
        }
    }
    let projects = model.facts.projects(&files);
    let alone = projects == files && files.len() < 2;
    if alone && named.is_empty() {
        return Ok(vec![whole(None)]);
    }
    let call = |file: &String| Call {
        root: placed(root, folder(file).to_owned()),
        // The tool finds this one itself, and then the call is the same as for the code there.
        project: (name(file) != usual || !model.facts.is_file(file))
            .then(|| placed(named.first().unwrap_or(root), name(file).to_owned())),
        tool: tool.clone().moved(&root.value, folder(file)),
        part: match alone {
            true => Part::default(),
            false => Part::of(file, &root.value),
        },
    };
    Ok(projects.iter().map(call).collect())
}

/// The file that the config names, from the main folder.
fn main(model: &mut Model<'_>, root: &Text, at: &Text) -> String {
    let file = resolve("", &at.value).unwrap_or_else(|| at.value.clone());
    let near = join(&root.value, &file);
    if near != file && !model.facts.is_file(&file) && model.facts.is_file(&near) {
        let why = format!("no such file; paths start at the project's main folder: `{near}`");
        model.fault(at, why);
    }
    file
}

impl Part {
    fn of(file: &str, code: &str) -> Self {
        let own = name(file).trim_end_matches(".json");
        let own = own.strip_prefix("tsconfig").unwrap_or(own);
        let own = own.trim_matches(['.', '-']);
        let at = folder(file);
        let below = if within(at, code) {
            &at[code.len()..]
        } else {
            at
        };
        Self {
            of_code: word_of(&format!("{below}/{own}"), ""),
            of_root: word_of(own, ""),
        }
    }
}
