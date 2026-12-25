//! The tray's saved settings, kept per user in `%LOCALAPPDATA%\HowlPC\settings.json`.

use crate::jobs::JobLimits;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::{
    env, fs,
    io::{self, Write},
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

/// Read the file as UTF-8 settings directly first (ignoring a byte order mark some
/// editors write), then as a JSON value when that fails, so a repeated top-level key
/// keeps the other fields. Only a JSON object at the top level is settings.
fn parse_settings(bytes: &[u8]) -> Option<Settings> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_start().starts_with('{')
        && let Ok(settings) = serde_json::from_str(text)
    {
        return Some(settings);
    }
    let value: Value = serde_json::from_str(text).ok()?;
    if !value.is_object() {
        return None;
    }
    serde_json::from_value(value).ok()
}

/// The one fixed name beside the settings file where a damaged one is kept before
/// its first save over.
fn damaged_copy_path(path: &Path) -> PathBuf {
    let mut copy = path.as_os_str().to_os_string();
    copy.push(".damaged");
    PathBuf::from(copy)
}

/// Keep the damaged settings at `copy` only if that name is free, so an older copy
/// is never replaced and a link of that name is never written through. The bytes go
/// to a private file beside `copy` and take that name only once complete.
fn keep_damaged_copy(copy: &Path, existing: &[u8]) -> io::Result<()> {
    keep_damaged_copy_with(copy, existing, |file, existing| file.write_all(existing))
}

fn keep_damaged_copy_with(
    copy: &Path,
    existing: &[u8],
    write: impl FnOnce(&mut fs::File, &[u8]) -> io::Result<()>,
) -> io::Result<()> {
    let (private, mut file) = create_private_copy(copy)?;
    let written = write(&mut file, existing);
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&private);
        return Err(copy_error(error));
    }
    let published = match fs::hard_link(&private, copy) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            Err(older_copy_in_the_way(copy, error))
        }
        Err(error) => Err(copy_error(error)),
    };
    let _ = fs::remove_file(&private);
    published
}

/// A new private file beside `copy` that only this call created, so a failed write
/// never leaves a partial file at the damaged copy's name.
fn create_private_copy(copy: &Path) -> io::Result<(PathBuf, fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let mut private = copy.as_os_str().to_os_string();
        private.push(format!(
            ".partial-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let private = PathBuf::from(private);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&private)
        {
            Ok(file) => return Ok((private, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(copy_error(error)),
        }
    }
}

fn older_copy_in_the_way(copy: &Path, error: io::Error) -> io::Error {
    let name = copy
        .file_name()
        .unwrap_or(copy.as_os_str())
        .to_string_lossy();
    io::Error::new(
        error.kind(),
        format!(
            "An older damaged copy named {name} is in the way, so the settings were left unchanged; move it to let Howl save again."
        ),
    )
}

fn copy_error(error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!(
            "Could not keep a copy of the damaged settings file, so it was left unchanged: {error}"
        ),
    )
}

impl Settings {
    /// The saved settings, or the defaults on a fresh install or an unreadable file.
    pub fn load() -> Self {
        Self::path().map_or_else(Self::default, |path| Self::load_at(&path))
    }

    pub fn load_at(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| parse_settings(&bytes))
            .unwrap_or_default()
    }

    /// Saves the settings, returning a plain error for the caller to show when the
    /// previous file could not be read or its damaged copy could not be kept.
    pub fn save(&self) -> io::Result<()> {
        Self::path().map_or(Ok(()), |path| self.save_at(&path))
    }

    pub fn save_at(&self, path: &Path) -> io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::read(path) {
            Ok(existing) => {
                if parse_settings(&existing).is_none() {
                    keep_damaged_copy(&damaged_copy_path(path), &existing)?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!(
                        "Could not read the settings file before saving, so it was left unchanged: {error}"
                    ),
                ));
            }
        }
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

    /// A folder under the temp folder holding a real `settings.json`, so a kept copy
    /// has the same name beside it as the tray's own file.
    fn settings_folder() -> PathBuf {
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = env::temp_dir().join(format!(
            "howl-settings-folder-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn folder_names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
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

    #[test]
    fn a_valid_file_with_a_byte_order_mark_loads_normally() {
        let folder = settings_folder();
        let path = folder.join("settings.json");
        fs::write(
            &path,
            format!(
                "\u{feff}{}",
                r#"{"hands_free":true,"job_limits":{"steps":17,"minutes":19}}"#
            ),
        )
        .unwrap();
        let mut settings = Settings::load_at(&path);
        assert_eq!(
            settings,
            Settings {
                hands_free: true,
                job_limits: JobLimits {
                    steps: 17,
                    minutes: 19,
                },
            }
        );
        // A toggle save keeps the limits and does not treat a valid file as damaged.
        settings.hands_free = false;
        settings.save_at(&path).unwrap();
        let reloaded = Settings::load_at(&path);
        assert!(!reloaded.hands_free);
        assert_eq!(
            reloaded.job_limits,
            JobLimits {
                steps: 17,
                minutes: 19,
            }
        );
        assert!(!folder.join("settings.json.damaged").exists());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_repeated_key_keeps_the_other_settings() {
        for (input, hands_free) in [
            (
                r#"{"hands_free":true,"hands_free":false,"job_limits":{"steps":17,"minutes":19}}"#,
                false,
            ),
            (
                r#"{"hands_free":false,"hands_free":true,"job_limits":{"steps":17,"minutes":19}}"#,
                true,
            ),
        ] {
            let folder = settings_folder();
            let path = folder.join("settings.json");
            fs::write(&path, input).unwrap();
            let mut settings = Settings::load_at(&path);
            assert_eq!(
                settings.hands_free, hands_free,
                "{input}: the last value is kept"
            );
            assert_eq!(
                settings.job_limits,
                JobLimits {
                    steps: 17,
                    minutes: 19,
                },
                "{input}: the other settings are kept"
            );
            settings.hands_free = !hands_free;
            settings.save_at(&path).unwrap();
            let reloaded = Settings::load_at(&path);
            assert_eq!(reloaded.hands_free, !hands_free, "{input}: toggle saved");
            assert_eq!(
                reloaded.job_limits,
                JobLimits {
                    steps: 17,
                    minutes: 19,
                },
                "{input}: limits survive the save"
            );
            assert!(!folder.join("settings.json.damaged").exists());
            fs::remove_dir_all(&folder).unwrap();
        }
    }

    #[test]
    fn an_unused_value_keeps_the_job_limits_howl_reads() {
        let input = r#"{"job_limits":{"steps":2,"minutes":3},"extra":1e400}"#;
        for (label, text) in [
            ("plain", input.to_string()),
            ("byte order mark", format!("\u{feff}{input}")),
        ] {
            let path = scratch();
            fs::write(&path, text).unwrap();
            let loaded = Settings::load_at(&path);
            assert_eq!(
                loaded.job_limits,
                JobLimits {
                    steps: 2,
                    minutes: 3,
                },
                "{label}: the limits Howl reads are kept"
            );
            fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn a_non_object_top_level_is_damaged() {
        for (label, input) in [
            ("array", "[true]".to_string()),
            ("array with byte order mark", "\u{feff}[true]".to_string()),
            (
                "array of settings",
                r#"[true,{"steps":2,"minutes":3}]"#.to_string(),
            ),
        ] {
            let folder = settings_folder();
            let path = folder.join("settings.json");
            let copy = folder.join("settings.json.damaged");
            fs::write(&path, &input).unwrap();
            assert_eq!(
                Settings::load_at(&path),
                Settings::default(),
                "{label}: only an object is settings"
            );
            let mut settings = Settings::load_at(&path);
            settings.hands_free = true;
            settings.save_at(&path).unwrap();
            assert_eq!(
                fs::read_to_string(&copy).unwrap(),
                input,
                "{label}: the damaged file is kept"
            );
            assert_eq!(
                Settings::load_at(&path),
                Settings {
                    hands_free: true,
                    ..Settings::default()
                },
                "{label}: the save is as usual"
            );
            fs::remove_dir_all(&folder).unwrap();
        }
    }

    #[test]
    fn an_older_damaged_copy_is_left_in_the_way() {
        let folder = settings_folder();
        let path = folder.join("settings.json");
        let copy = folder.join("settings.json.damaged");
        fs::write(&path, "not json").unwrap();
        fs::write(&copy, "older copy").unwrap();
        let mut settings = Settings::load_at(&path);
        settings.hands_free = true;
        let error = settings.save_at(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error}");
        assert_eq!(
            error.to_string(),
            "An older damaged copy named settings.json.damaged is in the way, so the settings were left unchanged; move it to let Howl save again."
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "not json",
            "the original stays"
        );
        assert_eq!(
            fs::read_to_string(&copy).unwrap(),
            "older copy",
            "the older copy stays"
        );
        assert_eq!(
            folder_names(&folder),
            ["settings.json", "settings.json.damaged"],
            "no private copy is left behind"
        );
        // Moving the older copy lets the next save keep the damaged settings.
        fs::remove_file(&copy).unwrap();
        settings.save_at(&path).unwrap();
        assert_eq!(fs::read_to_string(&copy).unwrap(), "not json");
        assert_eq!(Settings::load_at(&path), settings);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_link_at_the_damaged_copy_name_is_not_written_through() {
        let folder = settings_folder();
        let path = folder.join("settings.json");
        let copy = folder.join("settings.json.damaged");
        let target = folder.join("elsewhere.txt");
        fs::write(&path, "not json").unwrap();
        fs::write(&target, "keep me").unwrap();
        fs::hard_link(&target, &copy).unwrap();
        let mut settings = Settings::load_at(&path);
        settings.hands_free = true;
        let error = settings.save_at(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error}");
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "keep me",
            "the link target is not written"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "not json");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "keep me");
        assert_eq!(
            folder_names(&folder),
            ["elsewhere.txt", "settings.json", "settings.json.damaged"],
            "no private copy is left behind"
        );
        fs::remove_dir_all(&folder).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_at_the_damaged_copy_name_is_not_followed() {
        use std::os::unix::fs::symlink;
        let folder = settings_folder();
        let path = folder.join("settings.json");
        let copy = folder.join("settings.json.damaged");
        let target = folder.join("elsewhere.txt");
        fs::write(&path, "not json").unwrap();
        symlink(&target, &copy).unwrap();
        let mut settings = Settings::load_at(&path);
        settings.hands_free = true;
        let error = settings.save_at(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{error}");
        assert!(!target.exists(), "the link target is not created");
        assert!(
            fs::symlink_metadata(&copy)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link stays"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "not json");
        assert_eq!(
            folder_names(&folder),
            ["settings.json", "settings.json.damaged"],
            "no private copy is left behind"
        );
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_failed_copy_write_leaves_another_file_that_takes_the_final_name() {
        let folder = settings_folder();
        let path = folder.join("settings.json");
        let copy = folder.join("settings.json.damaged");
        fs::write(&path, "not json").unwrap();
        let error = keep_damaged_copy_with(&copy, b"not json", |file, existing| {
            file.write_all(&existing[..4])?;
            fs::write(&copy, "another program's file")?;
            Err(io::Error::other("disk full"))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            error.to_string(),
            "Could not keep a copy of the damaged settings file, so it was left unchanged: disk full"
        );
        assert_eq!(
            fs::read_to_string(&copy).unwrap(),
            "another program's file",
            "the file another program put there stays"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "not json");
        assert_eq!(
            folder_names(&folder),
            ["settings.json", "settings.json.damaged"],
            "no private copy is left behind"
        );
        // The failed copy does not block the next save from keeping one.
        fs::remove_file(&copy).unwrap();
        let mut settings = Settings::load_at(&path);
        settings.hands_free = true;
        settings.save_at(&path).unwrap();
        assert_eq!(fs::read_to_string(&copy).unwrap(), "not json");
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_damaged_file_is_copied_once_before_its_first_save() {
        let cases: &[&[u8]] = &[
            br#"{"hands_free":1e400,"job_limits":{"steps":2,"minutes":3}}"#,
            br#"{"hands_free":true,"job_limits":{"steps":2,"minutes":3}"#,
            b"not json",
            b"\xff\xfe{\x00",
        ];
        for input in cases {
            let label = String::from_utf8_lossy(input);
            let folder = settings_folder();
            let path = folder.join("settings.json");
            let copy = folder.join("settings.json.damaged");
            fs::write(&path, input).unwrap();
            let mut settings = Settings::load_at(&path);
            assert_eq!(settings, Settings::default(), "{label}: runs on defaults");
            // The tray loads, toggles hands-free, and saves what it holds.
            settings.hands_free = true;
            settings.save_at(&path).unwrap();
            assert_eq!(
                fs::read(&copy).unwrap(),
                *input,
                "{label}: the damaged file is kept beside it"
            );
            assert_eq!(
                folder_names(&folder),
                ["settings.json", "settings.json.damaged"],
                "{label}: no private copy is left behind"
            );
            assert_eq!(
                Settings::load_at(&path),
                Settings {
                    hands_free: true,
                    ..Settings::default()
                },
                "{label}: the save is as usual"
            );
            // A later save is of a good file, so the kept copy stays as it was.
            settings.hands_free = false;
            settings.save_at(&path).unwrap();
            assert_eq!(fs::read(&copy).unwrap(), *input);
            assert!(!Settings::load_at(&path).hands_free);
            fs::remove_dir_all(&folder).unwrap();
        }
    }

    #[test]
    fn a_file_that_cannot_be_read_fails_the_save_with_a_plain_message() {
        let folder = settings_folder();
        let path = folder.join("settings.json");
        // A directory at the settings path cannot be read or written as a file.
        fs::create_dir_all(&path).unwrap();
        let settings = Settings {
            hands_free: true,
            ..Settings::default()
        };
        let error = settings.save_at(&path).unwrap_err();
        assert_ne!(
            error.kind(),
            std::io::ErrorKind::Other,
            "the read error kind is kept: {error}"
        );
        assert!(
            error.to_string().contains("left unchanged"),
            "plain message, got: {error}"
        );
        assert!(path.is_dir(), "the original stays");
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_unreadable_file_never_turns_on_an_opt_in_setting() {
        for input in [
            r#"{"hands_free":true,"job_limits":{"steps":2,"minutes":3}"#,
            r#"{"hands_free":true} trailing"#,
            r#"{"hands_free":true,"job_limits":{"steps":1e400}}"#,
        ] {
            let folder = settings_folder();
            let path = folder.join("settings.json");
            fs::write(&path, input).unwrap();
            let loaded = Settings::load_at(&path);
            assert!(!loaded.hands_free, "{input}: hands-free stays off");
            assert_eq!(
                loaded.job_limits,
                JobLimits::default(),
                "{input}: the default limits are used"
            );
            fs::remove_dir_all(&folder).unwrap();
        }
    }

    #[test]
    fn a_failed_damaged_copy_fails_the_save_and_keeps_the_original() {
        let folder = settings_folder();
        let path = folder.join("settings.json");
        let copy = folder.join("settings.json.damaged");
        fs::write(&path, "not json").unwrap();
        // A directory at the copy's fixed name cannot be written as a file.
        fs::create_dir_all(&copy).unwrap();
        let mut settings = Settings::load_at(&path);
        settings.hands_free = true;
        let error = settings.save_at(&path).unwrap_err();
        assert_ne!(
            error.kind(),
            std::io::ErrorKind::Other,
            "the copy error kind is kept: {error}"
        );
        assert!(
            error.to_string().contains("left unchanged"),
            "plain message, got: {error}"
        );
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "not json",
            "the original stays"
        );
        assert_eq!(Settings::load_at(&path), Settings::default());
        fs::remove_dir_all(&folder).unwrap();
    }
}
