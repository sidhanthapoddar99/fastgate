//! One boundary with what the code and the language's file say about it.

use super::out::{Out, place, placed};
use super::{Model, Place};
use crate::config::de::Sourced;
use crate::config::form::facts::{Facts, Globs};
use crate::config::form::keys::boundary::{Boundary, Format, Lint, Switch, Typecheck};
use crate::config::form::keys::language::{Languages, Tools};
use crate::config::form::keys::words::{Language, Text, Texts};
use crate::config::keys::target::WebRuntime;

/// A boundary on its way into the model.
pub(crate) struct Lane<'a> {
    pub(crate) name: &'a str,
    pub(crate) at: &'a Sourced<Boundary>,
    pub(crate) language: Option<&'a Sourced<Language>>,
    pub(crate) globs: Globs,
    /// The folders of its projects, from the main folder.
    pub(crate) roots: Texts,
}

impl<'a> Lane<'a> {
    pub(crate) fn new(name: &'a str, at: &'a Sourced<Boundary>, facts: &Facts<'_>) -> Self {
        let boundary = &at.value;
        let globs = Globs::new(boundary.paths.iter().map(|glob| glob.value.as_str()));
        let language = boundary.language.as_ref();
        let roots = match (&boundary.root, language) {
            (Some(root), _) => root.each().iter().map(trimmed).collect(),
            (None, Some(language)) => facts
                .roots(&globs, language.value)
                .into_iter()
                .map(|root| placed(language, root))
                .collect(),
            (None, None) => Vec::new(),
        };
        Self {
            name,
            at,
            language,
            globs,
            roots,
        }
    }

    pub(crate) fn boundary(&self) -> &'a Boundary {
        &self.at.value
    }

    /// Where the boundary starts, for what comes by itself.
    pub(crate) fn place(&self) -> Place {
        self.language.map_or_else(|| place(self.at), place)
    }

    /// The boundary itself: its paths and whose files it needs.
    pub(crate) fn lower(&self, model: &mut Model<'_>) {
        let boundary = self.boundary();
        let mut out = Out::at(&place(self.at));
        out.list(&["paths"], &boundary.paths);
        out.list(&["uses"], &boundary.uses);
        if let Some(platform) = &boundary.platform
            && self.language.map(|at| at.value) != Some(Language::Rust)
        {
            model.fault(platform, "only Rust has a `platform`");
        }
        check_variables(model, &boundary.variables);
        model.out.node(&["boundary", self.name], out.node);
    }
}

/// Validates `variables.keep` and `variables.remove` once per boundary, also when the boundary has
/// no tests or `custom`.
fn check_variables(
    model: &mut Model<'_>,
    variables: &crate::config::form::keys::boundary::Kept,
) {
    use crate::config::session_environment::{can_pass, can_strip, is_name};
    for name in &variables.keep {
        if !can_pass(&name.value) {
            let why = if is_name(&name.value) {
                "this name cannot be listed in `variables.keep` because the shell, systemd or \
                 fastgate sets or omits it per start, so the pass key does not hold it"
            } else {
                "use one exact shell environment name per entry"
            };
            model.fault(name, why);
        }
        if let Some(strip) = variables
            .remove
            .iter()
            .find(|strip| strip.value == name.value)
        {
            model.fault(
                name,
                format!(
                    "`{}` cannot appear in both `variables.keep` and `variables.remove` (also set in {})",
                    name.value, strip.source
                ),
            );
        }
    }
    for name in &variables.remove {
        if !can_strip(&name.value) {
            let why = if is_name(&name.value) {
                "this name is reserved for tool lookup, the runtime, Git or fastgate itself"
            } else {
                "use one exact shell environment name per entry"
            };
            model.fault(name, why);
        }
    }
}

/// A folder without the `./` or `/` that a person may write around it.
pub(crate) fn trimmed(folder: &Text) -> Text {
    let plain = folder.value.trim_start_matches("./").trim_end_matches('/');
    let plain = if plain == "." { "" } else { plain };
    placed(folder, plain.to_owned())
}

/// What a language's file says for every boundary of the language.
#[derive(Default)]
pub(crate) struct Usual {
    pub(crate) lint: Option<Sourced<Switch<Lint>>>,
    pub(crate) format: Option<Sourced<Switch<Format>>>,
    pub(crate) typecheck: Option<Sourced<Switch<Typecheck>>>,
    pub(crate) tools: Tools,
    pub(crate) runtime: Option<Sourced<WebRuntime>>,
    pub(crate) bunfig: Option<Text>,
    pub(crate) isolate: Option<Sourced<bool>>,
    pub(crate) case_limit: Option<Text>,
}

impl Usual {
    fn limited(case_limit: &Option<Text>) -> Self {
        Self {
            case_limit: case_limit.clone(),
            ..Self::default()
        }
    }

    /// JavaScript takes TypeScript's file first, and its own file wins.
    pub(crate) fn of(languages: &Languages, language: Language) -> Self {
        let web = &languages.typescript;
        match language {
            Language::Rust => Self {
                lint: languages.rust.lint.clone(),
                format: languages.rust.format.clone(),
                typecheck: languages.rust.typecheck.clone(),
                case_limit: languages.rust.case_limit.clone(),
                ..Self::default()
            },
            Language::Python => Self {
                lint: languages.python.lint.clone(),
                format: languages.python.format.clone(),
                typecheck: languages.python.typecheck.clone(),
                tools: languages.python.tools.clone(),
                case_limit: languages.python.case_limit.clone(),
                ..Self::default()
            },
            Language::TypeScript => Self {
                lint: web.lint.clone(),
                format: web.format.clone(),
                typecheck: web.typecheck.clone(),
                tools: web.tools.clone(),
                runtime: web.runtime.clone(),
                bunfig: web.bunfig.clone(),
                isolate: web.isolate.clone(),
                case_limit: web.case_limit.clone(),
            },
            Language::JavaScript => {
                let own = &languages.javascript;
                Self {
                    lint: own.lint.clone().or_else(|| web.lint.clone()),
                    format: own.format.clone().or_else(|| web.format.clone()),
                    typecheck: None,
                    tools: Tools {
                        lint: own.tools.lint.clone().or_else(|| web.tools.lint.clone()),
                        format: own
                            .tools
                            .format
                            .clone()
                            .or_else(|| web.tools.format.clone()),
                        typecheck: None,
                        test: own.tools.test.clone().or_else(|| web.tools.test.clone()),
                    },
                    runtime: own.runtime.clone().or_else(|| web.runtime.clone()),
                    bunfig: own.bunfig.clone().or_else(|| web.bunfig.clone()),
                    isolate: own.isolate.clone().or_else(|| web.isolate.clone()),
                    case_limit: own.case_limit.clone().or_else(|| web.case_limit.clone()),
                }
            }
            Language::Go => Self::limited(&languages.go.case_limit),
            Language::C => Self::limited(&languages.c.case_limit),
            Language::CSharp => Self::limited(&languages.csharp.case_limit),
        }
    }
}
