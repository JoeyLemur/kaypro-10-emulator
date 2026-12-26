//! Sector media and persistent error metadata for the stock Winchester.

use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::Path;

use super::ecc::ECC_BYTES;

pub(super) const CYLINDERS: u16 = 306;
const HEADS: u8 = 4;
pub(super) const SECTORS: u8 = 17;
pub(super) const SECTOR_BYTES: usize = 512;
const TRACKS: usize = CYLINDERS as usize * HEADS as usize;
const TRACK_BYTES: usize = SECTORS as usize * SECTOR_BYTES;
const MAX_TRACK_SECTORS: usize = 32;
const IMAGE_HEADER: &[u8; 8] = b"K10HDD\0\x01";
const MIXED_HEADER: &[u8; 8] = b"K10HDD\0\x02";
const METADATA_BYTES: usize = 1 + ECC_BYTES;
const SAVED_IMAGE_BYTES: usize =
    IMAGE_HEADER.len() + IMAGE_BYTES + TRACKS * SECTORS as usize * METADATA_BYTES;
const MIXED_TRACK_BYTES: usize = 1 + MAX_TRACK_SECTORS * METADATA_BYTES;
const MIXED_IMAGE_BYTES: usize = MIXED_HEADER.len() + IMAGE_BYTES + TRACKS * MIXED_TRACK_BYTES;
const BAD_BLOCK: u8 = 0x01;
const EXPLICIT_ECC: u8 = 0x02;

/// Byte length of a raw, 306-cylinder Kaypro 10 Winchester image.
pub const IMAGE_BYTES: usize = TRACKS * TRACK_BYTES;

/// The stock track layout and the layout used for formatter surface tests.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SectorSize {
    Narrow,
    #[default]
    Wide,
}

impl SectorSize {
    pub(super) fn bytes(self) -> usize {
        match self {
            Self::Narrow => 256,
            Self::Wide => SECTOR_BYTES,
        }
    }

    pub(super) fn sectors(self) -> u8 {
        match self {
            Self::Narrow => MAX_TRACK_SECTORS as u8,
            Self::Wide => SECTORS,
        }
    }
}

/// An address already checked against the mounted track's size and sector IDs.
#[derive(Clone, Copy)]
pub(super) struct SectorAddress {
    track: usize,
    id: usize,
    size: SectorSize,
}

impl SectorAddress {
    fn range(self) -> Range<usize> {
        let bytes = self.size.bytes();
        let start = self.track * TRACK_BYTES + self.id * bytes;
        start..start + bytes
    }
}

/// A Winchester image in cylinder, head, then sector-ID order.
///
/// Guest writes modify the mounted copy. Save with `write_image` to retain
/// the bad-block marks and diagnostic ECC bytes alongside the payloads.
pub struct WinchesterDisk {
    bytes: Box<[u8]>,
    tracks: Vec<TrackMetadata>,
    changed: bool,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct TrackMetadata {
    size: SectorSize,
    sectors: [SectorMetadata; MAX_TRACK_SECTORS],
}

/// The ID's bad-block mark and optional host-written data check bytes.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct SectorMetadata {
    bad_block: bool,
    ecc: Option<[u8; ECC_BYTES]>,
}

impl SectorMetadata {
    fn decode([flags, a, b, c, d]: [u8; METADATA_BYTES]) -> io::Result<Self> {
        let check_bytes = [a, b, c, d];
        let ecc = (flags & EXPLICIT_ECC != 0).then_some(check_bytes);
        if flags & !(BAD_BLOCK | EXPLICIT_ECC) != 0
            || (ecc.is_none() && check_bytes != [0; ECC_BYTES])
        {
            return Err(invalid_image("invalid Winchester sector metadata"));
        }
        Ok(Self {
            bad_block: flags & BAD_BLOCK != 0,
            ecc,
        })
    }

    fn encode(self, table: &mut Vec<u8>) {
        let flags =
            (u8::from(self.bad_block) * BAD_BLOCK) | (u8::from(self.ecc.is_some()) * EXPLICIT_ECC);
        table.push(flags);
        table.extend(self.ecc.unwrap_or([0; ECC_BYTES]));
    }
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
            .take((MIXED_IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() == IMAGE_BYTES {
            return Self::from_bytes(bytes);
        }
        let mixed = match bytes.len() {
            SAVED_IMAGE_BYTES if bytes.starts_with(IMAGE_HEADER) => false,
            MIXED_IMAGE_BYTES if bytes.starts_with(MIXED_HEADER) => true,
            _ => {
                return Err(invalid_image(format!(
                    "expected a {IMAGE_BYTES}-byte raw Winchester image or a complete Kaypro saved image"
                )));
            }
        };
        let mut tracks = vec![TrackMetadata::default(); TRACKS];
        let record_bytes = if mixed {
            MIXED_TRACK_BYTES
        } else {
            SECTORS as usize * METADATA_BYTES
        };
        let table = &bytes[IMAGE_HEADER.len() + IMAGE_BYTES..];
        for (track, record) in tracks.iter_mut().zip(table.chunks_exact(record_bytes)) {
            let sectors = if mixed {
                track.size = match record[0] {
                    0 => SectorSize::Wide,
                    1 => SectorSize::Narrow,
                    _ => return Err(invalid_image("invalid Winchester track size")),
                };
                &record[1..]
            } else {
                record
            };
            for (id, &raw) in sectors.as_chunks::<METADATA_BYTES>().0.iter().enumerate() {
                let entry = SectorMetadata::decode(raw)?;
                if id >= usize::from(track.size.sectors()) && entry != SectorMetadata::default() {
                    return Err(invalid_image("metadata for an unused Winchester sector"));
                }
                track.sectors[id] = entry;
            }
        }
        bytes.truncate(IMAGE_HEADER.len() + IMAGE_BYTES);
        bytes.drain(..IMAGE_HEADER.len());
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            tracks,
            changed: false,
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
            tracks: vec![TrackMetadata::default(); TRACKS],
            changed: false,
        })
    }

    /// Export the mounted image, retaining sector metadata in the same file.
    /// Disks with default metadata use the legacy raw layout.
    pub fn write_image(&self, mut output: impl Write) -> io::Result<()> {
        let mixed = self
            .tracks
            .iter()
            .any(|track| track.size == SectorSize::Narrow);
        if !mixed
            && self.tracks.iter().all(|track| {
                track
                    .sectors
                    .iter()
                    .all(|entry| *entry == SectorMetadata::default())
            })
        {
            return output.write_all(&self.bytes);
        }
        output.write_all(if mixed { MIXED_HEADER } else { IMAGE_HEADER })?;
        output.write_all(&self.bytes)?;
        let record_count = if mixed {
            MAX_TRACK_SECTORS
        } else {
            SECTORS as usize
        };
        let mut table =
            Vec::with_capacity(TRACKS * (record_count * METADATA_BYTES + usize::from(mixed)));
        for track in &self.tracks {
            if mixed {
                table.push(u8::from(track.size == SectorSize::Narrow));
            }
            for entry in &track.sectors[..record_count] {
                entry.encode(&mut table);
            }
        }
        output.write_all(&table)
    }

    /// Borrow the payload area, including guest writes. A narrow track uses
    /// its first 8,192 bytes for data and retains the fixed track slot size.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Convert the physical cylinder and head into a track number.
    pub(super) fn track_index(cylinder: u16, head: u8) -> Option<usize> {
        (cylinder < CYLINDERS && head < HEADS)
            .then(|| usize::from(cylinder) * usize::from(HEADS) + usize::from(head))
    }

    pub(super) fn address(&self, track: usize, id: u8, size: SectorSize) -> Option<SectorAddress> {
        (self.tracks[track].size == size && id < size.sectors()).then_some(SectorAddress {
            track,
            id: usize::from(id),
            size,
        })
    }

    pub(super) fn sector(&self, address: SectorAddress) -> &[u8] {
        &self.bytes[address.range()]
    }

    /// A normal write regenerates the check bytes by clearing the override.
    pub(super) fn write_sector(
        &mut self,
        address: SectorAddress,
        buffer: &[u8],
        ecc: Option<[u8; ECC_BYTES]>,
    ) {
        let payload = &mut self.bytes[address.range()];
        let metadata = &mut self.tracks[address.track].sectors[address.id];
        self.changed |= payload != buffer || metadata.ecc != ecc;
        payload.copy_from_slice(buffer);
        metadata.ecc = ecc;
    }

    pub(super) fn bad_block(&self, address: SectorAddress) -> bool {
        self.tracks[address.track].sectors[address.id].bad_block
    }

    /// Check bytes supplied by Write Long. Ordinary sectors use generated ECC.
    pub(super) fn explicit_ecc(&self, address: SectorAddress) -> Option<[u8; ECC_BYTES]> {
        self.tracks[address.track].sectors[address.id].ecc
    }

    /// Format one stock track after validating the full table of two-byte IDs.
    ///
    /// The raw image keeps payloads in sector-ID order, so the descriptor
    /// order does not affect their storage location.
    pub(super) fn format_track(&mut self, track: usize, size: SectorSize, buffer: &[u8]) -> bool {
        let count = usize::from(size.sectors());
        let mut seen = [false; MAX_TRACK_SECTORS];
        let mut metadata = TrackMetadata {
            size,
            ..TrackMetadata::default()
        };
        for &[flag, id] in buffer[..2 * count].as_chunks::<2>().0 {
            let id = usize::from(id);
            if id >= count || seen[id] || !matches!(flag, 0 | 0x80) {
                return false;
            }
            seen[id] = true;
            metadata.sectors[id].bad_block = flag == 0x80;
        }
        let payload = &mut self.bytes[track * TRACK_BYTES..(track + 1) * TRACK_BYTES];
        self.changed |= self.tracks[track] != metadata || payload.iter().any(|&byte| byte != 0);
        payload.fill(0);
        self.tracks[track] = metadata;
        true
    }

    /// Return whether a guest write changed the disk since loading or saving.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.changed
    }

    /// Mark the current payload and sector metadata as saved.
    pub(super) fn mark_saved(&mut self) {
        self.changed = false;
    }
}

fn invalid_image(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_image_rejects_truncated_or_invalid_metadata() {
        let mut disk = WinchesterDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap();
        let address = disk.address(0, 0, SectorSize::Wide).unwrap();
        disk.write_sector(address, &[0; SECTOR_BYTES], Some([0; ECC_BYTES]));
        let mut saved = Vec::new();
        disk.write_image(&mut saved).unwrap();
        assert_eq!(
            WinchesterDisk::read_image(saved.as_slice())
                .unwrap()
                .explicit_ecc(address),
            Some([0; ECC_BYTES])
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
