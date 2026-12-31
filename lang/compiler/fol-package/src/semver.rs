#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemverVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SemverCompatBucket {
    ZeroZeroPatch(u64),
    ZeroMinor(u64),
    Major(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SemverReq {
    Caret(SemverVersion),
    Tilde(SemverVersion),
    Gte(SemverVersion),
    Exact(SemverVersion),
}

impl SemverVersion {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let body = trimmed.strip_prefix('v').unwrap_or(trimmed);
        let mut parts = body.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        if [major, minor, patch].iter().any(|part| {
            part.is_empty()
                || (part.len() > 1 && part.starts_with('0'))
                || !part.chars().all(|ch| ch.is_ascii_digit())
        }) {
            return None;
        }
        Some(Self {
            major: major.parse().ok()?,
            minor: minor.parse().ok()?,
            patch: patch.parse().ok()?,
        })
    }

    pub fn render(self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }

    pub fn compat_bucket(self) -> SemverCompatBucket {
        if self.major == 0 && self.minor == 0 {
            SemverCompatBucket::ZeroZeroPatch(self.patch)
        } else if self.major == 0 {
            SemverCompatBucket::ZeroMinor(self.minor)
        } else {
            SemverCompatBucket::Major(self.major)
        }
    }
}

impl SemverReq {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix(">=") {
            return SemverVersion::parse(rest).map(Self::Gte);
        }
        if let Some(rest) = trimmed.strip_prefix('^') {
            return SemverVersion::parse(rest).map(Self::Caret);
        }
        if let Some(rest) = trimmed.strip_prefix('~') {
            return SemverVersion::parse(rest).map(Self::Tilde);
        }
        if let Some(rest) = trimmed.strip_prefix('=') {
            return SemverVersion::parse(rest).map(Self::Exact);
        }
        SemverVersion::parse(trimmed).map(Self::Exact)
    }

    pub fn min_version(self) -> SemverVersion {
        match self {
            Self::Caret(v) | Self::Tilde(v) | Self::Gte(v) | Self::Exact(v) => v,
        }
    }

    pub fn compat_bucket(self) -> SemverCompatBucket {
        self.min_version().compat_bucket()
    }

    pub fn matches(self, version: SemverVersion) -> bool {
        match self {
            Self::Caret(min) => {
                if min.major > 0 {
                    version.major == min.major && version >= min
                } else if min.minor > 0 {
                    version.major == 0 && version.minor == min.minor && version >= min
                } else {
                    version == min
                }
            }
            Self::Tilde(min) => {
                version.major == min.major && version.minor == min.minor && version >= min
            }
            Self::Gte(min) => version >= min,
            Self::Exact(exact) => version == exact,
        }
    }
}

/// Selects the lowest SemVer tag satisfying every constraint (Go-style MVS).
pub fn select_mvs_tag(
    constraints: &[SemverReq],
    tags: &[String],
) -> Option<(String, SemverVersion)> {
    if constraints.is_empty() {
        return None;
    }
    let mut candidates: Vec<(SemverVersion, bool, String)> = tags
        .iter()
        .filter_map(|tag| {
            let version = SemverVersion::parse(tag)?;
            if constraints.iter().all(|req| req.matches(version)) {
                let prefers_v = !tag.trim().starts_with('v');
                Some((version, prefers_v, tag.clone()))
            } else {
                None
            }
        })
        .collect();
    candidates.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(&right.2))
    });
    candidates
        .into_iter()
        .next()
        .map(|(version, _, tag)| (tag, version))
}

/// Resolves all SemVer constraints for one repository into compatibility buckets,
/// folding unbounded `>=` constraints into the lowest compatible active bucket.
pub fn resolve_repo_mvs_buckets(
    repo_id: &str,
    reqs: &[SemverReq],
    tags: &[String],
) -> Result<
    std::collections::BTreeMap<SemverCompatBucket, (String, SemverVersion)>,
    crate::PackageError,
> {
    let mut bounded: std::collections::BTreeMap<
        SemverCompatBucket,
        std::collections::BTreeSet<SemverReq>,
    > = std::collections::BTreeMap::new();
    let mut gtes: std::collections::BTreeSet<SemverReq> = std::collections::BTreeSet::new();
    for &req in reqs {
        match req {
            SemverReq::Gte(_) => {
                gtes.insert(req);
            }
            other => {
                bounded
                    .entry(other.compat_bucket())
                    .or_default()
                    .insert(other);
            }
        }
    }

    let mut unfolded_gtes: Vec<SemverReq> = Vec::new();
    for gte in gtes {
        let mut folded = false;
        let candidate_buckets: Vec<SemverCompatBucket> = bounded.keys().copied().collect();
        for bucket in candidate_buckets {
            let mut combined: Vec<SemverReq> = bounded[&bucket].iter().copied().collect();
            combined.push(gte);
            if select_mvs_tag(&combined, tags).is_some() {
                bounded.entry(bucket).or_default().insert(gte);
                folded = true;
                break;
            }
        }
        if !folded {
            unfolded_gtes.push(gte);
        }
    }

    let mut resolved = std::collections::BTreeMap::new();
    for (bucket, req_set) in &bounded {
        let list: Vec<SemverReq> = req_set.iter().copied().collect();
        let Some(chosen) = select_mvs_tag(&list, tags) else {
            return Err(crate::PackageError::new(
                crate::PackageErrorKind::InvalidInput,
                format!("no tag in '{repo_id}' satisfies semver constraints {list:?}"),
            ));
        };
        resolved.insert(*bucket, chosen);
    }

    if !unfolded_gtes.is_empty() {
        let Some(chosen) = select_mvs_tag(&unfolded_gtes, tags) else {
            return Err(crate::PackageError::new(
                crate::PackageErrorKind::InvalidInput,
                format!("no tag in '{repo_id}' satisfies semver constraints {unfolded_gtes:?}"),
            ));
        };
        let bucket = chosen.1.compat_bucket();
        if resolved.contains_key(&bucket) {
            return Err(crate::PackageError::new(
                crate::PackageErrorKind::InvalidInput,
                format!(
                    "conflicting semver constraints in '{repo_id}' for bucket {bucket:?}: {reqs:?}"
                ),
            ));
        }
        resolved.insert(bucket, chosen);
    }

    Ok(resolved)
}

/// Looks up the selected `(tag, version)` for a single requirement from a resolved map.
pub fn select_mvs_for_req(
    selected: &MvsSelectionMap,
    repo_id: &str,
    req: SemverReq,
) -> Option<(String, SemverVersion)> {
    match req {
        SemverReq::Gte(_) => selected
            .iter()
            .filter(|((id, _), (_, ver))| id == repo_id && req.matches(*ver))
            .map(|(_, val)| val.clone())
            .min_by_key(|(_, ver)| *ver),
        other => selected
            .get(&(repo_id.to_string(), other.compat_bucket()))
            .cloned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MvsGraphEdge {
    pub repo_id: String,
    pub requirement: SemverReq,
}

pub type MvsSelectionMap =
    std::collections::BTreeMap<(String, SemverCompatBucket), (String, SemverVersion)>;

struct MvsGraphPass<'a, F> {
    tags_by_repo: &'a std::collections::BTreeMap<String, Vec<String>>,
    edges_for: F,
    selected: MvsSelectionMap,
    iter_constraints: std::collections::BTreeMap<String, std::collections::BTreeSet<SemverReq>>,
    stack: Vec<(String, Option<SemverVersion>)>,
    visited: std::collections::BTreeSet<(String, Option<SemverVersion>)>,
}

impl<F> MvsGraphPass<'_, F>
where
    F: FnMut(&str, Option<SemverVersion>) -> Vec<MvsGraphEdge>,
{
    fn visit(
        &mut self,
        node: &str,
        version: Option<SemverVersion>,
    ) -> Result<(), crate::PackageError> {
        let state = (node.to_string(), version);
        if self.stack.iter().any(|active| active == &state) {
            let mut cycle: Vec<String> = self.stack.iter().map(|(name, _)| name.clone()).collect();
            cycle.push(node.to_string());
            return Err(crate::PackageError::new(
                crate::PackageErrorKind::ImportCycle,
                format!(
                    "dependency cycle detected during MVS resolution: {}",
                    cycle.join(" -> ")
                ),
            ));
        }
        if !self.visited.insert(state.clone()) {
            return Ok(());
        }
        self.stack.push(state);
        let edges = (self.edges_for)(node, version);
        for edge in edges {
            self.iter_constraints
                .entry(edge.repo_id.clone())
                .or_default()
                .insert(edge.requirement);
            let chosen = if let Some(existing) =
                select_mvs_for_req(&self.selected, &edge.repo_id, edge.requirement)
            {
                existing
            } else {
                let tags = self
                    .tags_by_repo
                    .get(&edge.repo_id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let Some(picked) = select_mvs_tag(&[edge.requirement], tags) else {
                    self.stack.pop();
                    return Err(crate::PackageError::new(
                        crate::PackageErrorKind::InvalidInput,
                        format!(
                            "no tag in '{}' satisfies semver constraints {:?}",
                            edge.repo_id,
                            vec![edge.requirement]
                        ),
                    ));
                };
                picked
            };
            self.visit(&edge.repo_id, Some(chosen.1))?;
        }
        self.stack.pop();
        Ok(())
    }
}

/// Resolves a dependency graph via MVS per `(repo_id, compat_bucket)` and rejects cycles.
pub fn resolve_mvs_graph<F>(
    roots: &[String],
    tags_by_repo: &std::collections::BTreeMap<String, Vec<String>>,
    edges_for: F,
) -> Result<MvsSelectionMap, crate::PackageError>
where
    F: FnMut(&str, Option<SemverVersion>) -> Vec<MvsGraphEdge>,
{
    let mut pass = MvsGraphPass {
        tags_by_repo,
        edges_for,
        selected: MvsSelectionMap::new(),
        iter_constraints: std::collections::BTreeMap::new(),
        stack: Vec::new(),
        visited: std::collections::BTreeSet::new(),
    };

    for _ in 0..64 {
        pass.iter_constraints.clear();
        pass.stack.clear();
        pass.visited.clear();

        for root in roots {
            pass.visit(root, None)?;
        }

        let mut next_selected = MvsSelectionMap::new();
        for (repo_id, req_set) in &pass.iter_constraints {
            let reqs: Vec<SemverReq> = req_set.iter().copied().collect();
            let tags = pass
                .tags_by_repo
                .get(repo_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            for (bucket, chosen) in resolve_repo_mvs_buckets(repo_id, &reqs, tags)? {
                next_selected.insert((repo_id.clone(), bucket), chosen);
            }
        }

        if next_selected == pass.selected {
            return Ok(pass.selected);
        }
        pass.selected = next_selected;
    }

    Err(crate::PackageError::new(
        crate::PackageErrorKind::InvalidInput,
        "MVS dependency resolution did not converge within 64 iterations",
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        resolve_mvs_graph, select_mvs_tag, MvsGraphEdge, SemverCompatBucket, SemverReq,
        SemverVersion,
    };
    use std::collections::BTreeMap;

    #[test]
    fn semver_parser_accepts_v_prefix_and_rejects_prerelease_or_malformed() {
        assert_eq!(
            SemverVersion::parse("v0.1.2"),
            Some(SemverVersion {
                major: 0,
                minor: 1,
                patch: 2
            })
        );
        assert_eq!(
            SemverVersion::parse("1.2.3"),
            Some(SemverVersion {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        assert_eq!(SemverVersion::parse("v0.1.2-rc1"), None);
        assert_eq!(SemverVersion::parse("0.1"), None);
        assert_eq!(SemverVersion::parse("abc"), None);
    }

    #[test]
    fn mvs_unifies_single_bucket_to_highest_minimum_version() {
        let tags = vec![
            "v0.1.0".to_string(),
            "v0.1.2".to_string(),
            "v0.1.5".to_string(),
            "v0.2.0".to_string(),
        ];
        let constraints = vec![
            SemverReq::parse("^0.1.0").unwrap(),
            SemverReq::parse("^0.1.2").unwrap(),
        ];
        let selected = select_mvs_tag(&constraints, &tags).expect("should select v0.1.2");
        assert_eq!(selected.0, "v0.1.2");
        assert_eq!(selected.1.render(), "0.1.2");
    }

    #[test]
    fn zero_x_compatibility_rule_separates_minor_buckets() {
        let c01 = SemverReq::parse("^0.1.0").unwrap();
        let c02 = SemverReq::parse("^0.2.0").unwrap();
        assert_eq!(c01.compat_bucket(), SemverCompatBucket::ZeroMinor(1));
        assert_eq!(c02.compat_bucket(), SemverCompatBucket::ZeroMinor(2));
        assert_ne!(c01.compat_bucket(), c02.compat_bucket());
        assert!(!c01.matches(SemverVersion::parse("0.2.0").unwrap()));
        assert!(c01.matches(SemverVersion::parse("0.1.9").unwrap()));
    }

    #[test]
    fn zero_zero_versions_live_in_separate_buckets() {
        let c001 = SemverReq::parse("^0.0.1").unwrap();
        let c002 = SemverReq::parse("^0.0.2").unwrap();
        assert_eq!(c001.compat_bucket(), SemverCompatBucket::ZeroZeroPatch(1));
        assert_eq!(c002.compat_bucket(), SemverCompatBucket::ZeroZeroPatch(2));
        assert_ne!(c001.compat_bucket(), c002.compat_bucket());

        let tags = BTreeMap::from([(
            "leaf".to_string(),
            vec!["v0.0.1".to_string(), "v0.0.2".to_string()],
        )]);
        let resolved = resolve_mvs_graph(&["root".to_string()], &tags, |node, _| match node {
            "root" => vec![
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: c001,
                },
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: c002,
                },
            ],
            _ => Vec::new(),
        })
        .expect("0.0.1 and 0.0.2 should resolve into distinct buckets");
        assert_eq!(
            resolved[&("leaf".to_string(), SemverCompatBucket::ZeroZeroPatch(1))].0,
            "v0.0.1"
        );
        assert_eq!(
            resolved[&("leaf".to_string(), SemverCompatBucket::ZeroZeroPatch(2))].0,
            "v0.0.2"
        );
    }

    #[test]
    fn incompatible_major_versions_separate_into_distinct_buckets() {
        let c1 = SemverReq::parse("^1.2.0").unwrap();
        let c2 = SemverReq::parse("^2.0.0").unwrap();
        assert_ne!(c1.compat_bucket(), c2.compat_bucket());
        assert!(c1.matches(SemverVersion::parse("1.9.0").unwrap()));
        assert!(!c1.matches(SemverVersion::parse("2.0.0").unwrap()));
    }

    #[test]
    fn tilde_gte_and_zero_zero_constraints_match_precisely() {
        let tilde = SemverReq::parse("~1.2.3").unwrap();
        assert!(tilde.matches(SemverVersion::parse("1.2.9").unwrap()));
        assert!(!tilde.matches(SemverVersion::parse("1.3.0").unwrap()));

        let zero_zero = SemverReq::parse("^0.0.2").unwrap();
        assert!(zero_zero.matches(SemverVersion::parse("0.0.2").unwrap()));
        assert!(!zero_zero.matches(SemverVersion::parse("0.0.3").unwrap()));

        let gte = SemverReq::parse(">=1.0.0").unwrap();
        assert!(gte.matches(SemverVersion::parse("2.0.0").unwrap()));
        assert!(!gte.matches(SemverVersion::parse("0.9.9").unwrap()));
    }

    #[test]
    fn mvs_returns_none_when_no_tag_satisfies_constraints() {
        let tags = vec!["v0.1.0".to_string(), "v0.1.1".to_string()];
        let constraints = vec![SemverReq::parse("^0.1.2").unwrap()];
        assert_eq!(select_mvs_tag(&constraints, &tags), None);
    }

    #[test]
    fn mvs_graph_unifies_compatible_diamond_and_splits_incompatible_buckets() {
        let tags = BTreeMap::from([
            (
                "mid_a".to_string(),
                vec!["v0.1.0".to_string(), "v0.1.1".to_string()],
            ),
            ("mid_b".to_string(), vec!["v0.1.0".to_string()]),
            (
                "leaf".to_string(),
                vec![
                    "v0.1.0".to_string(),
                    "v0.1.2".to_string(),
                    "v0.1.5".to_string(),
                    "v0.2.0".to_string(),
                    "v1.0.0".to_string(),
                    "v2.0.0".to_string(),
                ],
            ),
        ]);

        let resolved = resolve_mvs_graph(&["root".to_string()], &tags, |node, _| match node {
            "root" => vec![
                MvsGraphEdge {
                    repo_id: "mid_a".to_string(),
                    requirement: SemverReq::parse("^0.1.0").unwrap(),
                },
                MvsGraphEdge {
                    repo_id: "mid_b".to_string(),
                    requirement: SemverReq::parse("^0.1.0").unwrap(),
                },
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse("^0.2.0").unwrap(),
                },
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse("^2.0.0").unwrap(),
                },
            ],
            "mid_a" => vec![MvsGraphEdge {
                repo_id: "leaf".to_string(),
                requirement: SemverReq::parse("^0.1.0").unwrap(),
            }],
            "mid_b" => vec![
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse("^0.1.2").unwrap(),
                },
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse("^1.0.0").unwrap(),
                },
            ],
            _ => Vec::new(),
        })
        .expect("MVS graph should resolve cleanly");

        let b01 = SemverCompatBucket::ZeroMinor(1);
        let b02 = SemverCompatBucket::ZeroMinor(2);
        let b1 = SemverCompatBucket::Major(1);
        let b2 = SemverCompatBucket::Major(2);
        assert_eq!(resolved[&("leaf".to_string(), b01)].0, "v0.1.2");
        assert_eq!(resolved[&("leaf".to_string(), b02)].0, "v0.2.0");
        assert_eq!(resolved[&("leaf".to_string(), b1)].0, "v1.0.0");
        assert_eq!(resolved[&("leaf".to_string(), b2)].0, "v2.0.0");
    }

    #[test]
    fn mvs_graph_rejects_dependency_cycles() {
        let tags = BTreeMap::from([
            ("a".to_string(), vec!["v0.1.0".to_string()]),
            ("b".to_string(), vec!["v0.1.0".to_string()]),
        ]);
        let error = resolve_mvs_graph(&["root".to_string()], &tags, |node, _| match node {
            "root" => vec![MvsGraphEdge {
                repo_id: "a".to_string(),
                requirement: SemverReq::parse("^0.1.0").unwrap(),
            }],
            "a" => vec![MvsGraphEdge {
                repo_id: "b".to_string(),
                requirement: SemverReq::parse("^0.1.0").unwrap(),
            }],
            "b" => vec![MvsGraphEdge {
                repo_id: "a".to_string(),
                requirement: SemverReq::parse("^0.1.0").unwrap(),
            }],
            _ => Vec::new(),
        })
        .expect_err("cycles must be rejected");
        assert_eq!(error.kind(), crate::PackageErrorKind::ImportCycle);
        assert!(error.message().contains("a -> b -> a"));
    }

    #[test]
    fn semver_rejects_leading_zeroes_and_mvs_folds_gte_into_compatible_buckets() {
        assert_eq!(SemverVersion::parse("v01.2.3"), None);
        assert_eq!(SemverVersion::parse("0.01.0"), None);
        assert_eq!(SemverVersion::parse("0.1.00"), None);

        let tags = BTreeMap::from([(
            "leaf".to_string(),
            vec![
                "v0.1.0".to_string(),
                "v0.2.0".to_string(),
                "v2.0.0".to_string(),
                "v2.1.0".to_string(),
            ],
        )]);

        let gte_and_caret = resolve_mvs_graph(&["root".to_string()], &tags, |node, _| match node {
            "root" => vec![
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse(">=0.1.0").unwrap(),
                },
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse("^0.2.0").unwrap(),
                },
            ],
            _ => Vec::new(),
        })
        .expect(">=0.1.0 + ^0.2.0 should unify cleanly");
        assert_eq!(gte_and_caret.len(), 1);
        assert_eq!(
            gte_and_caret[&("leaf".to_string(), SemverCompatBucket::ZeroMinor(2))].0,
            "v0.2.0"
        );

        let gte_major = resolve_mvs_graph(&["root".to_string()], &tags, |node, _| match node {
            "root" => vec![
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse(">=1.0.0").unwrap(),
                },
                MvsGraphEdge {
                    repo_id: "leaf".to_string(),
                    requirement: SemverReq::parse("^2.1.0").unwrap(),
                },
            ],
            _ => Vec::new(),
        })
        .expect(">=1.0.0 + ^2.1.0 should unify cleanly");
        assert_eq!(gte_major.len(), 1);
        assert_eq!(
            gte_major[&("leaf".to_string(), SemverCompatBucket::Major(2))].0,
            "v2.1.0"
        );
    }

    #[test]
    fn mvs_graph_allows_multi_version_self_dependency_across_major_buckets() {
        let tags = BTreeMap::from([(
            "foo".to_string(),
            vec!["v1.0.0".to_string(), "v2.0.0".to_string()],
        )]);
        let resolved = resolve_mvs_graph(&["root".to_string()], &tags, |node, ver| {
            match (node, ver) {
                ("root", None) => vec![MvsGraphEdge {
                    repo_id: "foo".to_string(),
                    requirement: SemverReq::parse("^2.0.0").unwrap(),
                }],
                (
                    "foo",
                    Some(SemverVersion {
                        major: 2,
                        minor: 0,
                        patch: 0,
                    }),
                ) => vec![MvsGraphEdge {
                    repo_id: "foo".to_string(),
                    requirement: SemverReq::parse("^1.0.0").unwrap(),
                }],
                _ => Vec::new(),
            }
        })
        .expect("foo@v2 -> foo@v1 should not be treated as a cycle");
        assert_eq!(resolved.len(), 2);
    }
}
