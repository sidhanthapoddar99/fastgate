//! Follows a lockfile's links from the project's own parts, to say what only development needs and
//! which package brings each one in.

use super::{Lock, Package};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// Where a package's code comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum From {
    /// The project itself: a member of its workspace, or a folder it names.
    Project,
    Registry,
    /// A Git repository, an address or another registry.
    Elsewhere,
}

#[derive(Debug, Clone)]
struct Node {
    name: String,
    version: String,
    from: From,
    links: Vec<Link>,
}

#[derive(Debug, Clone, Copy)]
struct Link {
    to: usize,
    development: bool,
}

/// The packages of a lockfile and what each one needs.
#[derive(Debug, Default)]
pub(super) struct Graph {
    nodes: Vec<Node>,
    /// A package that more than development needs could not be found.
    lost: bool,
}

impl Graph {
    /// Adds a package and gives its number, for [`Graph::link`].
    pub(super) fn add(&mut self, name: &str, version: &str, from: From) -> usize {
        self.nodes.push(Node {
            name: name.to_owned(),
            version: version.to_owned(),
            from,
            links: Vec::new(),
        });
        self.nodes.len() - 1
    }

    pub(super) fn link(&mut self, by: usize, to: usize, development: bool) {
        self.nodes[by].links.push(Link { to, development });
    }

    /// Notes that a need leads nowhere this reader can follow. What it brings in may be reached by
    /// development alone, so no package is called that any more.
    pub(super) fn lose(&mut self) {
        self.lost = true;
    }

    /// The packages from the registry, each version once.
    pub(super) fn lock(self, members: Option<Vec<String>>) -> Lock {
        let mut by: Vec<Option<usize>> = vec![None; self.nodes.len()];
        let mut production = vec![false; self.nodes.len()];
        self.walk(false, &mut by);
        for (at, by) in by.iter().enumerate() {
            production[at] = by.is_some();
        }
        self.walk(true, &mut by);
        let mut packages: BTreeMap<(&str, &str), Package> = BTreeMap::new();
        for (at, node) in self.nodes.iter().enumerate() {
            if node.from != From::Registry {
                continue;
            }
            // One that nothing leads to is there for a reason the lockfile does not give.
            let development = !self.lost && by[at].is_some() && !production[at];
            let package = Package {
                name: node.name.clone(),
                version: node.version.clone(),
                development,
                by: by[at].map(|by| self.nodes[by].name.clone()),
                ..Package::default()
            };
            match packages.entry((&node.name, &node.version)) {
                std::collections::btree_map::Entry::Vacant(empty) => {
                    empty.insert(package);
                }
                std::collections::btree_map::Entry::Occupied(mut kept) => {
                    if kept.get().development && !development {
                        kept.insert(package);
                    }
                }
            }
        }
        let elsewhere = (self.nodes.iter()).filter(|node| node.from == From::Elsewhere);
        Lock {
            elsewhere: elsewhere.count(),
            packages: packages.into_values().collect(),
            members,
        }
    }

    /// Reaches every package that is not reached yet, nearest first, and notes the one the project
    /// names itself on the way there.
    fn walk(&self, development: bool, by: &mut [Option<usize>]) {
        let mut next: VecDeque<usize> = (0..self.nodes.len())
            .filter(|at| self.nodes[*at].from == From::Project)
            .collect();
        // What an earlier walk reached can lead on through a development link of the project only,
        // so starting at the project again is enough.
        let mut seen: Vec<bool> = by.iter().map(Option::is_some).collect();
        for at in &next {
            seen[*at] = true;
        }
        while let Some(at) = next.pop_front() {
            for link in &self.nodes[at].links {
                if seen[link.to] || (link.development && !development) {
                    continue;
                }
                seen[link.to] = true;
                let own = self.nodes[at].from == From::Project;
                by[link.to] = if own { Some(link.to) } else { by[at] };
                next.push_back(link.to);
            }
        }
    }
}

/// Finds a package by its name alone where a lockfile has one version of it, else by the version.
#[derive(Debug, Default)]
pub(super) struct Names<'a> {
    by_name: HashMap<&'a str, Vec<(&'a str, usize)>>,
}

impl<'a> Names<'a> {
    pub(super) fn add(&mut self, name: &'a str, version: &'a str, at: usize) {
        self.by_name.entry(name).or_default().push((version, at));
    }

    /// Every package a dependency may mean. Without a version, that is each one of the name.
    pub(super) fn meant(&self, name: &str, version: Option<&str>) -> impl Iterator<Item = usize> {
        let all = self
            .by_name
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or_default();
        (all.iter())
            .filter(move |(has, _)| version.is_none_or(|version| version == *has))
            .map(|(_, at)| *at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_is_for_development_when_only_development_leads_to_it() {
        let mut graph = Graph::default();
        let app = graph.add("app", "0", From::Project);
        let web = graph.add("web", "1.0.0", From::Registry);
        let test = graph.add("test", "1.0.0", From::Registry);
        let shared = graph.add("shared", "1.0.0", From::Registry);
        let deep = graph.add("deep", "1.0.0", From::Registry);
        graph.add("alone", "1.0.0", From::Registry);
        let git = graph.add("git", "1.0.0", From::Elsewhere);
        graph.link(app, test, true);
        graph.link(app, web, false);
        graph.link(app, git, false);
        graph.link(test, deep, false);
        graph.link(test, shared, false);
        graph.link(web, shared, false);
        graph.link(shared, web, false);
        let lock = graph.lock(None);
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.development, p.by.as_deref()))
            .collect();
        let expected = [
            ("alone", false, None),
            ("deep", true, Some("test")),
            ("shared", false, Some("web")),
            ("test", true, Some("test")),
            ("web", false, Some("web")),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 1);
    }

    #[test]
    fn one_version_in_two_places_is_one_package_and_production_wins() {
        let mut graph = Graph::default();
        let app = graph.add("app", "0", From::Project);
        for development in [true, false] {
            let at = graph.add("twice", "1.0.0", From::Registry);
            graph.link(app, at, development);
        }
        let packages = graph.lock(None).packages;
        assert_eq!(packages.len(), 1);
        assert!(!packages[0].development);
    }

    #[test]
    fn a_need_that_leads_nowhere_leaves_nothing_to_development_alone() {
        let mut graph = Graph::default();
        let app = graph.add("app", "0", From::Project);
        let test = graph.add("test", "1.0.0", From::Registry);
        graph.link(app, test, true);
        graph.lose();
        assert!(!graph.lock(None).packages[0].development);
    }
}
