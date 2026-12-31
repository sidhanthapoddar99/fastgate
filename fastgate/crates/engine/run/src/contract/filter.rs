//! Which cases of a target a run keeps: the one rule every runner shares.

use super::Grain;
use crate::case::CaseId;
use std::borrow::Cow;
use std::collections::HashSet;

mod files;
pub(crate) use files::SuiteFiles;
pub use files::{FileSelection, in_place};

/// Which cases of a target a run keeps.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Filter {
    /// The cases whose own name, without its group such as a test program, holds any of these
    /// texts. Never empty: [`Filter::holds`] makes one.
    Holds(Vec<String>),
    /// A text filter resolved inside one suite. Only the original texts travel between processes.
    #[serde(skip)]
    Files(FileSelection),
    /// The one case with this whole ID.
    Case(CaseId),
}

impl Filter {
    /// The filter of the texts `--filter` gave, each a case's name may hold, or `None` without one.
    /// A text that was given twice counts once.
    pub fn holds(mut texts: Vec<String>) -> Option<Self> {
        let mut seen = HashSet::new();
        texts.retain(|text| seen.insert(text.clone()));
        (!texts.is_empty()).then_some(Self::Holds(texts))
    }

    /// The same filter whatever the order of its texts.
    pub fn ordered(&self) -> Cow<'_, Self> {
        match self {
            Self::Holds(texts) if !texts.is_sorted() => {
                let mut texts = texts.clone();
                texts.sort_unstable();
                Cow::Owned(Self::Holds(texts))
            }
            _ => Cow::Borrowed(self),
        }
    }

    /// One rule for every runner, so the cases fastgate expects are the cases the runner was
    /// asked for.
    pub fn matches(&self, id: &CaseId) -> bool {
        self.takes(Grain::Case, id)
    }

    /// The same rule for a runner that lists its cases at `grain`.
    pub fn takes(&self, grain: Grain, id: &CaseId) -> bool {
        match self {
            Self::Holds(texts) => {
                let name = self.reads(grain, id);
                texts.iter().any(|text| name.contains(text.as_str()))
            }
            Self::Files(files) => files.matches(grain, id),
            Self::Case(case) => case == id,
        }
    }

    /// What the filter reads of a case: its whole ID, for one exact case or a runner that lists
    /// files, or only its own name.
    pub(crate) fn reads<'a>(&self, grain: Grain, id: &'a CaseId) -> &'a str {
        match grain == Grain::File || matches!(self, Self::Case(_)) {
            true => &id.0,
            false => id.name(),
        }
    }

    /// Whether the filter takes the case `id` in every run over the same files, for a runner whose
    /// tests make the end of their names while they run, from the first `opens` on. `None` when
    /// it takes the case by that end, which another run can make another way.
    pub fn takes_always(&self, id: &CaseId, opens: char) -> Option<bool> {
        let written = |id: &CaseId| id.0.split(opens).next().map(|name| CaseId(name.to_owned()));
        match self.matches(id) {
            true => written(id).filter(|name| self.matches(name)).map(|_| true),
            false => Some(false),
        }
    }

    /// The texts as given on the command line, each after its own flag.
    pub fn texts(&self) -> &[String] {
        match self {
            Self::Holds(texts) => texts,
            Self::Files(files) => &files.texts,
            Self::Case(c) => std::slice::from_ref(&c.0),
        }
    }

    /// The command-line flag that gives this filter.
    pub fn flag(&self) -> &'static str {
        match self {
            Self::Holds(_) | Self::Files(_) => "--filter",
            Self::Case(_) => "--case",
        }
    }

    /// The filter as the command line gives it, with each text shown by `show`, such as
    /// `--filter a --filter b`. A text that starts with `-` joins its flag, because alone it would
    /// read as a flag of its own.
    pub fn shown(&self, show: impl Fn(&str) -> String) -> String {
        let each = self.texts().iter().map(|text| {
            let join = if text.starts_with('-') { '=' } else { ' ' };
            format!("{}{join}{}", self.flag(), show(text))
        });
        each.collect::<Vec<_>>().join(" ")
    }

    /// The same filter with each text changed by `change`.
    pub fn with_texts(&self, change: impl Fn(&str) -> String) -> Self {
        match self {
            Self::Holds(_) | Self::Files(_) => {
                Self::Holds(self.texts().iter().map(|text| change(text)).collect())
            }
            Self::Case(id) => Self::Case(CaseId(change(&id.0))),
        }
    }

    /// The error a runner gives when this filter takes none of `target`'s cases: the ordinary miss
    /// another target's match may excuse.
    pub fn missed(&self, target: &str) -> fastgate_diag::Diagnostic {
        fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING,
            format!(
                "target `{target}`: {} matches none of its cases",
                self.shown(|text| format!("`{text}`"))
            ),
        )
    }

    /// The texts of several that take none of `cases`, by `name` of each case. One text alone is
    /// never left over here, because a target it misses is a miss of the whole filter.
    pub fn unmatched<'a>(
        &self,
        cases: impl IntoIterator<Item = &'a CaseId> + Clone,
        name: impl Fn(&'a CaseId) -> &'a str,
    ) -> Vec<String> {
        let texts = self.texts();
        if texts.len() < 2 {
            return Vec::new();
        }
        let taken = |text: &str| {
            cases.clone().into_iter().any(|id| match self {
                Self::Files(files) => files.takes(Grain::Case, text, id),
                _ => name(id).contains(text),
            })
        };
        texts.iter().filter(|text| !taken(text)).cloned().collect()
    }

    /// The texts that took no case in any target of a run, given for each target whether it
    /// missed the whole filter and the texts it left over. A target that learnt nothing of its
    /// cases leaves nothing over, so it excuses every text. A run whose every target missed the
    /// whole filter gets none here, because each target's miss is its error.
    pub fn left_over_everywhere<'a>(
        &self,
        targets: impl IntoIterator<Item = (bool, &'a [String])>,
    ) -> Vec<String> {
        let mut missed: Option<Vec<&String>> = None;
        for (_, left_over) in targets.into_iter().filter(|(whole, _)| !whole) {
            let kept = missed.get_or_insert_with(|| left_over.iter().collect());
            kept.retain(|text| left_over.contains(text));
        }
        missed.unwrap_or_default().into_iter().cloned().collect()
    }

    /// The error of each text [`Filter::left_over_everywhere`] gives, shown by `show`, which hides
    /// any secret a text holds.
    pub fn missed_everywhere<'a>(
        &self,
        targets: impl IntoIterator<Item = (bool, &'a [String])>,
        show: impl Fn(&str) -> String,
    ) -> Vec<fastgate_diag::Diagnostic> {
        let error = |text: String| {
            fastgate_diag::Diagnostic::error(
                &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING,
                format!(
                    "{} `{}` matches no case of any target the run selected",
                    self.flag(),
                    show(&text)
                ),
            )
        };
        self.left_over_everywhere(targets)
            .into_iter()
            .map(error)
            .collect()
    }
}

#[cfg(test)]
#[test]
fn a_filter_that_takes_no_case_names_its_flag_and_text() {
    let code = &fastgate_diag::codes::run::FILTER_MATCHES_NOTHING;
    for (filter, said) in [
        (
            Filter::Holds(vec!["parse".into()]),
            "target `api`: --filter `parse` matches none of its cases",
        ),
        (
            Filter::Holds(vec!["parse".into(), "lex".into()]),
            "target `api`: --filter `parse` --filter `lex` matches none of its cases",
        ),
        (
            Filter::Case(CaseId("pkg::parse".into())),
            "target `api`: --case `pkg::parse` matches none of its cases",
        ),
    ] {
        let miss = filter.missed("api");
        assert_eq!(miss.code.id, code.id);
        assert_eq!(miss.severity, fastgate_diag::Severity::Error);
        assert_eq!(miss.cause, said);
    }
}

#[cfg(test)]
#[test]
fn several_texts_take_a_case_that_holds_any_and_name_the_ones_left_over() {
    let filter = Filter::holds(vec!["fmt".into(), "go::".into(), "nope".into()]).expect("texts");
    let ids = ["cli fmt::wide", "cli runners::go::plan", "cli other"].map(|s| CaseId(s.into()));
    assert!(filter.matches(&ids[0]) && filter.matches(&ids[1]) && !filter.matches(&ids[2]));
    assert_eq!(filter.unmatched(&ids, CaseId::name), ["nope"]);
    assert_eq!(
        filter.shown(str::to_owned),
        "--filter fmt --filter go:: --filter nope"
    );
    assert_eq!(Filter::holds(Vec::new()), None);
    // One text alone leaves nothing over: a target it misses is a miss of the whole filter.
    let one = Filter::holds(vec!["nope".into()]).expect("text");
    assert!(one.unmatched(&ids, CaseId::name).is_empty());
}

#[cfg(test)]
#[test]
fn a_text_is_an_error_only_when_no_target_took_a_case_with_it() {
    let filter = Filter::holds(vec!["a".into(), "b".into(), "c".into()]).expect("texts");
    let (left_b, left_bc, all) = (["b".to_owned()], ["b".to_owned(), "c".to_owned()], []);
    let causes = |targets: &[(bool, &[String])]| {
        let errors = filter.missed_everywhere(targets.iter().copied(), str::to_owned);
        errors.into_iter().map(|d| d.cause).collect::<Vec<_>>()
    };
    let said = "--filter `b` matches no case of any target the run selected";
    assert_eq!(causes(&[(false, &left_bc), (false, &left_b)]), [said]);
    // A target that missed the whole filter excuses nothing, and one that learnt nothing excuses all.
    assert_eq!(causes(&[(true, &[]), (false, &left_b)]), [said]);
    assert!(causes(&[(false, &left_b), (false, &all)]).is_empty());
    // Every target missed: each target's own miss is the error.
    assert!(causes(&[(true, &[]), (true, &[])]).is_empty());
}

#[cfg(test)]
#[test]
fn a_filter_is_one_thing_whatever_the_order_of_its_texts() {
    let holds = |texts: &[&str]| {
        let texts = texts.iter().map(|t| (*t).to_owned()).collect();
        Filter::holds(texts).expect("texts")
    };
    let one = holds(&["a", "b"]);
    assert_eq!(holds(&["b", "a", "b"]).texts(), ["b", "a"]);
    for same in [&["a", "b"][..], &["b", "a"], &["b", "a", "b"]] {
        assert_eq!(*holds(same).ordered(), one);
    }
    assert_ne!(*holds(&["a"]).ordered(), one);
    let case = Filter::Case(CaseId("b a".into()));
    assert_eq!(*case.ordered(), case);
}

#[cfg(test)]
#[test]
fn a_name_that_a_run_makes_decides_nothing_about_another_run() {
    let holds = |text: &str| Filter::Holds(vec![text.to_owned()]);
    let made = CaseId("tests/a.py test_data[at 0x7f]".into());
    assert_eq!(holds("test_data").takes_always(&made, '['), Some(true));
    assert_eq!(holds("other").takes_always(&made, '['), Some(false));
    assert_eq!(holds("0x7f").takes_always(&made, '['), None);
    let exact = Filter::Case(made.clone());
    assert_eq!(exact.takes_always(&made, '['), None);
    let plain = CaseId("tests/a.py test_plain".into());
    let exact = Filter::Case(plain.clone());
    assert_eq!(exact.takes_always(&plain, '['), Some(true));
}
