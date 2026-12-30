//! Updates kumo itself from the latest release of its GitHub repository.

pub mod install;
pub mod record;
mod release;

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

pub use record::skip;

use crate::env::Env;
use crate::fs::root;
use crate::proc::Running;
use crate::update::record::Record;
use crate::{Error, Result};

/// The version of this build.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A version `<major>.<minor>.<yymmddc>`: the last number is the date of the release and its count
/// on that day, from 0.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version {
    major: u32,
    minor: u32,
    date: u32,
}

impl Version {
    /// The version of this build.
    pub fn current() -> Self {
        VERSION.parse().expect("Cargo.toml has a valid version")
    }

    /// The part whose change kumo asks about.
    fn major_minor(self) -> (u32, u32) {
        (self.major, self.minor)
    }
}

impl FromStr for Version {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let number = |part: &str| {
            let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            let leading_zero = part.len() > 1 && part.starts_with('0');
            (digits && !leading_zero)
                .then(|| part.parse().ok())
                .flatten()
        };
        let numbers: Option<Vec<u32>> = s.split('.').map(number).collect();
        match numbers.as_deref() {
            Some(&[major, minor, date]) => Ok(Self { major, minor, date }),
            _ => Err(Error::InvalidVersion(s.to_owned())),
        }
    }
}

impl TryFrom<String> for Version {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<Version> for String {
    fn from(version: Version) -> Self {
        version.to_string()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.date)
    }
}

/// A version above the running one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Newer {
    pub version: Version,
    /// Whether to ask about it: its major or minor number is above that of the running version and
    /// of the last version the user skipped.
    pub ask: bool,
}

/// The newer version the last check found, if any.
pub fn newer(env: &Env) -> Option<Newer> {
    Record::load(env).newer(Version::current())
}

/// Records the latest release when the last check is a day old. A check that fails is recorded too
/// and keeps the version found before; one that `running` stopped is not recorded. Checks nothing
/// when the result cannot be recorded because `~/.kumo` is not a folder of kumo.
pub fn check_if_due(env: &Env, running: &Running) {
    if root::is_set_up(&env.paths()).is_err() || !Record::load(env).is_due(env.now()) {
        return;
    }
    let latest = match release::latest(env, running) {
        Ok(release) => Some(release.version),
        Err(Error::Quitting) => return,
        Err(_) => None,
    };
    let _ = record::checked(env, latest);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_rules() {
        for ok in ["0.1.0", "0.1.2612280", "10.20.4294967295"] {
            assert_eq!(ok.parse::<Version>().unwrap().to_string(), ok);
        }
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.03",
            "1.2.",
            ".1.2",
            "1..2",
            "v1.2.3",
            "1.2.3-rc1",
            "1.2.+3",
            "1.2. 3",
            "1.2.4294967296",
            "1.2.٣",
        ] {
            assert!(
                matches!(bad.parse::<Version>(), Err(Error::InvalidVersion(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn versions_compare_as_numbers() {
        let ascending = ["0.1.0", "0.1.2612280", "0.1.2612281", "0.2.1", "0.10.0"];
        let versions = ascending.map(|v| v.parse::<Version>().unwrap());
        assert!(versions.is_sorted_by(|a, b| a < b));
        assert_eq!(Version::current().to_string(), VERSION);
    }
}
