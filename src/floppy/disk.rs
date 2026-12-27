//! Sector-backed media and generated track layout for the WD1793.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::ops::Range;
use std::path::Path;

use super::{imd, td0};

pub(super) const CYLINDERS: u8 = 40;
const HEADS: u8 = 2;
pub(super) const SECTORS: u8 = 10;
pub(super) const SECTOR_BYTES: usize = 512;
pub(super) const REVOLUTION: u64 = 200_000;

/// Byte length of a raw, double-sided Kaypro 10 floppy image.
pub const IMAGE_BYTES: usize =
    CYLINDERS as usize * HEADS as usize * SECTORS as usize * SECTOR_BYTES;

/// The drive uses one of these recording densities at its nominal speed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Encoding {
    Fm,
    Mfm,
}

impl Encoding {
    pub(super) fn byte_clocks(self) -> u64 {
        match self {
            Self::Fm => 64,
            Self::Mfm => 32,
        }
    }

    fn track_bytes(self) -> usize {
        (REVOLUTION / self.byte_clocks()) as usize
    }

    fn gap_byte(self) -> u8 {
        match self {
            Self::Fm => 0xff,
            Self::Mfm => 0x4e,
        }
    }

    fn first_id(self) -> usize {
        match self {
            Self::Fm => 73,
            Self::Mfm => 128,
        }
    }

    fn sync_bytes(self) -> usize {
        match self {
            Self::Fm => 6,
            Self::Mfm => 15,
        }
    }

    /// Byte offset just past a complete ID field, relative to its sync start.
    pub(super) fn id_end(self) -> usize {
        self.sync_bytes() + 1 + 6
    }

    /// Time from the end of the ID field to the start of write preamble.
    pub(super) fn pre_write_gap(self) -> usize {
        match self {
            Self::Fm => 11,
            Self::Mfm => 22,
        }
    }

    /// Byte offset of the data payload, relative to the ID's sync start.
    pub(super) fn data_start(self) -> usize {
        self.id_end() + self.pre_write_gap() + self.sync_bytes() + 1
    }

    /// Bytes allowed after the ID CRC to find the data address mark.
    pub(super) fn data_mark_window(self) -> u64 {
        match self {
            Self::Fm => 30,
            Self::Mfm => 43,
        }
    }

    /// Prefix the mark with its synchronization bytes and return the CRC seed.
    fn mark(self, bytes: &mut [u8], at: usize, mark: u8) -> u16 {
        let mark_at = at + self.sync_bytes();
        bytes[at..mark_at].fill(0);
        let crc_at = if self == Self::Mfm {
            bytes[mark_at - 3..mark_at].fill(0xa1);
            mark_at - 3
        } else {
            mark_at
        };
        bytes[mark_at] = mark;
        crc(&bytes[crc_at..=mark_at], 0xffff)
    }
}

/// The on-disk address field can differ from the physical drive position.
pub(super) struct SectorId {
    pub(super) cylinder: u8,
    pub(super) head: u8,
    pub(super) number: u8,
    pub(super) size_code: u8,
}

impl SectorId {
    pub(super) fn len(&self) -> usize {
        128 << self.size_code
    }

    /// Address bytes in disk order followed by the CRC for the selected mode.
    pub(super) fn field(&self, encoding: Encoding) -> [u8; 6] {
        let bytes = [self.cylinder, self.head, self.number, self.size_code];
        let prefix: &[u8] = if encoding == Encoding::Mfm {
            &[0xa1, 0xa1, 0xa1, 0xfe]
        } else {
            &[0xfe]
        };
        let [high, low] = crc(&bytes, crc(prefix, 0xffff)).to_be_bytes();
        [bytes[0], bytes[1], bytes[2], bytes[3], high, low]
    }
}

/// An ID can be present on an image even when its data could not be recovered.
#[derive(Clone, Copy)]
pub(super) enum SectorData {
    Unavailable,
    Available { deleted: bool, bad_crc: bool },
}

pub(super) struct Sector {
    pub(super) id: SectorId,
    storage: usize,
    id_start: usize,
    pub(super) data: SectorData,
}

impl Sector {
    pub(super) fn new(id: SectorId, storage: usize, data: SectorData) -> Self {
        Self {
            id,
            storage,
            id_start: 0,
            data,
        }
    }

    fn range(&self) -> Range<usize> {
        self.storage..self.storage + self.id.len()
    }
}

pub(super) struct Track {
    pub(super) encoding: Encoding,
    sectors: Vec<Sector>,
}

impl Track {
    /// Generate positions in the order supplied by the image's sector map.
    pub(super) fn new(encoding: Encoding, mut sectors: Vec<Sector>) -> io::Result<Self> {
        let first_id = encoding.first_id();
        let fields: usize = sectors
            .iter()
            .map(|sector| encoding.data_start() + sector.id.len() + 2)
            .sum();
        let spare = encoding
            .track_bytes()
            .checked_sub(first_id + fields)
            .ok_or_else(|| {
                invalid_image("sector fields exceed one revolution at the drive's data rate")
            })?;
        let nominal_gap = if encoding == Encoding::Mfm { 32 } else { 27 };
        let gap = nominal_gap.min(spare / sectors.len().max(1));
        let mut position = first_id;
        for sector in &mut sectors {
            sector.id_start = position;
            position += encoding.data_start() + sector.id.len() + 2 + gap;
        }
        Ok(Self { encoding, sectors })
    }

    /// Find a sector by the generated byte position where its ID sync begins.
    pub(super) fn sector_starting_at(&self, byte: usize) -> Option<usize> {
        self.sectors
            .binary_search_by_key(&byte, |sector| sector.id_start)
            .ok()
    }

    pub(super) fn sector(&self, ordinal: usize) -> &Sector {
        &self.sectors[ordinal]
    }

    /// Borrow the sectors in the order their IDs pass the drive head.
    pub(super) fn sectors(&self) -> &[Sector] {
        &self.sectors
    }
}

/// A mounted sector image, with track order and address fields available to the controller.
///
/// Raw Kaypro, ImageDisk, and TeleDisk media can be read and written in memory.
pub struct FloppyDisk {
    bytes: Vec<u8>,
    tracks: BTreeMap<(u8, u8), Track>,
    raw: bool,
    protected: bool,
    changed: bool,
}

impl FloppyDisk {
    /// Load a raw Kaypro, ImageDisk, or TeleDisk image without opening it for writing.
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        Self::load_file(path)
            .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
    }

    fn load_file(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut input = BufReader::new(file);
        let imd_extension = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("imd"));
        if imd_extension {
            return imd::read(input);
        }
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("td0"))
        {
            return td0::read(input);
        }
        if length != IMAGE_BYTES as u64 {
            // Keep the length-based raw contract, including raw data that
            // happens to start with the IMD signature.
            let mut signature = [0; 4];
            let prefix_len = length.min(signature.len() as u64) as usize;
            input.read_exact(&mut signature[..prefix_len])?;
            if signature == *b"IMD " {
                return imd::read(signature.as_slice().chain(input));
            }
            if matches!(&signature[..2], b"TD" | b"td") {
                return td0::read(signature.as_slice().chain(input));
            }
            return Err(raw_length_error());
        }
        let mut bytes = Vec::with_capacity(IMAGE_BYTES);
        input
            .take((IMAGE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Self::from_bytes(bytes)
    }

    /// Mount an exact-size raw Kaypro image whose initial data marks are all normal.
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<Self> {
        if bytes.len() != IMAGE_BYTES {
            return Err(raw_length_error());
        }
        let mut tracks = BTreeMap::new();
        let mut storage = 0;
        for cylinder in 0..CYLINDERS {
            for head in 0..HEADS {
                let sectors = (0..SECTORS)
                    .map(|ordinal| {
                        let sector = Sector::new(
                            raw_id(cylinder, head, ordinal),
                            storage,
                            SectorData::Available {
                                deleted: false,
                                bad_crc: false,
                            },
                        );
                        storage += SECTOR_BYTES;
                        sector
                    })
                    .collect();
                tracks.insert((cylinder, head), Track::new(Encoding::Mfm, sectors)?);
            }
        }
        Ok(Self {
            bytes,
            tracks,
            raw: true,
            protected: false,
            changed: false,
        })
    }

    /// Mount an ImageDisk image, preserving its recorded sector IDs and order.
    pub fn from_imd(bytes: &[u8]) -> io::Result<Self> {
        imd::read(bytes)
    }

    /// Mount a TeleDisk image, preserving the physical order of its sector IDs.
    pub fn from_td0(bytes: &[u8]) -> io::Result<Self> {
        td0::read(bytes)
    }

    pub(super) fn from_tracks(bytes: Vec<u8>, tracks: BTreeMap<(u8, u8), Track>) -> Self {
        Self {
            bytes,
            tracks,
            raw: false,
            protected: false,
            changed: false,
        }
    }

    /// Borrow the current sector payloads, including guest writes.
    ///
    /// For raw disks this is the original file layout. For structured images
    /// this is decoded payloads in input track and sector order, with
    /// zero-filled slots for unavailable sectors. Image metadata is omitted.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Test whether the guest changed a payload or sector mark since load or save.
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.changed
    }

    /// Acknowledge a successful save without changing the mounted disk layout.
    pub(super) fn mark_saved(&mut self) {
        self.changed = false;
    }

    /// Test whether the raw layout can retain the disk's current order and marks.
    #[must_use]
    pub fn can_write_raw(&self) -> bool {
        self.raw
            && self.tracks.iter().all(|(&(cylinder, head), track)| {
                track.sectors().iter().enumerate().all(|(ordinal, sector)| {
                    let expected = raw_id(cylinder, head, ordinal as u8);
                    sector.id.cylinder == expected.cylinder
                        && sector.id.head == expected.head
                        && sector.id.number == expected.number
                        && sector.id.size_code == expected.size_code
                        && matches!(
                            sector.data,
                            SectorData::Available {
                                deleted: false,
                                bad_crc: false
                            }
                        )
                })
            })
    }

    /// Export a raw Kaypro image when the layout and marks can be represented.
    pub fn write_raw(&self, mut output: impl Write) -> io::Result<()> {
        if !self.can_write_raw() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Use an .imd filename to preserve this floppy's sector layout and marks",
            ));
        }
        output.write_all(&self.bytes)
    }

    /// Export the mounted tracks as ImageDisk, including IDs and sector marks.
    pub fn write_imd(&self, output: impl Write) -> io::Result<()> {
        imd::write(output, self, &self.tracks)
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

    pub(super) fn track(&self, cylinder: u8, head: u8) -> Option<&Track> {
        self.tracks.get(&(cylinder, head))
    }

    pub(super) fn payload(&self, sector: &Sector) -> &[u8] {
        &self.bytes[sector.range()]
    }

    /// Replace a complete sector in memory and record its new data mark.
    pub(super) fn write_sector(
        &mut self,
        cylinder: u8,
        head: u8,
        ordinal: usize,
        payload: &[u8],
        deleted: bool,
    ) {
        let sector = &mut self.tracks.get_mut(&(cylinder, head)).unwrap().sectors[ordinal];
        self.changed |= self.bytes[sector.range()] != *payload
            || !matches!(sector.data, SectorData::Available {
                deleted: was_deleted, bad_crc: false
            } if was_deleted == deleted);
        self.bytes[sector.range()].copy_from_slice(payload);
        sector.data = SectorData::Available {
            deleted,
            bad_crc: false,
        };
    }

    /// Generate the decoded bytes for one revolution, including gaps and CRCs.
    pub(super) fn read_track(&self, track: &Track) -> Vec<u8> {
        let encoding = track.encoding;
        let mut bytes = vec![encoding.gap_byte(); encoding.track_bytes()];
        if encoding == Encoding::Mfm {
            bytes[80..92].fill(0);
            bytes[92..96].copy_from_slice(&[0xc2, 0xc2, 0xc2, 0xfc]);
        } else {
            bytes[40..46].fill(0);
            bytes[46] = 0xfc;
        }
        for sector in &track.sectors {
            encoding.mark(&mut bytes, sector.id_start, 0xfe);
            let id_end = sector.id_start + encoding.id_end();
            bytes[id_end - 6..id_end].copy_from_slice(&sector.id.field(encoding));

            if let SectorData::Available { deleted, bad_crc } = sector.data {
                let start = sector.id_start + encoding.data_start();
                let mark = if deleted { 0xf8 } else { 0xfb };
                let checksum = encoding.mark(&mut bytes, id_end + encoding.pre_write_gap(), mark);
                let payload = self.payload(sector);
                let end = start + payload.len();
                bytes[start..end].copy_from_slice(payload);
                let checksum = crc(payload, checksum) ^ u16::from(bad_crc);
                bytes[end..end + 2].copy_from_slice(&checksum.to_be_bytes());
            }
        }
        bytes
    }

    /// Write Track currently accepts complete formats in the raw Kaypro geometry.
    pub(super) fn can_format(&self, cylinder: u8) -> bool {
        self.raw && cylinder < CYLINDERS
    }

    /// Import a complete raw format operation atomically.
    pub(super) fn write_track(&mut self, cylinder: u8, head: u8, track: &TrackFormat) -> bool {
        let mut sectors = [const { None }; SECTORS as usize];
        let mut id = None;
        let mut order = Vec::new();
        let mut offset = 3;
        let bytes = &track.bytes;
        while offset < bytes.len() {
            // Missing-clock flags distinguish address marks from sector data.
            if !track.sync[offset - 3..offset].iter().all(|&sync| sync)
                || bytes[offset - 3..offset] != [0xa1; 3]
            {
                offset += 1;
                continue;
            }
            if bytes[offset] == 0xfe {
                if id.is_some() {
                    return false;
                }
                id = bytes.get(offset + 1..offset + 7).and_then(|field| {
                    let ordinal = field[2].checked_sub(head * SECTORS)?;
                    (ordinal < SECTORS
                        && field == raw_id(cylinder, head, ordinal).field(Encoding::Mfm))
                    .then_some(ordinal)
                });
                if id.is_none() {
                    return false;
                }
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
                order.push(ordinal);
                offset = end + 2;
            } else {
                offset += 1;
            }
        }
        if id.is_some() || sectors.iter().any(Option::is_none) {
            return false;
        }
        // Raw tracks retain their numeric payload slots even when their IDs
        // pass the head in a different order.
        let track = self.tracks.get_mut(&(cylinder, head)).unwrap();
        self.changed |= track
            .sectors
            .iter()
            .map(|sector| sector.id.number)
            .ne(order.iter().map(|ordinal| head * SECTORS + ordinal));
        let mut positions = [0; SECTORS as usize];
        for (position, &ordinal) in order.iter().enumerate() {
            positions[usize::from(ordinal)] = position;
        }
        track
            .sectors
            .sort_by_key(|sector| positions[usize::from(sector.id.number - head * SECTORS)]);
        *track = Track::new(Encoding::Mfm, std::mem::take(&mut track.sectors)).unwrap();
        for (position, ordinal) in order.into_iter().enumerate() {
            let (payload, deleted) = sectors[usize::from(ordinal)].take().unwrap();
            self.write_sector(cylinder, head, position, &bytes[payload], deleted);
        }
        true
    }
}

fn raw_length_error() -> io::Error {
    invalid_image(format!(
        "expected a {IMAGE_BYTES}-byte raw Kaypro floppy image, IMD, or TD0"
    ))
}

pub(super) fn invalid_image(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// The raw Kaypro geometry uses ID head 0 on both physical sides.
fn raw_id(cylinder: u8, head: u8, ordinal: u8) -> SectorId {
    SectorId {
        cylinder,
        head: 0,
        number: head * SECTORS + ordinal,
        size_code: 2,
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
            bytes: Vec::with_capacity(Encoding::Mfm.track_bytes()),
            sync: Vec::with_capacity(Encoding::Mfm.track_bytes()),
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
        self.bytes.len() >= Encoding::Mfm.track_bytes()
    }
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
