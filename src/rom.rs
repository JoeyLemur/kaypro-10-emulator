//! Load external EPROM images for the Kaypro 10 81-180 mainboard.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Size in bytes of each 2732 EPROM on this mainboard.
pub const ROM_SIZE: usize = 4096;

/// The monitor and character-generator images installed for a run.
pub struct RomImages {
    pub(crate) monitor: [u8; ROM_SIZE],
    pub(crate) character: [u8; ROM_SIZE],
}

impl RomImages {
    /// Construct the two EPROM images from fixed-size byte arrays.
    #[must_use]
    pub fn new(monitor: [u8; ROM_SIZE], character: [u8; ROM_SIZE]) -> Self {
        Self { monitor, character }
    }

    /// Load the two EPROMs from raw binary files supplied at runtime.
    ///
    /// Both files must contain exactly 4096 bytes. Errors identify the ROM
    /// and its path.
    pub fn load(monitor: impl AsRef<Path>, character: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self::new(
            read_image("boot", monitor.as_ref())?,
            read_image("character", character.as_ref())?,
        ))
    }
}

/// Bound reads to the socket size plus one byte so oversized files fail early.
fn read_image(kind: &str, path: &Path) -> io::Result<[u8; ROM_SIZE]> {
    let with_path = |error: io::Error| {
        io::Error::new(
            error.kind(),
            format!("{kind} ROM '{}': {error}", path.display()),
        )
    };
    let mut data = Vec::with_capacity(ROM_SIZE + 1);
    File::open(path)
        .map_err(with_path)?
        .take((ROM_SIZE + 1) as u64)
        .read_to_end(&mut data)
        .map_err(with_path)?;

    data.try_into().map_err(|_: Vec<u8>| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{kind} ROM '{}' must contain exactly {ROM_SIZE} bytes",
                path.display()
            ),
        )
    })
}
