//! Game version identity and the range algebra modules use to declare support.
//!
//! Minecraft: Bedrock Edition ships a four-component file version such as
//! `1.21.50.07`. The first three components identify the release everybody
//! speaks about ("1.21.50"); the fourth is a hotfix that almost never moves an
//! offset. [`Version`] keeps all four, while [`Version::release`] drops the
//! hotfix so profiles and log lines stay readable.

use core::fmt;
use core::num::ParseIntError;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

/// A four-component Bedrock build identifier, ordered oldest to newest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    hotfix: u16,
}

impl Version {
    /// Builds a version from its four components.
    pub const fn new(major: u16, minor: u16, patch: u16, hotfix: u16) -> Self {
        Self { major, minor, patch, hotfix }
    }

    /// Builds a version whose hotfix component is zero.
    pub const fn release(major: u16, minor: u16, patch: u16) -> Self {
        Self::new(major, minor, patch, 0)
    }

    pub const fn major(self) -> u16 {
        self.major
    }

    pub const fn minor(self) -> u16 {
        self.minor
    }

    pub const fn patch(self) -> u16 {
        self.patch
    }

    pub const fn hotfix(self) -> u16 {
        self.hotfix
    }

    /// This build with the hotfix component cleared.
    ///
    /// Two builds that share a release are expected to share a symbol profile;
    /// this is the key profiles are stored under.
    #[must_use]
    pub const fn to_release(self) -> Self {
        Self::release(self.major, self.minor, self.patch)
    }

    /// Renders the release triple, e.g. `1.21.50`.
    pub fn release_string(self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}.{}", self.major, self.minor, self.patch, self.hotfix)
    }
}

/// Why a version string could not be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseVersionError {
    /// Fewer than three or more than four dot-separated components.
    ComponentCount(usize),
    /// A component was not a non-negative integer that fits in a `u16`.
    Component(ParseIntError),
}

impl fmt::Display for ParseVersionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ComponentCount(count) => {
                write!(formatter, "expected 3 or 4 version components, got {count}")
            }
            Self::Component(error) => write!(formatter, "malformed version component: {error}"),
        }
    }
}

impl std::error::Error for ParseVersionError {}

impl From<ParseIntError> for ParseVersionError {
    fn from(error: ParseIntError) -> Self {
        Self::Component(error)
    }
}

impl FromStr for Version {
    type Err = ParseVersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut components = [0_u16; 4];
        let mut count = 0_usize;

        for component in text.trim().split('.') {
            if count == components.len() {
                return Err(ParseVersionError::ComponentCount(count + 1));
            }
            components[count] = component.trim().parse::<u16>()?;
            count += 1;
        }

        if count < 3 {
            return Err(ParseVersionError::ComponentCount(count));
        }

        Ok(Self::new(components[0], components[1], components[2], components[3]))
    }
}

impl<'de> Deserialize<'de> for Version {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// One endpoint of a [`VersionRange`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// The range includes this version.
    Inclusive(Version),
    /// The range stops just short of this version.
    Exclusive(Version),
    /// The range extends forever in this direction.
    Open,
}

impl Bound {
    fn admits_as_lower(self, version: Version) -> bool {
        match self {
            Self::Inclusive(limit) => version >= limit,
            Self::Exclusive(limit) => version > limit,
            Self::Open => true,
        }
    }

    fn admits_as_upper(self, version: Version) -> bool {
        match self {
            Self::Inclusive(limit) => version <= limit,
            Self::Exclusive(limit) => version < limit,
            Self::Open => true,
        }
    }
}

/// A contiguous span of versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionRange {
    lower: Bound,
    upper: Bound,
}

impl VersionRange {
    pub const fn new(lower: Bound, upper: Bound) -> Self {
        Self { lower, upper }
    }

    /// Every version, past and future.
    pub const fn unbounded() -> Self {
        Self::new(Bound::Open, Bound::Open)
    }

    /// `version` and everything after it.
    pub const fn from(version: Version) -> Self {
        Self::new(Bound::Inclusive(version), Bound::Open)
    }

    /// Everything up to and including `version`.
    pub const fn up_to(version: Version) -> Self {
        Self::new(Bound::Open, Bound::Inclusive(version))
    }

    /// `lower ..= upper`.
    pub const fn inclusive(lower: Version, upper: Version) -> Self {
        Self::new(Bound::Inclusive(lower), Bound::Inclusive(upper))
    }

    /// Exactly one release, hotfixes included.
    pub const fn exactly(release: Version) -> Self {
        Self::new(
            Bound::Inclusive(release.to_release()),
            Bound::Exclusive(Version::release(release.major, release.minor, release.patch + 1)),
        )
    }

    pub fn contains(self, version: Version) -> bool {
        self.lower.admits_as_lower(version) && self.upper.admits_as_upper(version)
    }
}

impl fmt::Display for VersionRange {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.lower {
            Bound::Inclusive(version) => write!(formatter, ">={version}")?,
            Bound::Exclusive(version) => write!(formatter, ">{version}")?,
            Bound::Open => write!(formatter, "*")?,
        }
        match self.upper {
            Bound::Inclusive(version) => write!(formatter, ", <={version}"),
            Bound::Exclusive(version) => write!(formatter, ", <{version}"),
            Bound::Open => Ok(()),
        }
    }
}

/// The set of versions a module or hook declares itself compatible with.
///
/// A requirement is a union of ranges, so a module can support `1.21.50` and
/// everything from `1.21.70` onwards while sitting out the builds in between.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum VersionRequirement {
    /// No constraint; the module runs wherever the client runs.
    #[default]
    Any,
    /// The module runs on any version covered by one of these ranges.
    OneOf(Vec<VersionRange>),
}

impl VersionRequirement {
    pub const fn any() -> Self {
        Self::Any
    }

    /// `version` and everything after it.
    pub fn at_least(version: Version) -> Self {
        Self::OneOf(vec![VersionRange::from(version)])
    }

    /// Everything up to and including `version`.
    pub fn at_most(version: Version) -> Self {
        Self::OneOf(vec![VersionRange::up_to(version)])
    }

    /// `lower ..= upper`.
    pub fn between(lower: Version, upper: Version) -> Self {
        Self::OneOf(vec![VersionRange::inclusive(lower, upper)])
    }

    /// Exactly one release, hotfixes included.
    pub fn only(release: Version) -> Self {
        Self::OneOf(vec![VersionRange::exactly(release)])
    }

    /// Widens the requirement with another range.
    #[must_use]
    pub fn or(self, range: VersionRange) -> Self {
        match self {
            Self::Any => Self::Any,
            Self::OneOf(mut ranges) => {
                ranges.push(range);
                Self::OneOf(ranges)
            }
        }
    }

    pub fn matches(&self, version: Version) -> bool {
        match self {
            Self::Any => true,
            Self::OneOf(ranges) => ranges.iter().any(|range| range.contains(version)),
        }
    }
}

impl fmt::Display for VersionRequirement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => formatter.write_str("any"),
            Self::OneOf(ranges) => {
                for (index, range) in ranges.iter().enumerate() {
                    if index > 0 {
                        formatter.write_str(" | ")?;
                    }
                    write!(formatter, "{range}")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1_21_50: Version = Version::release(1, 21, 50);
    const V1_21_60: Version = Version::release(1, 21, 60);

    #[test]
    fn parses_three_and_four_component_strings() {
        assert_eq!("1.21.50".parse::<Version>().unwrap(), V1_21_50);
        assert_eq!("1.21.50.7".parse::<Version>().unwrap(), Version::new(1, 21, 50, 7));
    }

    #[test]
    fn rejects_malformed_strings() {
        assert!("1.21".parse::<Version>().is_err());
        assert!("1.21.50.7.3".parse::<Version>().is_err());
        assert!("1.21.beta".parse::<Version>().is_err());
    }

    #[test]
    fn orders_by_component_significance() {
        assert!(V1_21_50 < V1_21_60);
        assert!(Version::new(1, 21, 50, 7) > V1_21_50);
        assert!(Version::release(1, 22, 0) > V1_21_60);
    }

    #[test]
    fn release_drops_the_hotfix() {
        assert_eq!(Version::new(1, 21, 50, 7).to_release(), V1_21_50);
        assert_eq!(V1_21_50.release_string(), "1.21.50");
    }

    #[test]
    fn exact_range_covers_hotfixes_only() {
        let range = VersionRange::exactly(V1_21_50);
        assert!(range.contains(Version::new(1, 21, 50, 7)));
        assert!(!range.contains(V1_21_60));
        assert!(!range.contains(Version::release(1, 21, 49)));
    }

    #[test]
    fn requirement_unions_ranges() {
        let requirement = VersionRequirement::only(V1_21_50)
            .or(VersionRange::from(Version::release(1, 21, 70)));

        assert!(requirement.matches(Version::new(1, 21, 50, 7)));
        assert!(!requirement.matches(V1_21_60));
        assert!(requirement.matches(Version::release(1, 22, 0)));
    }

    #[test]
    fn any_requirement_matches_everything() {
        assert!(VersionRequirement::any().matches(V1_21_60));
        assert!(VersionRequirement::any().or(VersionRange::up_to(V1_21_50)).matches(V1_21_60));
    }
}
