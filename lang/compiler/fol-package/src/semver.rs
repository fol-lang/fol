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

impl std::fmt::Display for SemverReq {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sign = match self {
            Self::Caret(_) => "^",
            Self::Tilde(_) => "~",
            Self::Gte(_) => ">=",
            Self::Exact(_) => "=",
        };
        write!(f, "{sign}{}", self.min_version().render())
    }
}

#[cfg(test)]
mod tests {
    use super::{SemverCompatBucket, SemverReq, SemverVersion};

    fn version(raw: &str) -> SemverVersion {
        SemverVersion::parse(raw).unwrap()
    }

    fn req(raw: &str) -> SemverReq {
        SemverReq::parse(raw).unwrap()
    }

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
        assert_eq!(version("1.2.3").render(), "1.2.3");
        for raw in ["v0.1.2-rc1", "0.1", "abc", "v01.2.3", "0.01.0", "0.1.00"] {
            assert_eq!(SemverVersion::parse(raw), None, "{raw}");
        }
    }

    #[test]
    fn requirements_render_the_way_they_are_written() {
        for raw in ["^0.1.0", "~1.2.3", ">=1.0.0", "=2.0.0"] {
            assert_eq!(req(raw).to_string(), raw);
        }
        assert_eq!(req("1.5.0").to_string(), "=1.5.0");
        assert_eq!(req(" >= v1.5.0").to_string(), ">=1.5.0");
    }

    #[test]
    fn zero_versions_break_on_the_first_nonzero_part() {
        assert_eq!(
            req("^0.1.0").compat_bucket(),
            SemverCompatBucket::ZeroMinor(1)
        );
        assert_eq!(
            req("^0.0.2").compat_bucket(),
            SemverCompatBucket::ZeroZeroPatch(2)
        );
        assert_eq!(req("^2.3.0").compat_bucket(), SemverCompatBucket::Major(2));
        assert!(!req("^0.1.0").matches(version("0.2.0")));
        assert!(req("^0.1.0").matches(version("0.1.9")));
        assert!(!req("^0.0.2").matches(version("0.0.3")));
    }

    #[test]
    fn tilde_gte_and_exact_match_precisely() {
        assert!(req("~1.2.3").matches(version("1.2.9")));
        assert!(!req("~1.2.3").matches(version("1.3.0")));
        assert!(req(">=1.0.0").matches(version("2.0.0")));
        assert!(!req(">=1.0.0").matches(version("0.9.9")));
        assert!(!req("=1.0.0").matches(version("1.0.1")));
    }
}
