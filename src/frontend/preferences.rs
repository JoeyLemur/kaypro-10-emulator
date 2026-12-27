//! File selections restored by the SDL frontend on its next launch.

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;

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
    path: PathBuf,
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
        Self { selections, path }
    }

    /// Atomically replace the settings file before adopting a new selection.
    pub(super) fn update(&mut self, change: impl FnOnce(&mut Selections)) -> io::Result<()> {
        let mut selections = self.selections.clone();
        change(&mut selections);
        self.write(&selections).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("Could not save {}: {error}", self.path.display()),
            )
        })?;
        self.selections = selections;
        Ok(())
    }

    fn write(&self, selections: &Selections) -> io::Result<()> {
        let directory = self
            .path
            .parent()
            .expect("settings file in preference directory");
        let mut temporary = NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut temporary, selections)?;
        temporary.write_all(b"\n")?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.path)?;
        Ok(())
    }
}
