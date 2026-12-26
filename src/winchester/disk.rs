//! Raw sector media for the stock Kaypro 10 Winchester geometry.

use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;

pub(super) const CYLINDERS: u16 = 306;
const HEADS: u8 = 4;
pub(super) const SECTORS: u8 = 17;
pub(super) const SECTOR_BYTES: usize = 512;
const TOTAL_SECTORS: usize = CYLINDERS as usize * HEADS as usize * SECTORS as usize;

/// Byte length of a raw, 306-cylinder Kaypro 10 Winchester image.
pub const IMAGE_BYTES: usize = TOTAL_SECTORS * SECTOR_BYTES;

/// A raw 10 MB Winchester image in cylinder, head, then sector-ID order.
///
/// Guest writes and bad-block marks modify the mounted copy in memory.
pub struct WinchesterDisk {
    bytes: Box<[u8]>,
    bad_blocks: Vec<bool>,
}

impl WinchesterDisk {
    /// Load an exact-size raw image without opening the source for writing.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let mut bytes = Vec::with_capacity(IMAGE_BYTES);
        File::open(path)
            .and_then(|file| file.take((IMAGE_BYTES + 1) as u64).read_to_end(&mut bytes))
            .and_then(|_| Self::from_bytes(bytes))
            .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
    }

    /// Mount a raw image whose sectors are initially all marked good.
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() != IMAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected a {IMAGE_BYTES}-byte raw Kaypro 10 Winchester image"),
            ));
        }
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            bad_blocks: vec![false; TOTAL_SECTORS],
        })
    }

    /// Borrow the current payloads in raw image order, including guest writes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Convert the stock drive's zero-based CHS address into a raw sector index.
    pub(super) fn sector_index(cylinder: u16, head: u8, sector: u8) -> Option<usize> {
        (cylinder < CYLINDERS && head < HEADS && sector < SECTORS).then(|| {
            (usize::from(cylinder) * usize::from(HEADS) + usize::from(head)) * usize::from(SECTORS)
                + usize::from(sector)
        })
    }

    fn sector_range(index: usize) -> Range<usize> {
        index * SECTOR_BYTES..(index + 1) * SECTOR_BYTES
    }

    pub(super) fn sector(&self, index: usize) -> &[u8] {
        &self.bytes[Self::sector_range(index)]
    }

    pub(super) fn write_sector(&mut self, index: usize, buffer: &[u8; SECTOR_BYTES]) {
        self.bytes[Self::sector_range(index)].copy_from_slice(buffer);
    }

    pub(super) fn bad_block(&self, index: usize) -> bool {
        self.bad_blocks[index]
    }

    /// Format one stock track after validating the full table of two-byte IDs.
    ///
    /// The raw image keeps payloads in sector-ID order, so the descriptor
    /// order does not affect their storage location.
    pub(super) fn format_track(&mut self, first: usize, buffer: &[u8; SECTOR_BYTES]) -> bool {
        let count = usize::from(SECTORS);
        let mut marks = [None; SECTORS as usize];
        for &[flag, id] in buffer[..2 * count].as_chunks::<2>().0 {
            let Some(mark) = marks.get_mut(usize::from(id)) else {
                return false;
            };
            if mark.is_some() || !matches!(flag, 0 | 0x80) {
                return false;
            }
            *mark = Some(flag == 0x80);
        }
        // There are exactly 17 unique IDs in 0–16, so every slot is assigned.
        for (offset, bad) in marks.into_iter().flatten().enumerate() {
            let index = first + offset;
            self.bytes[Self::sector_range(index)].fill(0);
            self.bad_blocks[index] = bad;
        }
        true
    }
}
