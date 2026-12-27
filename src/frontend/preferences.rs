//! File selections restored by the SDL frontend on its next launch.

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::modem::ModemMode;

/// Persist host paths and the modem protocol selection.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Selections {
    pub(super) boot_rom: Option<PathBuf>,
    pub(super) character_rom: Option<PathBuf>,
    pub(super) winchester: Option<PathBuf>,
    #[serde(skip_serializing_if = "ModemMode::is_off")]
    pub(super) modem: ModemMode,
}

pub(super) struct Preferences {
    pub(super) selections: Selections,
    path: Option<PathBuf>,
    warnings: Vec<String>,
}

impl Preferences {
    /// A missing file is normal on first launch. Report other errors and let
    /// the user make new selections in the window.
    pub(super) fn load(path: PathBuf, notices: &mut Vec<String>) -> Self {
        let selections = match File::open(&path) {
            Ok(file) => serde_json::from_reader(BufReader::new(file)).map_err(io::Error::from),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Selections::default()),
            Err(error) => Err(error),
        }
        .unwrap_or_else(|error| {
            notices.push(format!("Could not read {}: {error}", path.display()));
            Selections::default()
        });
        Self {
            selections,
            path: Some(path),
            warnings: Vec::new(),
        }
    }

    /// Start with session-only settings when SDL cannot open a preference directory.
    pub(super) fn without_storage(
        error: impl std::fmt::Display,
        notices: &mut Vec<String>,
    ) -> Self {
        notices.push(format!(
            "Settings are available for this session only. Could not open the settings directory: {error}"
        ));
        Self {
            selections: Selections::default(),
            path: None,
            warnings: Vec::new(),
        }
    }

    /// Keep the live selection even if the atomic settings write fails.
    pub(super) fn update(&mut self, change: impl FnOnce(&mut Selections)) {
        change(&mut self.selections);
        if let Some(path) = &self.path
            && let Err(error) = self.write(path)
        {
            self.warnings.push(format!(
                "Selection is active for this session. Could not save {}: {error}",
                path.display()
            ));
        }
    }

    pub(super) fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.warnings)
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        let directory = path
            .parent()
            .expect("settings file in preference directory");
        let mut temporary = NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut temporary, &self.selections)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_settings_directory_allows_session_selections() {
        let mut notices = Vec::new();
        let mut preferences = Preferences::without_storage("permission denied", &mut notices);
        assert!(notices[0].contains("permission denied"));
        preferences.update(|saved| saved.modem = ModemMode::Telnet);
        assert!(preferences.selections.modem == ModemMode::Telnet);
        assert!(preferences.take_warnings().is_empty());
    }
}
