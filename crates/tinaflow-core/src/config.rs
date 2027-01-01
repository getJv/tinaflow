use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    pub confirm_stop_with_enter: bool,
    pub auto_copy_on_focus_failure: bool,
    pub history_limit: usize,
    pub stt: SttConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "Super+Shift+D".into(),
            confirm_stop_with_enter: true,
            auto_copy_on_focus_failure: true,
            history_limit: 200,
            stt: SttConfig::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SttConfig {
    pub engine: SttEngine,
    pub language: String,
    pub model_name: String,
}

impl Default for SttConfig {
    fn default() -> Self {
        Self {
            engine: SttEngine::TinyAsr,
            language: "auto".into(),
            model_name: "en-es-it-pt".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttEngine {
    TinyAsr,
    WhisperCpp,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("configuration file I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid TOML configuration: {0}")]
    Decode(#[from] toml::de::Error),
    #[error("could not encode TOML configuration: {0}")]
    Encode(#[from] toml::ser::Error),
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(contents) => Ok(toml::from_str(&contents)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), ConfigError> {
        fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_config_contract() {
        let config = Config::default();
        assert_eq!(config.hotkey, "Super+Shift+D");
        assert!(config.confirm_stop_with_enter);
        assert!(config.auto_copy_on_focus_failure);
        assert_eq!(config.history_limit, 200);
        assert_eq!(config.stt.engine, SttEngine::TinyAsr);
        assert_eq!(config.stt.language, "auto");
        assert_eq!(config.stt.model_name, "en-es-it-pt");
        assert!(toml::to_string(&config)
            .unwrap()
            .contains("engine = \"tiny_asr\""));
        assert_eq!(toml::from_str::<Config>("").unwrap(), config);
    }

    #[test]
    fn loads_missing_and_partial_configs_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        fs::write(
            &path,
            "history_limit = 12\n[stt]\nengine = \"whisper_cpp\"\n",
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        assert_eq!(config.history_limit, 12);
        assert_eq!(config.stt.engine, SttEngine::WhisperCpp);
        assert_eq!(config.stt.language, "auto");
        assert_eq!(config.hotkey, "Super+Shift+D");
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
    }

    #[test]
    fn rejects_invalid_toml_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "history_limit = 'unlimited'").unwrap();
        assert!(matches!(Config::load(&path), Err(ConfigError::Decode(_))));
    }
}
