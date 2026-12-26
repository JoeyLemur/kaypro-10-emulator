//! Load the external monitor and character EPROMs for the Kaypro 10.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Size of the character EPROM and the original 2732 monitor EPROM.
pub const ROM_SIZE: usize = 4096;
/// Size of the Universal board's 2764 monitor EPROM.
pub const UNIVERSAL_ROM_SIZE: usize = 8192;

/// The monitor and character-generator images installed for a run.
pub struct RomImages {
    pub(crate) monitor: Box<[u8]>,
    pub(crate) character: [u8; ROM_SIZE],
}

impl RomImages {
    /// Construct the two EPROM images from fixed-size byte arrays.
    #[must_use]
    pub fn new(monitor: [u8; ROM_SIZE], character: [u8; ROM_SIZE]) -> Self {
        Self {
            monitor: Box::new(monitor),
            character,
        }
    }

    /// Construct a Universal monitor image and a 4 KiB character image.
    #[must_use]
    pub fn universal(monitor: [u8; UNIVERSAL_ROM_SIZE], character: [u8; ROM_SIZE]) -> Self {
        Self {
            monitor: Box::new(monitor),
            character,
        }
    }

    /// Load the two EPROMs from raw binary files supplied at runtime.
    ///
    /// The monitor is 4096 or 8192 bytes. The character ROM is 4096 bytes.
    pub fn load(monitor: impl AsRef<Path>, character: impl AsRef<Path>) -> io::Result<Self> {
        let monitor_path = monitor.as_ref();
        let character_path = character.as_ref();
        let monitor = read_image("boot", monitor_path, UNIVERSAL_ROM_SIZE)?;
        if !matches!(monitor.len(), ROM_SIZE | UNIVERSAL_ROM_SIZE) {
            return Err(invalid_size("boot", monitor_path, "4096 or 8192"));
        }
        let character = read_image("character", character_path, ROM_SIZE)?
            .try_into()
            .map_err(|_| invalid_size("character", character_path, "4096"))?;
        Ok(Self {
            monitor: monitor.into_boxed_slice(),
            character,
        })
    }
}

/// Bound reads to the socket size plus one byte so oversized files fail early.
fn read_image(kind: &str, path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let with_path = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("{kind} ROM '{}': {error}", path.display()),
        )
    };
    let mut data = Vec::with_capacity(limit + 1);
    File::open(path)
        .map_err(with_path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut data)
        .map_err(with_path)?;

    Ok(data)
}

fn invalid_size(kind: &str, path: &Path, sizes: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{kind} ROM '{}' must contain {sizes} bytes", path.display()),
    )
}
