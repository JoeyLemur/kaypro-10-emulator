//! Sector media and persistent error metadata for the stock Winchester.

use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::Path;

pub(super) const CYLINDERS: u16 = 306;
const HEADS: u8 = 4;
pub(super) const SECTORS: u8 = 17;
pub(super) const SECTOR_BYTES: usize = 512;
pub(super) const ECC_BYTES: usize = 4;
const TOTAL_SECTORS: usize = CYLINDERS as usize * HEADS as usize * SECTORS as usize;
const IMAGE_HEADER: &[u8; 8] = b"K10HDD\0\x01";
const METADATA_BYTES: usize = 1 + ECC_BYTES;
const SAVED_IMAGE_BYTES: usize = IMAGE_HEADER.len() + IMAGE_BYTES + TOTAL_SECTORS * METADATA_BYTES;
const BAD_BLOCK: u8 = 0x01;
const EXPLICIT_ECC: u8 = 0x02;

/// Byte length of a raw, 306-cylinder Kaypro 10 Winchester image.
pub const IMAGE_BYTES: usize = TOTAL_SECTORS * SECTOR_BYTES;

/// A Winchester image in cylinder, head, then sector-ID order.
///
/// Guest writes modify the mounted copy. Save with `write_image` to retain
/// the bad-block marks and diagnostic ECC bytes alongside the payloads.
pub struct WinchesterDisk {
    bytes: Box<[u8]>,
    metadata: Vec<SectorMetadata>,
}

/// The ID's bad-block mark and optional host-written data check bytes.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct SectorMetadata {
    bad_block: bool,
    ecc: Option<[u8; ECC_BYTES]>,
}

impl WinchesterDisk {
    /// Load a raw image or a saved image with metadata. Open the source read-only.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        File::open(path)
            .and_then(Self::read_image)
            .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
    }

    /// Read the legacy fixed-size raw layout or the versioned saved layout.
    pub fn read_image(input: impl Read) -> io::Result<Self> {
        let mut bytes = Vec::with_capacity(IMAGE_BYTES);
        input
            .take((SAVED_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() == IMAGE_BYTES {
            return Self::from_bytes(bytes);
        }
        if bytes.len() != SAVED_IMAGE_BYTES || !bytes.starts_with(IMAGE_HEADER) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "expected a {IMAGE_BYTES}-byte raw Winchester image or a complete Kaypro saved image"
                ),
            ));
        }
        let metadata = bytes[IMAGE_HEADER.len() + IMAGE_BYTES..]
            .as_chunks::<METADATA_BYTES>()
            .0
            .iter()
            .map(|&[flags, a, b, c, d]| {
                let check_bytes = [a, b, c, d];
                let ecc = (flags & EXPLICIT_ECC != 0).then_some(check_bytes);
                if flags & !(BAD_BLOCK | EXPLICIT_ECC) != 0
                    || (ecc.is_none() && check_bytes != [0; ECC_BYTES])
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid Winchester sector metadata",
                    ));
                }
                Ok(SectorMetadata {
                    bad_block: flags & BAD_BLOCK != 0,
                    ecc,
                })
            })
            .collect::<io::Result<_>>()?;
        bytes.truncate(IMAGE_HEADER.len() + IMAGE_BYTES);
        bytes.drain(..IMAGE_HEADER.len());
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            metadata,
        })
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
            metadata: vec![SectorMetadata::default(); TOTAL_SECTORS],
        })
    }

    /// Export the mounted image, retaining sector metadata in the same file.
    /// Disks with default metadata use the legacy raw layout.
    pub fn write_image(&self, mut output: impl Write) -> io::Result<()> {
        if self
            .metadata
            .iter()
            .all(|entry| *entry == SectorMetadata::default())
        {
            return output.write_all(&self.bytes);
        }
        output.write_all(IMAGE_HEADER)?;
        output.write_all(&self.bytes)?;
        let mut table = Vec::with_capacity(TOTAL_SECTORS * METADATA_BYTES);
        for entry in &self.metadata {
            let flags = (u8::from(entry.bad_block) * BAD_BLOCK)
                | (u8::from(entry.ecc.is_some()) * EXPLICIT_ECC);
            table.push(flags);
            table.extend(entry.ecc.unwrap_or([0; ECC_BYTES]));
        }
        output.write_all(&table)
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

    /// A normal write regenerates the check bytes by clearing the override.
    pub(super) fn write_sector(
        &mut self,
        index: usize,
        buffer: &[u8; SECTOR_BYTES],
        ecc: Option<[u8; ECC_BYTES]>,
    ) {
        self.bytes[Self::sector_range(index)].copy_from_slice(buffer);
        self.metadata[index].ecc = ecc;
    }

    pub(super) fn bad_block(&self, index: usize) -> bool {
        self.metadata[index].bad_block
    }

    /// Only Write Long can install check bytes that disagree with the payload.
    pub(super) fn has_ecc_error(&self, index: usize) -> bool {
        self.metadata[index]
            .ecc
            .is_some_and(|ecc| ecc != sector_ecc(self.sector(index)))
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
            self.metadata[index] = SectorMetadata {
                bad_block: bad,
                ecc: None,
            };
        }
        true
    }
}

/// Compute the WD1014 data field remainder in disk byte order. Include the
/// sync and data address mark in the all-ones, MSB-first ECC calculation.
fn sector_ecc(payload: &[u8]) -> [u8; ECC_BYTES] {
    const POLYNOMIAL: u32 = 0x140a_0445;
    let mut remainder = u32::MAX;
    for byte in [0xa1, 0xf8].into_iter().chain(payload.iter().copied()) {
        remainder ^= u32::from(byte) << 24;
        for _ in 0..8 {
            let feedback = remainder >> 31;
            remainder = (remainder << 1) ^ (POLYNOMIAL * feedback);
        }
    }
    remainder.to_be_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_image_rejects_truncated_or_invalid_metadata() {
        let mut disk = WinchesterDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap();
        disk.write_sector(0, &[0; SECTOR_BYTES], Some([0; ECC_BYTES]));
        let mut saved = Vec::new();
        disk.write_image(&mut saved).unwrap();
        assert!(
            WinchesterDisk::read_image(saved.as_slice())
                .unwrap()
                .has_ecc_error(0)
        );
        for truncated in [&saved[..SAVED_IMAGE_BYTES - 1], &saved[..IMAGE_BYTES + 1]] {
            let error = WinchesterDisk::read_image(truncated).err().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        saved[IMAGE_HEADER.len() + IMAGE_BYTES] = 0x80;
        let error = WinchesterDisk::read_image(saved.as_slice()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
