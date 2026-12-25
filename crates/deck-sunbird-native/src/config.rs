//! The settings, as the page in Discord sends them. They are also kept in a file, because the
//! early entry point runs long before any JavaScript.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub voices: bool,
    pub microphone: bool,
    pub streams: bool,
    pub cameras: bool,
    /// PulseAudio name of the microphone; empty for the default one.
    pub microphone_source: String,
    /// Have Discord decode video into memory even while rizzy-deck is not connected.
    pub keep_video_ready: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            voices: true,
            microphone: true,
            streams: true,
            cameras: true,
            microphone_source: String::new(),
            keep_video_ready: false,
        }
    }
}

impl Config {
    fn path(home: &Path) -> PathBuf {
        home.join("rizzy-deck").join("config.json")
    }

    /// The defaults if there is none or it is damaged.
    pub fn load(home: &Path) -> Self {
        let json = fs::read(Self::path(home)).unwrap_or_default();
        serde_json::from_slice(&json).unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let path = Self::path(home);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("json.new");
        fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        fs::rename(new, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_and_defaults() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(Config::load(home.path()), Config::default());
        let config = Config {
            cameras: false,
            microphone_source: "mic".into(),
            ..Config::default()
        };
        config.save(home.path()).unwrap();
        assert_eq!(Config::load(home.path()), config);
        fs::write(Config::path(home.path()), "{").unwrap();
        assert_eq!(Config::load(home.path()), Config::default());
    }
}
