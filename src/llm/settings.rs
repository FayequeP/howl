use super::{
    catalog::{ModelSpec, default_model, enabled_by_default},
    error::LocalModelError,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Whether the user turned the local model on, and which model. Without a
/// saved choice the default applies: on with Qwen3.5-4B on PCs with 8 GB of
/// memory or more, off with Ministral-3-3B below.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalSettings {
    pub enabled: bool,
    /// The [`ModelSpec::name`] of a model Howl knows.
    pub model: String,
}

impl LocalSettings {
    /// The default for a PC with `total_memory` bytes; off when unknown.
    pub fn default_for(total_memory: Option<u64>) -> Self {
        let total = total_memory.unwrap_or(0);
        Self {
            enabled: enabled_by_default(total),
            model: default_model(total).name.to_owned(),
        }
    }

    pub fn spec(&self) -> Option<&'static ModelSpec> {
        ModelSpec::by_name(&self.model)
    }

    /// The model the planner may use: the chosen one, when the local model is on.
    pub fn active(&self) -> Option<&'static ModelSpec> {
        if self.enabled { self.spec() } else { None }
    }
}

/// Where the choice is saved: %LOCALAPPDATA%\HowlPC\local-model.json by default.
#[derive(Clone, Debug)]
pub struct LocalSettingsFile {
    path: PathBuf,
}

impl LocalSettingsFile {
    pub fn default_location() -> Option<Self> {
        let root = std::env::var_os("LOCALAPPDATA")?;
        Some(Self::at(
            Path::new(&root).join("HowlPC").join("local-model.json"),
        ))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The saved choice, or `None` when nothing was saved yet. A file that
    /// cannot be read or names no model Howl knows is an error.
    pub fn load(&self) -> Result<Option<LocalSettings>, LocalModelError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(LocalModelError::Disk(error.to_string())),
        };
        let settings: LocalSettings = serde_json::from_str(&text).map_err(|_| {
            LocalModelError::Disk("the local model setting could not be read".into())
        })?;
        if settings.spec().is_none() {
            return Err(LocalModelError::Disk(format!(
                "the saved local model {} is not one Howl knows",
                settings.model
            )));
        }
        Ok(Some(settings))
    }

    /// The saved choice, else the default for this PC; an unreadable file
    /// counts as off.
    pub fn load_or_default(&self, total_memory: Option<u64>) -> LocalSettings {
        match self.load() {
            Ok(Some(settings)) => settings,
            Ok(None) => LocalSettings::default_for(total_memory),
            Err(_) => LocalSettings {
                enabled: false,
                ..LocalSettings::default_for(total_memory)
            },
        }
    }

    /// Replaces the saved choice in one rename.
    pub fn save(&self, settings: &LocalSettings) -> Result<(), LocalModelError> {
        if settings.spec().is_none() {
            return Err(LocalModelError::Disk(format!(
                "{} is not one of Howl's local models",
                settings.model
            )));
        }
        let text = serde_json::to_string_pretty(settings)
            .map_err(|error| LocalModelError::Disk(error.to_string()))?;
        let write = || -> io::Result<()> {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            let temp = self.path.with_extension("json.tmp");
            fs::write(&temp, text.as_bytes())?;
            fs::rename(&temp, &self.path)
        };
        write().map_err(|error| LocalModelError::Disk(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::catalog::{GIB, MINISTRAL_3_3B, QWEN3_5_2B, QWEN3_5_4B};

    fn temp_file(name: &str) -> LocalSettingsFile {
        let dir = std::env::temp_dir().join(format!(
            "howlpc-local-settings-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        LocalSettingsFile::at(dir.join("local-model.json"))
    }

    #[test]
    fn the_default_is_on_at_8_gb_and_off_below() {
        let big = LocalSettings::default_for(Some(16 * GIB));
        assert!(big.enabled);
        assert_eq!(big.active(), Some(&QWEN3_5_4B));
        let small = LocalSettings::default_for(Some(4 * GIB));
        assert!(!small.enabled);
        assert_eq!(small.spec(), Some(&MINISTRAL_3_3B));
        assert_eq!(small.active(), None);
        assert!(!LocalSettings::default_for(None).enabled);
    }

    #[test]
    fn a_saved_choice_replaces_the_default_and_survives_a_reload() {
        let file = temp_file("saved");
        assert_eq!(file.load(), Ok(None));
        assert_eq!(
            file.load_or_default(Some(4 * GIB)),
            LocalSettings::default_for(Some(4 * GIB))
        );
        let chosen = LocalSettings {
            enabled: true,
            model: QWEN3_5_2B.name.into(),
        };
        file.save(&chosen).unwrap();
        assert_eq!(file.load(), Ok(Some(chosen.clone())));
        assert_eq!(
            file.load_or_default(Some(4 * GIB)).active(),
            Some(&QWEN3_5_2B)
        );

        let off = LocalSettings {
            enabled: false,
            ..chosen
        };
        file.save(&off).unwrap();
        assert_eq!(file.load_or_default(Some(16 * GIB)).active(), None);
    }

    #[test]
    fn an_unknown_or_damaged_file_counts_as_off() {
        let file = temp_file("damaged");
        assert!(
            file.save(&LocalSettings {
                enabled: true,
                model: "Llama-70B".into()
            })
            .is_err()
        );
        fs::create_dir_all(file.path.parent().unwrap()).unwrap();
        fs::write(&file.path, "{\"enabled\":true,\"model\":\"Llama-70B\"}").unwrap();
        assert!(file.load().is_err());
        assert!(!file.load_or_default(Some(16 * GIB)).enabled);
        fs::write(&file.path, "not json").unwrap();
        assert!(!file.load_or_default(Some(16 * GIB)).enabled);
    }
}
