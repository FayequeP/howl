//! The tray's saved settings, kept per user in `%LOCALAPPDATA%\HowlPC\settings.json`.

use crate::jobs::JobLimits;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

/// What the tray remembers between runs. A missing field reads as its default, so a
/// file written by an older Howl still loads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The hands-free microphone is available to a tap of the shortcut.
    #[serde(deserialize_with = "hands_free_from_file")]
    pub hands_free: bool,
    /// How many steps and minutes a Howl Jr job may take before it stops on its own.
    #[serde(deserialize_with = "job_limits_from_file")]
    pub job_limits: JobLimits,
}

/// Read hands-free from the file: only a JSON `true` turns it on, and any other
/// value leaves it off instead of throwing away the other settings.
fn hands_free_from_file<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?
        .as_bool()
        .unwrap_or_default())
}

/// Read the job limits one limit at a time: a value of the wrong type leaves only
/// that limit at its default, so one typo in the file never throws the rest away.
fn job_limits_from_file<'de, D>(deserializer: D) -> Result<JobLimits, D::Error>
where
    D: Deserializer<'de>,
{
    let file = Value::deserialize(deserializer)?;
    let defaults = JobLimits::default();
    Ok(JobLimits {
        steps: limit_from_file(file.get("steps"), defaults.steps),
        minutes: limit_from_file(file.get("minutes"), defaults.minutes),
    })
}

/// One job limit from the file: a whole number is kept, a negative one reads as the
/// floor the existing clamp brings to 1 (never "no limit"), and anything else, such as
/// a string, a fraction, null or an object, is `default`.
fn limit_from_file(value: Option<&Value>, default: u32) -> u32 {
    match value.and_then(Value::as_i64) {
        Some(number) if number < 0 => 1,
        Some(number) => u32::try_from(number).unwrap_or(u32::MAX),
        None => default,
    }
}

impl Settings {
    /// The saved settings, or the defaults on a fresh install or an unreadable file.
    pub fn load() -> Self {
        Self::path().map_or_else(Self::default, |path| Self::load_at(&path))
    }

    pub fn load_at(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Saves the settings. A failure keeps the previous file and leaves the setting in
    /// force for this run, which is not worth interrupting the user over.
    pub fn save(&self) {
        if let Some(path) = Self::path() {
            let _ = self.save_at(&path);
        }
    }

    pub fn save_at(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(path, text)
    }

    pub fn path() -> Option<PathBuf> {
        env::var_os("LOCALAPPDATA").map(|root| {
            PathBuf::from(root)
                .join(howlpc::migrate::DATA_DIR)
                .join("settings.json")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    /// A path under the temp folder that no test shares.
    fn scratch() -> PathBuf {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        env::temp_dir().join(format!(
            "howl-settings-{}-{unique}.json",
            std::process::id()
        ))
    }

    #[test]
    fn hands_free_mic_is_off_on_a_fresh_install() {
        let fresh = scratch();
        assert_eq!(Settings::load_at(&fresh), Settings::default());
        assert!(!Settings::load_at(&fresh).hands_free);
    }

    #[test]
    fn hands_free_mic_is_remembered() {
        let path = scratch();
        let settings = Settings {
            hands_free: true,
            ..Settings::default()
        };
        settings.save_at(&path).unwrap();
        assert_eq!(Settings::load_at(&path), settings);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn job_limits_have_defaults_and_are_remembered_and_brought_into_range() {
        let older = scratch();
        fs::write(&older, r#"{"hands_free":true}"#).unwrap();
        assert_eq!(Settings::load_at(&older).job_limits, JobLimits::default());
        fs::remove_file(&older).unwrap();

        let cases: &[(&str, JobLimits, JobLimits)] = &[
            (
                "saved limits",
                JobLimits {
                    steps: 12,
                    minutes: 3,
                },
                JobLimits {
                    steps: 12,
                    minutes: 3,
                },
            ),
            (
                "zero never lifts a limit",
                JobLimits {
                    steps: 0,
                    minutes: 0,
                },
                JobLimits {
                    steps: 1,
                    minutes: 1,
                },
            ),
            (
                "too high",
                JobLimits {
                    steps: u32::MAX,
                    minutes: u32::MAX,
                },
                JobLimits {
                    steps: 200,
                    minutes: 120,
                },
            ),
        ];
        for (case, saved, used) in cases {
            let path = scratch();
            let settings = Settings {
                job_limits: *saved,
                ..Settings::default()
            };
            settings.save_at(&path).unwrap();
            let loaded = Settings::load_at(&path);
            assert_eq!(loaded.job_limits, *saved, "{case}: kept as written");
            assert_eq!(loaded.job_limits.bounded(), *used, "{case}");
            fs::remove_file(&path).unwrap();
        }
        let partial = scratch();
        fs::write(&partial, r#"{"job_limits":{"steps":5}}"#).unwrap();
        assert_eq!(
            Settings::load_at(&partial).job_limits,
            JobLimits {
                steps: 5,
                minutes: JobLimits::default().minutes
            }
        );
        fs::remove_file(&partial).unwrap();
    }

    #[test]
    fn a_mistyped_job_limit_keeps_the_other_settings_and_uses_the_default_limits() {
        let defaults = JobLimits::default();
        // A bad value for one limit, with a good value for the other: hands-free and
        // the good limit stay. A whole number below the range reads as the floor the
        // clamp brings to 1, never as "no limit"; any other type is its default.
        let cases: &[(&str, u32, u32)] = &[
            (r#"{"steps":-5,"minutes":7}"#, 1, 7),
            (r#"{"steps":"50","minutes":7}"#, defaults.steps, 7),
            (r#"{"steps":50.0,"minutes":7}"#, defaults.steps, 7),
            (r#"{"steps":null,"minutes":7}"#, defaults.steps, 7),
            (r#"{"steps":{"n":1},"minutes":7}"#, defaults.steps, 7),
            (r#"{"steps":12,"minutes":0.5}"#, 12, defaults.minutes),
        ];
        for (bad, steps, minutes) in cases {
            let path = scratch();
            fs::write(
                &path,
                format!(r#"{{"hands_free":true,"job_limits":{bad}}}"#),
            )
            .unwrap();
            let loaded = Settings::load_at(&path);
            assert!(loaded.hands_free, "{bad}: hands-free is kept");
            assert_eq!(loaded.job_limits.steps, *steps, "{bad}: steps");
            assert_eq!(loaded.job_limits.minutes, *minutes, "{bad}: minutes");
            fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn a_mistyped_job_limit_is_not_saved_over_the_users_other_settings() {
        let path = scratch();
        fs::write(
            &path,
            r#"{"hands_free":true,"job_limits":{"steps":"30","minutes":4}}"#,
        )
        .unwrap();
        // The tray loads, toggles hands-free, and saves what it holds.
        let mut settings = Settings::load_at(&path);
        settings.hands_free = !settings.hands_free;
        settings.save_at(&path).unwrap();
        let reloaded = Settings::load_at(&path);
        assert!(!reloaded.hands_free, "the toggle is saved");
        assert_eq!(
            reloaded.job_limits.minutes, 4,
            "the good limit survives the save"
        );
        assert_eq!(
            reloaded.job_limits.steps,
            JobLimits::default().steps,
            "the bad one reads as its default"
        );
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_mistyped_hands_free_keeps_the_job_limits_when_it_is_toggled() {
        for bad in ["\"typo\"", "\"true\"", "1", "null", "{}", "[]"] {
            let path = scratch();
            fs::write(
                &path,
                format!(r#"{{"hands_free":{bad},"job_limits":{{"steps":17,"minutes":19}}}}"#),
            )
            .unwrap();
            let mut settings = Settings::load_at(&path);
            assert!(!settings.hands_free, "{bad}: only true turns hands-free on");
            assert_eq!(
                settings.job_limits,
                JobLimits {
                    steps: 17,
                    minutes: 19,
                },
                "{bad}: limits are kept"
            );
            // The tray loads, turns hands-free on, and saves what it holds.
            settings.hands_free = true;
            settings.save_at(&path).unwrap();
            let reloaded = Settings::load_at(&path);
            assert!(reloaded.hands_free, "{bad}: the toggle is saved");
            assert_eq!(
                reloaded.job_limits,
                JobLimits {
                    steps: 17,
                    minutes: 19,
                },
                "{bad}: limits are not reset"
            );
            fs::remove_file(&path).unwrap();
        }

        // The file's key order does not matter, and a good limit beside a bad
        // hands_free still reads as written.
        let combined = scratch();
        fs::write(
            &combined,
            r#"{"job_limits":{"steps":-5,"minutes":19},"hands_free":"typo"}"#,
        )
        .unwrap();
        let loaded = Settings::load_at(&combined);
        assert!(!loaded.hands_free);
        assert_eq!(
            loaded.job_limits,
            JobLimits {
                steps: 1,
                minutes: 19,
            }
        );
        fs::remove_file(&combined).unwrap();

        let good = scratch();
        fs::write(
            &good,
            r#"{"job_limits":{"steps":17,"minutes":19},"hands_free":true}"#,
        )
        .unwrap();
        assert_eq!(
            Settings::load_at(&good),
            Settings {
                hands_free: true,
                job_limits: JobLimits {
                    steps: 17,
                    minutes: 19,
                },
            }
        );
        fs::remove_file(&good).unwrap();
    }

    #[test]
    fn an_unreadable_file_reads_as_the_defaults() {
        let path = scratch();
        fs::write(&path, "not json").unwrap();
        assert_eq!(Settings::load_at(&path), Settings::default());
        fs::remove_file(&path).unwrap();
    }
}
