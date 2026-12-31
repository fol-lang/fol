use super::{
    solve_revisions, PinPolicy, ReachedRequirements, RevisionGraph, RevisionRequest,
    RevisionRequirement, RevisionSelection, SelectedRevision,
};
use crate::{PackageError, PackageErrorKind, SemverReq};
use std::collections::{BTreeMap, BTreeSet};

/// Repositories in memory. A package is `name@tag`, a revision is `tag@name`.
#[derive(Default)]
struct Repositories {
    tags: BTreeMap<&'static str, Vec<&'static str>>,
    needs: BTreeMap<String, Vec<(&'static str, &'static str)>>,
    dead: BTreeSet<&'static str>,
    optional: BTreeSet<&'static str>,
    pins: Vec<(&'static str, &'static str, &'static str)>,
    policy: Option<PinPolicy>,
    asked: BTreeSet<String>,
}

fn request(raw: &str) -> RevisionRequest {
    match SemverReq::parse(raw) {
        Some(requirement) => RevisionRequest::Version(requirement),
        None => RevisionRequest::Exact(raw.to_string()),
    }
}

fn revision(repository: &str, tag: &str) -> SelectedRevision {
    SelectedRevision {
        revision: format!("{tag}@{repository}"),
        tag: Some(tag.to_string()),
    }
}

impl Repositories {
    fn repository(mut self, name: &'static str, tags: &[&'static str]) -> Self {
        self.tags.insert(name, tags.to_vec());
        self
    }

    fn package(mut self, name: &str, needs: &[(&'static str, &'static str)]) -> Self {
        self.needs.insert(name.to_string(), needs.to_vec());
        self
    }

    fn pin(mut self, name: &'static str, asked: &'static str, tag: &'static str) -> Self {
        self.pins.push((name, asked, tag));
        self
    }

    fn policy(mut self, policy: PinPolicy) -> Self {
        self.policy = Some(policy);
        self
    }

    fn solve(&mut self) -> Result<Vec<String>, String> {
        solve_revisions(self)
            .map(|solved| {
                solved
                    .selection
                    .into_iter()
                    .map(|((repository, asked), found)| {
                        format!("{repository} {asked} -> {}", found.tag.unwrap())
                    })
                    .collect()
            })
            .map_err(|error| error.message().to_string())
    }
}

impl RevisionGraph for Repositories {
    type Error = PackageError;

    fn reach(
        &mut self,
        selection: &RevisionSelection,
    ) -> Result<ReachedRequirements<PackageError>, PackageError> {
        let mut requirements = BTreeSet::new();
        let mut queue = vec!["root".to_string()];
        let mut seen = BTreeSet::new();
        while let Some(package) = queue.pop() {
            if !seen.insert(package.clone()) {
                continue;
            }
            for (repository, asked) in self.needs.get(&package).into_iter().flatten() {
                let key = (repository.to_string(), request(asked));
                if let Some(found) = selection.get(&key) {
                    queue.push(format!("{repository}@{}", found.tag.as_ref().unwrap()));
                }
                requirements.insert(RevisionRequirement {
                    repository: key.0,
                    request: key.1,
                    asked_by: package.clone(),
                });
            }
        }
        Ok(ReachedRequirements {
            requirements,
            unreadable: BTreeMap::new(),
        })
    }

    fn tags(&mut self, repository: &str) -> Result<Vec<String>, PackageError> {
        self.asked.insert(repository.to_string());
        if self.dead.contains(repository) {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!("{repository} is gone"),
            ));
        }
        Ok(self.tags[repository]
            .iter()
            .map(|tag| tag.to_string())
            .collect())
    }

    fn tag_revision(&mut self, repository: &str, tag: &str) -> Result<String, PackageError> {
        Ok(revision(repository, tag).revision)
    }

    fn exact_revision(
        &mut self,
        repository: &str,
        place: &str,
    ) -> Result<SelectedRevision, PackageError> {
        self.tags(repository)?;
        Ok(revision(repository, place.trim_start_matches("tag:")))
    }

    fn pins(&self, repository: &str) -> Vec<(RevisionRequest, SelectedRevision)> {
        self.pins
            .iter()
            .filter(|(name, _, _)| *name == repository)
            .map(|(name, asked, tag)| (request(asked), revision(name, tag)))
            .collect()
    }

    fn pin_policy(&self, _: &str) -> PinPolicy {
        self.policy.unwrap_or(PinPolicy::Keep)
    }

    fn is_optional(&self, repository: &str) -> bool {
        self.optional.contains(repository)
    }

    fn repository_label(&self, repository: &str) -> String {
        format!("git+{repository}")
    }
}

#[test]
fn a_diamond_shares_the_highest_minimum_and_incompatible_versions_split() {
    let mut graph = Repositories::default()
        .repository("mid_a", &["v0.1.0", "v0.1.1"])
        .repository("mid_b", &["v0.1.0"])
        .repository(
            "leaf",
            &["v0.1.0", "v0.1.2", "v0.1.5", "v0.2.0", "v1.0.0", "v2.0.0"],
        )
        .package(
            "root",
            &[
                ("mid_a", "^0.1.0"),
                ("mid_b", "^0.1.0"),
                ("leaf", "^0.2.0"),
                ("leaf", "^2.0.0"),
            ],
        )
        .package("mid_a@v0.1.0", &[("leaf", "^0.1.0")])
        .package("mid_b@v0.1.0", &[("leaf", "^0.1.2"), ("leaf", "^1.0.0")]);
    assert_eq!(
        graph.solve().unwrap(),
        [
            "leaf ^0.1.0 -> v0.1.2",
            "leaf ^0.1.2 -> v0.1.2",
            "leaf ^0.2.0 -> v0.2.0",
            "leaf ^1.0.0 -> v1.0.0",
            "leaf ^2.0.0 -> v2.0.0",
            "mid_a ^0.1.0 -> v0.1.0",
            "mid_b ^0.1.0 -> v0.1.0",
        ]
    );
}

#[test]
fn versions_that_ask_for_each_other_settle() {
    let mut graph = Repositories::default()
        .repository("x", &["v1.0.0", "v1.1.0"])
        .repository("y", &["v1.0.0", "v1.1.0"])
        .package("root", &[("x", "^1.0.0"), ("y", "^1.0.0")])
        .package("x@v1.0.0", &[("y", "^1.1.0")])
        .package("y@v1.1.0", &[("x", "^1.1.0")]);
    assert_eq!(
        graph.solve().unwrap(),
        [
            "x ^1.0.0 -> v1.1.0",
            "x ^1.1.0 -> v1.1.0",
            "y ^1.0.0 -> v1.1.0",
        ]
    );
}

#[test]
fn a_package_that_no_chosen_version_needs_is_never_asked_for() {
    for needs in [
        [("a", "^1.0.0"), ("b", "^1.0.0")],
        [("b", "^1.0.0"), ("a", "^1.0.0")],
    ] {
        let mut graph = Repositories::default()
            .repository("a", &["v1.0.0", "v1.2.0"])
            .repository("b", &["v1.0.0"])
            .package("root", &needs)
            .package("a@v1.0.0", &[("gone", "^1.0.0"), ("gone", "tag:x")])
            .package("b@v1.0.0", &[("a", "^1.2.0")]);
        graph.dead.insert("gone");
        let solved = graph.solve().unwrap();
        assert_eq!(solved[0], "a ^1.0.0 -> v1.2.0");
        assert!(!graph.asked.contains("gone"));
    }
}

#[test]
fn a_dead_repository_counts_only_when_it_is_still_needed() {
    let graph = || {
        let mut graph = Repositories::default()
            .repository("a", &["v1.0.0", "v1.2.0"])
            .repository("b", &["v1.0.0"])
            .repository("c", &["v1.0.0"])
            .package("root", &[("a", "^1.0.0"), ("b", "^1.0.0")])
            .package("a@v1.0.0", &[("gone", "^1.0.0")])
            .package("b@v1.0.0", &[("c", "^1.0.0")]);
        graph.dead.insert("gone");
        graph
    };
    assert_eq!(graph().solve().unwrap_err(), "gone is gone");
    let mut raised = graph().package("c@v1.0.0", &[("a", "^1.2.0")]);
    assert!(raised.solve().is_ok());
    let mut optional = graph();
    optional.optional.insert("gone");
    let solved = solve_revisions(&mut optional).unwrap();
    assert_eq!(solved.unanswered.keys().collect::<Vec<_>>(), ["gone"]);
}

#[test]
fn an_open_ended_requirement_joins_a_bucket_in_use() {
    let leaf = ["v1.0.0", "v1.5.0", "v2.0.0", "v2.1.0"];
    type Case = (
        &'static [(&'static str, &'static str)],
        &'static [&'static str],
    );
    let cases: [Case; 5] = [
        (
            &[("leaf", ">=1.5.0"), ("leaf", "^2.0.0")],
            &["leaf ^2.0.0 -> v2.0.0", "leaf >=1.5.0 -> v2.0.0"],
        ),
        (&[("leaf", ">=1.6.0")], &["leaf >=1.6.0 -> v2.0.0"]),
        (
            &[("leaf", ">=1.2.0"), ("leaf", "^1.0.0")],
            &["leaf ^1.0.0 -> v1.5.0", "leaf >=1.2.0 -> v1.5.0"],
        ),
        (
            &[("leaf", ">=1.6.0"), ("leaf", "^1.0.0")],
            &["leaf ^1.0.0 -> v1.0.0", "leaf >=1.6.0 -> v2.0.0"],
        ),
        (
            &[("leaf", ">=1.0.0"), ("leaf", ">=2.1.0")],
            &["leaf >=1.0.0 -> v2.1.0", "leaf >=2.1.0 -> v2.1.0"],
        ),
    ];
    for (needs, expected) in cases {
        let mut graph = Repositories::default()
            .repository("leaf", &leaf)
            .package("root", needs);
        assert_eq!(graph.solve().unwrap(), expected, "{needs:?}");
    }
}

#[test]
fn two_versions_of_one_package_may_depend_on_each_other() {
    let mut graph = Repositories::default()
        .repository("foo", &["v1.0.0", "v2.0.0"])
        .package("root", &[("foo", "^2.0.0")])
        .package("foo@v2.0.0", &[("foo", "^1.0.0")]);
    assert_eq!(graph.solve().unwrap().len(), 2);
}

#[test]
fn pins_hold_until_a_requirement_outgrows_them() {
    let graph = |needs: &[(&'static str, &'static str)]| {
        Repositories::default()
            .repository("leaf", &["v0.1.0", "v0.1.4", "v0.1.9"])
            .package("root", needs)
            .pin("leaf", "^0.1.0", "v0.1.4")
            .pin("leaf", "branch:main", "main-then")
    };
    let mut kept = graph(&[("leaf", "^0.1.0"), ("leaf", "branch:main")]);
    assert_eq!(
        kept.solve().unwrap(),
        ["leaf ^0.1.0 -> v0.1.4", "leaf branch:main -> main-then"]
    );
    assert!(kept.asked.is_empty(), "pinned revisions need no repository");

    let mut raised = graph(&[("leaf", "^0.1.0"), ("leaf", "^0.1.5")]);
    assert_eq!(
        raised.solve().unwrap(),
        ["leaf ^0.1.0 -> v0.1.9", "leaf ^0.1.5 -> v0.1.9"]
    );

    let mut refreshed =
        graph(&[("leaf", "^0.1.0"), ("leaf", "branch:main")]).policy(PinPolicy::Refresh);
    assert_eq!(
        refreshed.solve().unwrap(),
        ["leaf ^0.1.0 -> v0.1.4", "leaf branch:main -> branch:main"]
    );

    let mut updated = graph(&[("leaf", "^0.1.0")]).policy(PinPolicy::Newest);
    assert_eq!(updated.solve().unwrap(), ["leaf ^0.1.0 -> v0.1.9"]);
    let mut offline = graph(&[("leaf", "^0.1.0")]).policy(PinPolicy::Newest);
    offline.dead.insert("leaf");
    assert_eq!(offline.solve().unwrap_err(), "leaf is gone");
}

#[test]
fn a_requirement_without_a_version_names_who_asked() {
    let mut conflict = Repositories::default()
        .repository("leaf", &["v1.0.0", "v1.5.0"])
        .repository("n", &["v1.0.0"])
        .package("root", &[("leaf", "^1.5.0"), ("n", "^1.0.0")])
        .package("n@v1.0.0", &[("leaf", "~1.0.0")]);
    assert_eq!(
        conflict.solve().unwrap_err(),
        "no version of 'git+leaf' satisfies '^1.5.0' (asked by root) and '~1.0.0' \
         (asked by n@v1.0.0); it has v1.5.0, v1.0.0"
    );
    let mut untagged = Repositories::default()
        .repository("leaf", &["nightly", "v1.0"])
        .package("root", &[("leaf", "^1.0.0")]);
    assert!(untagged
        .solve()
        .unwrap_err()
        .ends_with("the repository has no version tags such as 'v1.2.3'"));
}

#[test]
fn a_graph_without_a_stable_choice_is_refused() {
    let mut graph = Repositories::default()
        .repository("p", &["v1.0.0", "v1.5.0", "v2.0.0"])
        .repository("q", &["v1.0.0"])
        .package("root", &[("p", ">=1.5.0"), ("p", "^1.0.0")])
        .package("p@v1.5.0", &[("q", "^1.0.0")])
        .package("q@v1.0.0", &[("p", "=1.0.0")]);
    assert!(graph.solve().unwrap_err().contains("contradict each other"));
}

#[test]
fn an_open_ended_requirement_waits_for_the_buckets_of_deeper_packages() {
    let mut graph = Repositories::default()
        .repository("leaf", &["v1.5.0", "v2.0.0"])
        .repository("m", &["v1.0.0"])
        .package("root", &[("leaf", ">=1.5.0"), ("m", "^1.0.0")])
        .package("m@v1.0.0", &[("leaf", "^2.0.0")]);
    assert_eq!(
        graph.solve().unwrap()[..2],
        ["leaf ^2.0.0 -> v2.0.0", "leaf >=1.5.0 -> v2.0.0"]
    );
}

#[test]
fn an_open_ended_requirement_stops_going_in_circles() {
    let mut graph = Repositories::default()
        .repository("p", &["v1.5.0", "v2.0.0"])
        .repository("q", &["v1.0.0"])
        .package(
            "root",
            &[("p", ">=1.6.0"), ("p", "~1.5.0"), ("p", ">=1.5.0")],
        )
        .package("p@v2.0.0", &[("q", "^1.0.0")])
        .package("q@v1.0.0", &[("p", "^1.0.0")]);
    assert_eq!(
        graph.solve().unwrap(),
        [
            "p ^1.0.0 -> v1.5.0",
            "p ~1.5.0 -> v1.5.0",
            "p >=1.5.0 -> v1.5.0",
            "p >=1.6.0 -> v2.0.0",
            "q ^1.0.0 -> v1.0.0",
        ]
    );
    let mut circle = Repositories::default()
        .repository("p", &["v1.5.0", "v2.0.0"])
        .repository("q", &["v1.0.0"])
        .repository("r", &["v1.0.0", "v1.1.0"])
        .package("root", &[("r", "^1.0.0")])
        .package("r@v1.0.0", &[("p", ">=2.0.0"), ("r", "^1.1.0")])
        .package("r@v1.1.0", &[("p", ">=1.0.0")])
        .package("p@v1.5.0", &[("p", "^2.0.0")])
        .package("p@v2.0.0", &[("q", "^1.0.0")]);
    assert!(circle.solve().is_ok());
}
