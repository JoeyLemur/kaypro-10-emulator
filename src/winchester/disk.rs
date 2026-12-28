//! Sector media and persistent error metadata for the stock Winchester.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::Path;

use crate::mounted_image::{MountedImage, image_error};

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
pub struct WinchesterDisk {
    bytes: Box<[u8]>,
    tracks: Vec<TrackMetadata>,
    changed: BTreeSet<usize>,
    backing: Option<MountedImage>,
    layout: ImageLayout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageLayout {
    Raw,
    Saved,
    Mixed,
}

impl ImageLayout {
    fn header(self) -> &'static [u8] {
        match self {
            Self::Raw => &[],
            Self::Saved => IMAGE_HEADER,
            Self::Mixed => MIXED_HEADER,
        }
    }

    fn record_size(self) -> usize {
        match self {
            Self::Raw => 0,
            Self::Saved => SECTORS as usize * METADATA_BYTES,
            Self::Mixed => MIXED_TRACK_BYTES,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct TrackMetadata {
    size: SectorSize,
    sectors: [SectorMetadata; MAX_TRACK_SECTORS],
}

impl TrackMetadata {
    fn encode(&self, layout: ImageLayout, table: &mut Vec<u8>) {
        let count = match layout {
            ImageLayout::Raw => return,
            ImageLayout::Saved => SECTORS as usize,
            ImageLayout::Mixed => {
                table.push(u8::from(self.size == SectorSize::Narrow));
                MAX_TRACK_SECTORS
            }
        };
        for entry in &self.sectors[..count] {
            entry.encode(table);
        }
    }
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
            .map_err(|error| image_error(path, error))
    }

    /// Mount a writable image, retaining its payload and sector metadata.
    pub fn mount(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let mount = || -> io::Result<Self> {
            let backing = MountedImage::open(path)?;
            let mut disk = Self::read_image(&backing.file)?;
            disk.backing = Some(backing);
            Ok(disk)
        };
        mount().map_err(|error| image_error(path, error))
    }

    /// Return the resolved path of a file-backed disk.
    #[must_use]
    pub fn image_path(&self) -> Option<&Path> {
        self.backing.as_ref().map(MountedImage::path)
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
        let layout = match bytes.len() {
            SAVED_IMAGE_BYTES if bytes.starts_with(IMAGE_HEADER) => ImageLayout::Saved,
            MIXED_IMAGE_BYTES if bytes.starts_with(MIXED_HEADER) => ImageLayout::Mixed,
            _ => {
                return Err(invalid_image(format!(
                    "expected a {IMAGE_BYTES}-byte raw Winchester image or a complete Kaypro saved image"
                )));
            }
        };
        let mut tracks = vec![TrackMetadata::default(); TRACKS];
        let table = &bytes[IMAGE_HEADER.len() + IMAGE_BYTES..];
        for (track, record) in tracks
            .iter_mut()
            .zip(table.chunks_exact(layout.record_size()))
        {
            let sectors = if layout == ImageLayout::Mixed {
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
            changed: BTreeSet::new(),
            backing: None,
            layout,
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
            changed: BTreeSet::new(),
            backing: None,
            layout: ImageLayout::Raw,
        })
    }

    /// Export the mounted image, retaining sector metadata in the same file.
    /// Disks with default metadata use the legacy raw layout.
    pub fn write_image(&self, output: impl Write) -> io::Result<()> {
        self.write_layout(output, Self::required_layout(self.tracks.iter()))
    }

    fn required_layout<'a>(tracks: impl Iterator<Item = &'a TrackMetadata>) -> ImageLayout {
        let default_track = TrackMetadata::default();
        let mut layout = ImageLayout::Raw;
        for track in tracks {
            if track.size == SectorSize::Narrow {
                return ImageLayout::Mixed;
            }
            if *track != default_track {
                layout = ImageLayout::Saved;
            }
        }
        layout
    }

    fn write_layout(&self, mut output: impl Write, layout: ImageLayout) -> io::Result<()> {
        output.write_all(layout.header())?;
        output.write_all(&self.bytes)?;
        if layout != ImageLayout::Raw {
            let mut table = Vec::with_capacity(TRACKS * layout.record_size());
            for track in &self.tracks {
                track.encode(layout, &mut table);
            }
            output.write_all(&table)?;
        }
        Ok(())
    }

    /// Use an already exported file for subsequent writes to this disk.
    pub fn use_saved_image(&mut self, path: &Path) -> io::Result<()> {
        self.backing = Some(MountedImage::open(path).map_err(|error| image_error(path, error))?);
        self.layout = Self::required_layout(self.tracks.iter());
        self.mark_saved();
        Ok(())
    }

    pub(crate) fn flush_image(&mut self) -> io::Result<()> {
        let Some(backing) = &self.backing else {
            return Ok(());
        };
        if self.changed.is_empty() {
            return Ok(());
        }
        let required = Self::required_layout(self.changed.iter().map(|&track| &self.tracks[track]));
        // Keep an existing metadata layout if it can describe the new tracks.
        let upgrade = matches!(
            (self.layout, required),
            (ImageLayout::Raw, ImageLayout::Saved | ImageLayout::Mixed)
                | (ImageLayout::Saved, ImageLayout::Mixed)
        );
        if upgrade {
            let file = backing
                .rewrite(|file| self.write_layout(file, required))
                .map_err(|error| image_error(backing.path(), error))?;
            self.backing.as_mut().unwrap().file = file;
            self.layout = required;
        } else {
            let backing = self.backing.as_mut().unwrap();
            let mut write = || -> io::Result<()> {
                let header = self.layout.header().len();
                let record_size = self.layout.record_size();
                let mut record = Vec::with_capacity(record_size);
                for &track in &self.changed {
                    let start = track * TRACK_BYTES;
                    backing.write_at(header + start, &self.bytes[start..start + TRACK_BYTES])?;
                    if record_size != 0 {
                        record.clear();
                        self.tracks[track].encode(self.layout, &mut record);
                        backing.write_at(header + IMAGE_BYTES + track * record_size, &record)?;
                    }
                }
                backing.file.sync_data()
            };
            write().map_err(|error| image_error(backing.path(), error))?;
        }
        self.mark_saved();
        Ok(())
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
        if payload != buffer || metadata.ecc != ecc {
            self.changed.insert(address.track);
        }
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
        if self.tracks[track] != metadata || payload.iter().any(|&byte| byte != 0) {
            self.changed.insert(track);
        }
        payload.fill(0);
        self.tracks[track] = metadata;
        true
    }

    /// Return whether a guest write changed the disk since loading or saving.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        !self.changed.is_empty()
    }

    /// Mark the current payload and sector metadata as saved.
    pub(super) fn mark_saved(&mut self) {
        self.changed.clear();
    }
}

fn invalid_image(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounted_image_keeps_sector_data_and_metadata_across_layout_upgrades() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("winchester.hd");
        std::fs::write(&path, vec![0x5a; IMAGE_BYTES]).unwrap();
        let mut disk = WinchesterDisk::mount(&path).unwrap();
        let wide = disk.address(1, 16, SectorSize::Wide).unwrap();
        let check_bytes = [1, 2, 3, 4];
        disk.write_sector(wide, &[0xab; SECTOR_BYTES], Some(check_bytes));
        disk.flush_image().unwrap();
        let saved = WinchesterDisk::load(&path).unwrap();
        assert_eq!(saved.explicit_ecc(wide), Some(check_bytes));
        assert_eq!(saved.sector(wide), &[0xab; SECTOR_BYTES]);

        let mut descriptors = [0; 256];
        for (id, pair) in (0..32).zip(descriptors.as_chunks_mut::<2>().0) {
            *pair = [if id == 0 { 0x80 } else { 0 }, id];
        }
        assert!(disk.format_track(2, SectorSize::Narrow, &descriptors));
        disk.flush_image().unwrap();
        let narrow = disk.address(2, 31, SectorSize::Narrow).unwrap();
        disk.write_sector(narrow, &[0xee; 256], None);
        disk.write_sector(wide, &[0xbc; SECTOR_BYTES], None);
        disk.flush_image().unwrap();

        let saved = WinchesterDisk::load(&path).unwrap();
        assert_eq!(saved.sector(narrow), &[0xee; 256]);
        assert_eq!(saved.sector(wide), &[0xbc; SECTOR_BYTES]);
        assert_eq!(saved.explicit_ecc(wide), None);
        assert!(saved.bad_block(saved.address(2, 0, SectorSize::Narrow).unwrap()));
        assert!(WinchesterDisk::mount(&path).is_err());
        assert!(!disk.has_changes());
    }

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
