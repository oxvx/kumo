//! What the last check for a new version found, and the version the user skipped:
//! `~/.kumo/update.json`.

use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::env::Env;
use crate::fs::{self, atomic, root};
use crate::update::{Newer, Version};

/// Seconds from one check to the next.
const CHECK_INTERVAL: u64 = 24 * 60 * 60;

/// Held while a thread of this kumo changes the file.
static CHANGING: Mutex<()> = Mutex::new(());

/// The contents of the file.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    /// When the last check ended, in seconds since the Unix epoch.
    pub last_checked: Option<u64>,
    /// The latest release of the last check that found one, even when it is below an earlier one.
    pub latest: Option<Version>,
    /// The last version the user chose not to be asked about.
    pub skipped: Option<Version>,
}

impl Record {
    /// Reads the file. One that is missing or cannot be read gives an empty record.
    pub fn load(env: &Env) -> Self {
        fs::read_optional(&env.paths().update)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Whether the last check is [`CHECK_INTERVAL`] old, or later than `now`.
    pub(super) fn is_due(&self, now: SystemTime) -> bool {
        self.last_checked
            .and_then(|then| seconds(now).checked_sub(then))
            .is_none_or(|age| age >= CHECK_INTERVAL)
    }

    pub(super) fn newer(&self, current: Version) -> Option<Newer> {
        let version = self.latest.filter(|&latest| latest > current)?;
        let asked_from = self.skipped.map_or(current, |skipped| skipped.max(current));
        Some(Newer {
            version,
            ask: version.major_minor() > asked_from.major_minor(),
        })
    }
}

/// Records a check that ended now, which found `latest` unless it failed.
pub(super) fn checked(env: &Env, latest: Option<Version>) -> Result<()> {
    change(env, |record| {
        record.last_checked = Some(seconds(env.now()));
        record.latest = latest.or(record.latest);
    })
}

/// Stops asking about `version` until one with a higher major or minor number is out.
pub fn skip(env: &Env, version: Version) -> Result<()> {
    change(env, |record| record.skipped = Some(version))
}

/// Changes the file, creating `~/.kumo` when it is missing. Nothing is written when `~/.kumo` is
/// not a folder of kumo ([`root::is_set_up`]).
fn change(env: &Env, change: impl FnOnce(&mut Record)) -> Result<()> {
    let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    let paths = env.paths();
    root::create(&paths)?;
    let mut record = Record::load(env);
    change(&mut record);
    let mut text = serde_json::to_string_pretty(&record).expect("integers and strings serialize");
    text.push('\n');
    atomic::write_private_following_links(&paths.update, text.as_bytes(), &paths.tmp)
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn version(text: &str) -> Version {
        text.parse().unwrap()
    }

    #[test]
    fn a_check_is_due_after_a_day_or_when_the_last_one_is_in_the_future() {
        let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let due = |last_checked| {
            Record {
                last_checked,
                ..Record::default()
            }
            .is_due(now)
        };
        assert!(due(None));
        assert!(due(Some(1_700_000_000 - CHECK_INTERVAL)));
        assert!(!due(Some(1_700_000_001 - CHECK_INTERVAL)));
        assert!(!due(Some(1_700_000_000)));
        assert!(due(Some(1_700_000_001)));
    }

    #[test]
    fn only_a_higher_major_or_minor_is_asked_about() {
        let newer = |latest: &str, skipped: Option<&str>| {
            let record = Record {
                last_checked: None,
                latest: Some(version(latest)),
                skipped: skipped.map(version),
            };
            record
                .newer(version("1.2.2612280"))
                .map(|newer| (newer.version == version(latest), newer.ask))
        };
        assert_eq!(newer("1.2.2612280", None), None);
        assert_eq!(newer("1.1.2701010", None), None);
        assert_eq!(newer("1.2.2612281", None), Some((true, false)));
        assert_eq!(newer("1.3.2701010", None), Some((true, true)));
        assert_eq!(newer("2.0.2701010", None), Some((true, true)));
        assert_eq!(
            newer("1.3.2701010", Some("1.3.2701010")),
            Some((true, false))
        );
        assert_eq!(
            newer("1.3.2701020", Some("1.3.2701010")),
            Some((true, false))
        );
        assert_eq!(
            newer("1.4.2701020", Some("1.3.2701010")),
            Some((true, true))
        );
        assert_eq!(
            newer("1.3.2701020", Some("1.1.2601010")),
            Some((true, true))
        );
        assert_eq!(Record::default().newer(version("1.2.3")), None);
    }
}
