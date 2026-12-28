//! File selections restored by the SDL frontend on its next launch.

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::modem::ModemMode;

const LEGACY_ORGANIZATION: &str = "Kayproemu";

/// Persist host paths and peripheral selections.
#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Selections {
    pub(super) boot_rom: Option<PathBuf>,
    pub(super) character_rom: Option<PathBuf>,
    pub(super) winchester: Option<PathBuf>,
    pub(super) keyclick: bool,
    #[serde(skip_serializing_if = "ModemMode::is_off")]
    pub(super) modem: ModemMode,
}

impl Default for Selections {
    fn default() -> Self {
        Self {
            boot_rom: None,
            character_rom: None,
            winchester: None,
            keyclick: true,
            modem: ModemMode::default(),
        }
    }
}

pub(super) struct Preferences {
    pub(super) selections: Selections,
    path: Option<PathBuf>,
    warnings: Vec<String>,
}

impl Preferences {
    /// Load saved selections. Use the previous project's directory as a fallback
    /// until the user saves their first change under the new name.
    pub(super) fn load(path: PathBuf, notices: &mut Vec<String>) -> Self {
        let selections = Self::read(&path, notices)
            .or_else(|| {
                // SDL uses sibling organization directories for the two names.
                let directory = path.parent()?;
                let base = directory.parent()?.parent()?;
                let legacy = base.join(LEGACY_ORGANIZATION).join(directory.file_name()?);
                Self::read(&legacy.join("settings.json"), notices)
            })
            .unwrap_or_default();
        Self {
            selections,
            path: Some(path),
            warnings: Vec::new(),
        }
    }

    /// A missing file permits fallback. Report unreadable or invalid settings.
    fn read(path: &Path, notices: &mut Vec<String>) -> Option<Selections> {
        let result = match File::open(path) {
            Ok(file) => serde_json::from_reader(BufReader::new(file)).map_err(io::Error::from),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => Err(error),
        };
        Some(result.unwrap_or_else(|error| {
            notices.push(format!("Could not read {}: {error}", path.display()));
            Selections::default()
        }))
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
    fn previous_settings_load_until_new_settings_are_saved() {
        let root = tempfile::tempdir().unwrap();
        let legacy = root.path().join(LEGACY_ORGANIZATION).join("Kaypro 10");
        let current = root.path().join(env!("CARGO_PKG_NAME")).join("Kaypro 10");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::create_dir_all(&current).unwrap();
        let saved = Selections {
            boot_rom: Some(legacy.join("81-302.u42")),
            character_rom: Some(legacy.join("81-187.u31")),
            winchester: Some(legacy.join("CPM-2.2H.hd")),
            keyclick: true,
            modem: ModemMode::Telnet,
        };
        let mut legacy_settings = serde_json::to_value(&saved).unwrap();
        legacy_settings.as_object_mut().unwrap().remove("keyclick");
        let original = serde_json::to_vec(&legacy_settings).unwrap();
        std::fs::write(legacy.join("settings.json"), &original).unwrap();

        let mut notices = Vec::new();
        let mut preferences = Preferences::load(current.join("settings.json"), &mut notices);
        assert!(notices.is_empty());
        assert_eq!(preferences.selections.boot_rom, saved.boot_rom);
        assert_eq!(preferences.selections.character_rom, saved.character_rom);
        assert_eq!(preferences.selections.winchester, saved.winchester);
        assert!(preferences.selections.keyclick);
        assert!(preferences.selections.modem == ModemMode::Telnet);

        preferences.update(|selections| {
            selections.winchester = None;
            selections.keyclick = false;
        });
        assert!(preferences.take_warnings().is_empty());
        let reopened = Preferences::load(current.join("settings.json"), &mut notices);
        assert!(notices.is_empty());
        assert_eq!(reopened.selections.boot_rom, saved.boot_rom);
        assert_eq!(reopened.selections.winchester, None);
        assert!(!reopened.selections.keyclick);
        assert_eq!(
            std::fs::read(legacy.join("settings.json")).unwrap(),
            original
        );
    }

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
