use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const APP_ID: &str = "tinaflow";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XdgPaths {
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    cache_home: PathBuf,
}

impl XdgPaths {
    pub fn from_env() -> io::Result<Self> {
        let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        Self::from_base_dirs(
            home,
            env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            env::var_os("XDG_DATA_HOME").map(PathBuf::from),
            env::var_os("XDG_STATE_HOME").map(PathBuf::from),
            env::var_os("XDG_CACHE_HOME").map(PathBuf::from),
        )
    }

    pub fn from_base_dirs(
        home: impl AsRef<Path>,
        config_home: Option<PathBuf>,
        data_home: Option<PathBuf>,
        state_home: Option<PathBuf>,
        cache_home: Option<PathBuf>,
    ) -> io::Result<Self> {
        let home = home.as_ref();
        Ok(Self {
            config_home: base_dir(config_home, home, ".config")?,
            data_home: base_dir(data_home, home, ".local/share")?,
            state_home: base_dir(state_home, home, ".local/state")?,
            cache_home: base_dir(cache_home, home, ".cache")?,
        })
    }

    pub fn config_dir(&self) -> PathBuf {
        self.config_home.join(APP_ID)
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data_home.join(APP_ID)
    }

    pub fn state_dir(&self) -> PathBuf {
        self.state_home.join(APP_ID)
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.cache_home.join(APP_ID)
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir().join("config.toml")
    }

    pub fn history_file(&self) -> PathBuf {
        self.state_dir().join("history.json")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state_dir().join("logs")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.data_dir().join("models")
    }

    pub fn temp_audio_dir(&self) -> PathBuf {
        self.cache_dir().join("audio")
    }

    pub fn autostart_file(&self) -> PathBuf {
        self.autostart_dir().join("tinaflow.desktop")
    }

    pub(crate) fn autostart_dir(&self) -> PathBuf {
        self.config_home.join("autostart")
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        for dir in [
            self.config_dir(),
            self.logs_dir(),
            self.models_dir(),
            self.temp_audio_dir(),
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

fn base_dir(override_dir: Option<PathBuf>, home: &Path, fallback: &str) -> io::Result<PathBuf> {
    if let Some(dir) = override_dir.filter(|dir| dir.is_absolute()) {
        Ok(dir)
    } else if home.is_absolute() {
        Ok(home.join(fallback))
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "HOME must be an absolute path when an XDG directory is not set",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_xdg_defaults() {
        let paths = XdgPaths::from_base_dirs("/home/test", None, None, None, None).unwrap();
        assert_eq!(
            paths.config_file(),
            Path::new("/home/test/.config/tinaflow/config.toml")
        );
        assert_eq!(
            paths.history_file(),
            Path::new("/home/test/.local/state/tinaflow/history.json")
        );
        assert_eq!(
            paths.logs_dir(),
            Path::new("/home/test/.local/state/tinaflow/logs")
        );
        assert_eq!(
            paths.models_dir(),
            Path::new("/home/test/.local/share/tinaflow/models")
        );
        assert_eq!(
            paths.temp_audio_dir(),
            Path::new("/home/test/.cache/tinaflow/audio")
        );
        assert_eq!(
            paths.autostart_file(),
            Path::new("/home/test/.config/autostart/tinaflow.desktop")
        );
    }

    #[test]
    fn uses_absolute_overrides_without_home() {
        let paths = XdgPaths::from_base_dirs(
            "",
            Some("/custom/config".into()),
            Some("/custom/data".into()),
            Some("/custom/state".into()),
            Some("/custom/cache".into()),
        )
        .unwrap();
        assert_eq!(paths.config_dir(), Path::new("/custom/config/tinaflow"));
        assert_eq!(paths.data_dir(), Path::new("/custom/data/tinaflow"));
        assert_eq!(paths.state_dir(), Path::new("/custom/state/tinaflow"));
        assert_eq!(paths.cache_dir(), Path::new("/custom/cache/tinaflow"));
    }

    #[test]
    fn ignores_empty_and_relative_overrides() {
        let paths = XdgPaths::from_base_dirs(
            "/home/test",
            Some("config".into()),
            Some("".into()),
            Some("state".into()),
            Some("".into()),
        )
        .unwrap();
        assert_eq!(
            paths,
            XdgPaths::from_base_dirs("/home/test", None, None, None, None).unwrap()
        );
        assert!(XdgPaths::from_base_dirs("relative", None, None, None, None).is_err());
    }

    #[test]
    fn creates_required_directories() {
        let temp = tempfile::tempdir().unwrap();
        let paths = XdgPaths::from_base_dirs(temp.path(), None, None, None, None).unwrap();
        paths.ensure_dirs().unwrap();
        paths.ensure_dirs().unwrap();
        assert!(paths.config_dir().is_dir());
        assert!(paths.state_dir().is_dir());
        assert!(paths.logs_dir().is_dir());
        assert!(paths.models_dir().is_dir());
        assert!(paths.temp_audio_dir().is_dir());
    }
}
