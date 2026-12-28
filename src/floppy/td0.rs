//! Sydex TeleDisk track and sector records, including version 2 advanced compression.

mod lzhuf;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};

use super::disk::{
    Encoding, FloppyDisk, ImageFormat, Sector, SectorData, SectorId, Track, invalid_image,
};

const END_OF_TRACKS: u8 = 0xff;
const COMMENT: u8 = 0x80;
const SINGLE_DENSITY: u8 = 0x80;
const MISSING_DATA: u8 = 0x30; // DOS allocation skip or no data address mark.
const MISSING_ID: u8 = 0x40;
const MAX_DATA_SIZE_CODE: u8 = 6;
const MAX_WD1793_SIZE_CODE: u8 = 3;

#[derive(PartialEq)]
struct SectorRecord {
    id: SectorId,
    data: SectorData,
    payload: Vec<u8>,
}

/// Decode a single-volume image and give truncated archives a format error.
pub(super) fn read(mut input: impl Read) -> io::Result<FloppyDisk> {
    read_image(&mut input).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            invalid_image("truncated TeleDisk image")
        } else {
            error
        }
    })
}

fn read_image(input: &mut impl Read) -> io::Result<FloppyDisk> {
    let mut header = [0; 12];
    input.read_exact(&mut header)?;
    let compressed = match &header[..2] {
        b"TD" => false,
        b"td" => true,
        _ => return Err(invalid_image("invalid TeleDisk signature")),
    };
    if checksum(&header[..10]) != u16::from_le_bytes([header[10], header[11]]) {
        return Err(invalid_image("invalid TeleDisk header checksum"));
    }
    if header[2] != 0 {
        return Err(invalid_image(
            "expected the first volume of a TeleDisk image",
        ));
    }
    let version = header[4] / 10;
    if !(1..=2).contains(&version) || (compressed && version == 1) {
        return Err(invalid_image(
            "unsupported TeleDisk compression or format version",
        ));
    }
    let density = header[5];
    if density & 0x7f > 1 {
        return Err(invalid_image("TeleDisk tracks exceed the Kaypro data rate"));
    }
    let sides = header[9];
    if !(1..=2).contains(&sides) {
        return Err(invalid_image("invalid TeleDisk side count"));
    }
    let has_comment = header[7] & COMMENT != 0;
    if compressed {
        read_tracks(lzhuf::Decoder::new(input), density, sides, has_comment)
    } else {
        read_tracks(input, density, sides, has_comment)
    }
}

fn read_tracks(
    mut input: impl Read,
    density: u8,
    sides: u8,
    has_comment: bool,
) -> io::Result<FloppyDisk> {
    if has_comment {
        read_comment(&mut input)?;
    }
    let mut track_records = Vec::new();
    let mut positions = BTreeSet::new();
    let mut track_density_present = false;
    loop {
        let [count] = field::<1>(&mut input)?;
        if count == END_OF_TRACKS {
            break;
        }
        let [cylinder, head_flags, crc] = field::<3>(&mut input)?;
        let head = head_flags & 0x7f;
        if checksum(&[count, cylinder, head_flags]) as u8 != crc {
            return Err(invalid_image(format!(
                "invalid TeleDisk track {cylinder}/{head} checksum"
            )));
        }
        if head >= sides || !positions.insert((cylinder, head)) {
            return Err(invalid_image(format!(
                "invalid or duplicate TeleDisk track {cylinder}/{head}"
            )));
        }
        let single_density = head_flags & SINGLE_DENSITY != 0;
        track_density_present |= single_density;
        let mut sectors = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            if let Some(sector) = read_sector(&mut input).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("TeleDisk track {cylinder}/{head}: {error}"),
                )
            })? {
                sectors.push(sector);
            }
        }
        track_records.push(((cylinder, head), single_density, sectors));
    }
    if track_records.is_empty() {
        return Err(invalid_image("TeleDisk image contains no tracks"));
    }
    // Older archives used only the disk-wide FM flag. When track-level
    // FM marks exist, use the track headers to preserve mixed density.
    let all_single_density = !track_density_present && density & SINGLE_DENSITY != 0;
    let mut tracks = BTreeMap::new();
    let mut bytes = Vec::new();
    for (position, single_density, mut records) in track_records {
        let encoding = if single_density || all_single_density {
            Encoding::Fm
        } else {
            Encoding::Mfm
        };
        if encoding
            .spare_bytes(records.iter().map(|record| &record.id))
            .is_none()
        {
            // Some captures include repeated reads of the same physical sector.
            // Repeated IDs can also be intentional on tracks that already fit.
            let mut unique = Vec::with_capacity(records.len());
            for record in records {
                if !unique.contains(&record) {
                    unique.push(record);
                }
            }
            records = unique;
        }
        let sectors = records
            .into_iter()
            .map(|record| {
                let start = bytes.len();
                bytes.extend(record.payload);
                Sector::new(record.id, start, record.data)
            })
            .collect();
        let track = Track::new(encoding, sectors).map_err(|error| {
            invalid_image(format!(
                "TeleDisk track {}/{}: {error}",
                position.0, position.1
            ))
        })?;
        tracks.insert(position, track);
    }
    Ok(FloppyDisk::from_tracks(
        bytes,
        tracks,
        ImageFormat::TeleDisk,
    ))
}

fn read_comment(input: &mut impl Read) -> io::Result<()> {
    let crc = u16::from_le_bytes(field::<2>(input)?);
    let header = field::<8>(input)?;
    let length = usize::from(u16::from_le_bytes([header[0], header[1]]));
    let mut body = Vec::from(header);
    body.resize(body.len() + length, 0);
    input.read_exact(&mut body[header.len()..])?;
    if checksum(&body) == crc {
        Ok(())
    } else {
        Err(invalid_image("invalid TeleDisk comment checksum"))
    }
}

fn field<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut data = [0; N];
    input.read_exact(&mut data)?;
    Ok(data)
}

/// A record without an ID may still carry data, but it cannot answer a
/// WD1793 sector search. Consume that data and omit the fabricated ID.
fn read_sector(input: &mut impl Read) -> io::Result<Option<SectorRecord>> {
    let [cylinder, head, number, size_code, flags, crc] = field::<6>(input)?;
    let has_id = flags & MISSING_ID == 0;
    // TeleDisk omits the data block for these invalid size codes.
    if size_code > MAX_DATA_SIZE_CODE && !has_id {
        return Ok(None);
    }
    if has_id && size_code > MAX_WD1793_SIZE_CODE {
        return Err(invalid_image(format!(
            "unsupported WD1793 sector size code {size_code}"
        )));
    }
    let id = SectorId {
        cylinder,
        head,
        number,
        size_code,
    };
    let mut payload = vec![0; id.len()];
    let data = if flags & MISSING_DATA != 0 {
        SectorData::Unavailable
    } else {
        let length = usize::from(u16::from_le_bytes(field::<2>(input)?));
        let mut record = vec![0; length];
        input.read_exact(&mut record)?;
        if !decode_sector(&record, &mut payload) {
            return Err(invalid_image(format!(
                "invalid TeleDisk sector {number} data block"
            )));
        }
        if checksum(&payload) as u8 != crc {
            return Err(invalid_image(format!(
                "invalid TeleDisk sector {number} checksum"
            )));
        }
        SectorData::Available {
            deleted: flags & 4 != 0,
            bad_crc: flags & 2 != 0,
        }
    };
    Ok(has_id.then_some(SectorRecord { id, data, payload }))
}

/// Expand the three per-sector encodings and require an exact payload length.
fn decode_sector(record: &[u8], payload: &mut [u8]) -> bool {
    match record {
        [0, source @ ..] if source.len() == payload.len() => {
            payload.copy_from_slice(source);
            true
        }
        [1, low, high, first, second] => {
            if usize::from(u16::from_le_bytes([*low, *high])) * 2 != payload.len() {
                return false;
            }
            for pair in payload.as_chunks_mut::<2>().0 {
                *pair = [*first, *second];
            }
            true
        }
        [2, source @ ..] => decode_patterns(source, payload),
        _ => false,
    }
}

fn decode_patterns(mut source: &[u8], mut payload: &mut [u8]) -> bool {
    while let [code, count, rest @ ..] = source {
        let copies = usize::from(*count);
        if *code == 0 {
            let Some((literal, tail)) = rest.split_at_checked(copies) else {
                return false;
            };
            let Some((target, remaining)) = payload.split_at_mut_checked(copies) else {
                return false;
            };
            target.copy_from_slice(literal);
            source = tail;
            payload = remaining;
        } else {
            let Some(width) = 1_usize.checked_shl(u32::from(*code)) else {
                return false;
            };
            let Some((pattern, tail)) = rest.split_at_checked(width) else {
                return false;
            };
            let Some(length) = width.checked_mul(copies) else {
                return false;
            };
            let Some((target, remaining)) = payload.split_at_mut_checked(length) else {
                return false;
            };
            for chunk in target.chunks_exact_mut(width) {
                chunk.copy_from_slice(pattern);
            }
            source = tail;
            payload = remaining;
        }
    }
    source.is_empty() && payload.is_empty()
}

/// TeleDisk archive integrity check, separate from CRCs recorded on the disk.
fn checksum(bytes: &[u8]) -> u16 {
    let mut crc = 0_u16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            let feedback = if crc & 0x8000 != 0 { 0xa097 } else { 0 };
            crc = (crc << 1) ^ feedback;
        }
    }
    crc
}

#[cfg(test)]
mod tests;
