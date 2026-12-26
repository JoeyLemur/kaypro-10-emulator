//! Sector image and generated MFM track layout for the Kaypro 10.

use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;

pub(super) const CYLINDERS: u8 = 40;
pub(super) const HEADS: u8 = 2;
pub(super) const SECTORS: u8 = 10;
pub(super) const SECTOR_BYTES: usize = 512;
pub(super) const TRACK_BYTES: usize = 6_250;
pub(super) const FIRST_ID: usize = 128;
pub(super) const ID_BYTES: usize = 22;
pub(super) const SECTOR_SPAN: usize = 606;
pub(super) const DATA_OFFSET: usize = ID_BYTES + 22 + 12 + 3 + 1;

/// Byte length of a raw, double-sided Kaypro 10 floppy image.
pub const IMAGE_BYTES: usize =
    CYLINDERS as usize * HEADS as usize * SECTORS as usize * SECTOR_BYTES;

/// A 40-cylinder, two-head Kaypro floppy image with ten 512-byte sectors per head.
///
/// Natively stores sector payloads in cylinder, head, then ascending sector-ID
/// order. Writes modify the mounted copy in memory.
pub struct FloppyDisk {
    bytes: Box<[u8]>,
    deleted: [bool; IMAGE_BYTES / SECTOR_BYTES],
    protected: bool,
}

impl FloppyDisk {
    /// Load a raw image without opening the source file for writing.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let mut bytes = Vec::with_capacity(IMAGE_BYTES);
        File::open(path)
            .and_then(|file| file.take((IMAGE_BYTES + 1) as u64).read_to_end(&mut bytes))
            .and_then(|_| Self::from_bytes(bytes))
            .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
    }

    /// Mount an exact-size raw image whose initial data marks are all normal.
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() != IMAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("expected a {IMAGE_BYTES}-byte raw Kaypro floppy image"),
            ));
        }
        Ok(Self {
            bytes: bytes.into_boxed_slice(),
            deleted: [false; IMAGE_BYTES / SECTOR_BYTES],
            protected: false,
        })
    }

    /// Return the current raw sector payloads, including guest writes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Set the emulated write-protect tab.
    pub fn set_write_protected(&mut self, protected: bool) {
        self.protected = protected;
    }

    /// Return whether the emulated write-protect tab is set.
    #[must_use]
    pub fn write_protected(&self) -> bool {
        self.protected
    }

    /// Resolve a physical track and ordinal within that track.
    fn slot(cylinder: u8, head: u8, ordinal: u8) -> usize {
        (usize::from(cylinder) * usize::from(HEADS) + usize::from(head)) * usize::from(SECTORS)
            + usize::from(ordinal)
    }

    fn payload(slot: usize) -> Range<usize> {
        slot * SECTOR_BYTES..(slot + 1) * SECTOR_BYTES
    }

    /// Read sector payload and data mark by physical location.
    pub(super) fn sector(&self, cylinder: u8, head: u8, ordinal: u8) -> (&[u8], bool) {
        let slot = Self::slot(cylinder, head, ordinal);
        (&self.bytes[Self::payload(slot)], self.deleted[slot])
    }

    /// Replace a complete sector in memory.
    pub(super) fn write_sector(
        &mut self,
        cylinder: u8,
        head: u8,
        ordinal: u8,
        payload: &[u8],
        deleted: bool,
    ) {
        let slot = Self::slot(cylinder, head, ordinal);
        self.bytes[Self::payload(slot)].copy_from_slice(payload);
        self.deleted[slot] = deleted;
    }

    /// Generate the decoded bytes for one revolution, including gaps and CRCs.
    pub(super) fn read_track(&self, cylinder: u8, head: u8) -> Vec<u8> {
        let mut track = Vec::with_capacity(TRACK_BYTES);
        track.extend([0x4e; 80]);
        track.extend([0; 12]);
        track.extend([0xc2, 0xc2, 0xc2, 0xfc]);
        track.resize(FIRST_ID, 0x4e);
        for ordinal in 0..SECTORS {
            track.extend([0; 12]);
            track.extend([0xa1, 0xa1, 0xa1, 0xfe]);
            track.extend(id_field(cylinder, head, ordinal));
            track.extend([0x4e; 22]);
            track.extend([0; 12]);
            let (payload, deleted) = self.sector(cylinder, head, ordinal);
            let mark = if deleted { 0xf8 } else { 0xfb };
            let prefix = [0xa1, 0xa1, 0xa1, mark];
            track.extend(prefix);
            track.extend_from_slice(payload);
            track.extend(crc(payload, crc(&prefix, 0xffff)).to_be_bytes());
            track.extend([0x4e; 32]);
        }
        track.resize(TRACK_BYTES, 0x4e);
        track
    }

    /// Import a complete, representable format operation atomically.
    ///
    /// Missing-clock flags keep marks embedded in sector payloads from being
    /// mistaken for sector boundaries. The fixed image geometry cannot retain
    /// other sector layouts, duplicate IDs, or deliberate CRC faults.
    pub(super) fn write_track(&mut self, cylinder: u8, head: u8, track: &TrackFormat) -> bool {
        let mut sectors = [const { None }; SECTORS as usize];
        let mut id = None;
        let mut offset = 3;
        let bytes = &track.bytes;
        while offset < bytes.len() {
            if !track.sync[offset - 3..offset].iter().all(|&sync| sync)
                || bytes[offset - 3..offset] != [0xa1; 3]
            {
                offset += 1;
                continue;
            }
            if bytes[offset] == 0xfe {
                id = bytes.get(offset + 1..offset + 7).and_then(|field| {
                    let ordinal = field[2].checked_sub(head * SECTORS)?;
                    (ordinal < SECTORS && field == id_field(cylinder, head, ordinal))
                        .then_some(ordinal)
                });
                offset += 7;
            } else if matches!(bytes[offset], 0xf8 | 0xfb) {
                let Some(ordinal) = id.take() else {
                    return false;
                };
                let start = offset + 1;
                let end = start + SECTOR_BYTES;
                let Some(field) = bytes.get(offset - 3..end + 2) else {
                    return false;
                };
                if crc(field, 0xffff) != 0 || sectors[usize::from(ordinal)].is_some() {
                    return false;
                }
                sectors[usize::from(ordinal)] = Some((start..end, bytes[offset] == 0xf8));
                offset = end + 2;
            } else {
                offset += 1;
            }
        }
        if sectors.iter().any(Option::is_none) {
            return false;
        }
        for (ordinal, sector) in (0..SECTORS).zip(sectors.into_iter().flatten()) {
            let (payload, deleted) = sector;
            self.write_sector(cylinder, head, ordinal, &bytes[payload], deleted);
        }
        true
    }
}

/// Decoded bytes and missing-clock marks emitted by Write Track.
pub(super) struct TrackFormat {
    bytes: Vec<u8>,
    sync: Vec<bool>,
    checksum: u16,
}

impl TrackFormat {
    pub(super) fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(TRACK_BYTES),
            sync: Vec::with_capacity(TRACK_BYTES),
            checksum: 0xffff,
        }
    }

    /// Expand a WD MFM format token, returning the number of written bytes.
    pub(super) fn push(&mut self, byte: u8) -> u64 {
        match byte {
            0xf5 => {
                self.bytes.push(0xa1);
                self.sync.push(true);
                self.checksum = crc(&[0xa1; 3], 0xffff);
            }
            0xf6 => {
                self.bytes.push(0xc2);
                self.sync.push(true);
                self.checksum = crc(&[0xc2], self.checksum);
            }
            0xf7 => {
                self.bytes.extend(self.checksum.to_be_bytes());
                self.sync.extend([false; 2]);
                self.checksum = 0;
                return 2;
            }
            _ => {
                self.bytes.push(byte);
                self.sync.push(false);
                self.checksum = crc(&[byte], self.checksum);
            }
        }
        1
    }

    /// Test whether a whole revolution has been formatted.
    pub(super) fn complete(&self) -> bool {
        self.bytes.len() >= TRACK_BYTES
    }
}

/// The Kaypro sector ID's side field is zero on both physical heads.
pub(super) fn id_field(cylinder: u8, head: u8, ordinal: u8) -> [u8; 6] {
    let sector = head * SECTORS + ordinal;
    let [high, low] = crc(&[0xa1, 0xa1, 0xa1, 0xfe, cylinder, 0, sector, 2], 0xffff).to_be_bytes();
    [cylinder, 0, sector, 2, high, low]
}

/// Update the floppy CRC-16 with the decoded bytes of a field.
fn crc(bytes: &[u8], mut checksum: u16) -> u16 {
    for &byte in bytes {
        checksum ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let polynomial = if checksum & 0x8000 != 0 { 0x1021 } else { 0 };
            checksum = (checksum << 1) ^ polynomial;
        }
    }
    checksum
}
