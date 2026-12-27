//! Creation and safe publication of disk image files.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use tempfile::NamedTempFile;

use kaypro_10_emulator::{floppy, winchester};

/// Raw media layouts supported by the Kaypro 10 drives.
#[derive(Clone, Copy)]
pub(crate) enum BlankImage {
    Floppy,
    Winchester,
}

impl BlankImage {
    /// Create stock sector geometry with the CP/M empty directory fill byte.
    pub(crate) fn create(self, path: &Path) -> io::Result<()> {
        let bytes = match self {
            Self::Floppy => {
                if path.extension().is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("imd") || extension.eq_ignore_ascii_case("td0")
                }) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Choose a raw floppy image filename such as blank.img",
                    ));
                }
                floppy::IMAGE_BYTES
            }
            Self::Winchester => winchester::IMAGE_BYTES,
        };

        // CP/M uses E5 for unused directory records on both media types.
        let block = [0xe5; 8192];
        write_new_image(path, |file| {
            for _ in 0..bytes / block.len() {
                file.write_all(&block)?;
            }
            file.write_all(&block[..bytes % block.len()])
        })
    }
}

/// Export a Winchester image and its sector metadata to a new file.
pub(crate) fn export_winchester(
    path: &Path,
    disk: Option<&winchester::WinchesterDisk>,
) -> io::Result<()> {
    let disk = disk.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "No Winchester image to export")
    })?;
    write_new_image(path, |file| disk.write_image(file))
}

/// Publish a complete image under a new name without touching existing files.
pub(crate) fn write_new_image(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let directory = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let write_image = || -> io::Result<()> {
        let mut temporary = NamedTempFile::new_in(directory)?;
        write(temporary.as_file_mut())?;
        temporary.as_file().sync_all()?;
        temporary.persist_noclobber(path)?;
        Ok(())
    };
    write_image().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not save {}: {error}", path.display()),
        )
    })
}
