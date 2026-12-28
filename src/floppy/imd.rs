//! ImageDisk track and sector records from Dunfield's public-domain specification.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};

use super::disk::{
    Encoding, FloppyDisk, ImageFormat, Sector, SectorData, SectorId, Track, invalid_image,
};

/// Export controller-visible tracks using the Kaypro's 250 kbps modes.
pub(super) fn write(
    mut output: impl Write,
    disk: &FloppyDisk,
    tracks: &BTreeMap<(u8, u8), Track>,
) -> io::Result<()> {
    // Use a fixed timestamp so repeated saves of the same media match.
    output.write_all(b"IMD 1.18: 01/01/1970 00:00:00\r\nkaypro-10-emulator export\r\n\x1a")?;
    for (&(cylinder, head), track) in tracks {
        let sectors = track.sectors();
        let count = u8::try_from(sectors.len()).expect("image track count fits in a byte");
        let mode = match track.encoding {
            Encoding::Fm => 2,
            Encoding::Mfm => 5,
        };
        let first_size = sectors.first().map_or(0, |sector| sector.id.size_code);
        let mixed_sizes = sectors
            .iter()
            .any(|sector| sector.id.size_code != first_size);
        let size_code = if mixed_sizes { 0xff } else { first_size };
        let cylinder_map = sectors.iter().any(|sector| sector.id.cylinder != cylinder);
        let head_map = sectors.iter().any(|sector| sector.id.head != head);
        let head_flags = head | (u8::from(cylinder_map) << 7) | (u8::from(head_map) << 6);
        output.write_all(&[mode, cylinder, head_flags, count, size_code])?;
        output.write_all(
            &sectors
                .iter()
                .map(|sector| sector.id.number)
                .collect::<Vec<_>>(),
        )?;
        if cylinder_map {
            output.write_all(
                &sectors
                    .iter()
                    .map(|sector| sector.id.cylinder)
                    .collect::<Vec<_>>(),
            )?;
        }
        if head_map {
            output.write_all(
                &sectors
                    .iter()
                    .map(|sector| sector.id.head)
                    .collect::<Vec<_>>(),
            )?;
        }
        if mixed_sizes {
            for sector in sectors {
                output.write_all(&(sector.id.len() as u16).to_le_bytes())?;
            }
        }
        for sector in sectors {
            match sector.data {
                SectorData::Unavailable => output.write_all(&[0])?,
                SectorData::Available { deleted, bad_crc } => {
                    // Odd record types store literal payloads.
                    let kind = 1 + 2 * u8::from(deleted) + 4 * u8::from(bad_crc);
                    output.write_all(&[kind])?;
                    output.write_all(disk.payload(sector))?;
                }
            }
        }
    }
    Ok(())
}

/// Read the ASCII preamble and then consume complete tracks to EOF.
pub(super) fn read(mut input: impl BufRead) -> io::Result<FloppyDisk> {
    let mut signature = [0; 4];
    input
        .read_exact(&mut signature)
        .map_err(|error| describe_read_error(error, "truncated ImageDisk signature"))?;
    if signature != *b"IMD " {
        return Err(invalid_image("invalid ImageDisk signature"));
    }
    skip_comment(&mut input)?;

    let mut tracks = BTreeMap::new();
    let mut bytes = Vec::new();
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 5];
        input
            .read_exact(&mut header)
            .map_err(|error| describe_read_error(error, "truncated ImageDisk track header"))?;
        let [mode, cylinder, head_flags, count, size_code] = header;
        let head = head_flags & 0x3f;
        if head > 1 {
            return Err(invalid_image(format!(
                "invalid ImageDisk physical head {head}"
            )));
        }
        let location = (cylinder, head);
        if tracks.contains_key(&location) {
            return Err(invalid_image(format!(
                "duplicate ImageDisk track {cylinder}/{head}"
            )));
        }
        let track = read_track(
            &mut input, &mut bytes, mode, cylinder, head_flags, count, size_code,
        )
        .map_err(|error| {
            let kind = if error.kind() == io::ErrorKind::UnexpectedEof {
                io::ErrorKind::InvalidData
            } else {
                error.kind()
            };
            io::Error::new(kind, format!("ImageDisk track {cylinder}/{head}: {error}"))
        })?;
        tracks.insert(location, track);
    }
    if tracks.is_empty() {
        return Err(invalid_image("ImageDisk image contains no tracks"));
    }
    Ok(FloppyDisk::from_tracks(
        bytes,
        tracks,
        ImageFormat::ImageDisk,
    ))
}

fn skip_comment(input: &mut impl BufRead) -> io::Result<()> {
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            return Err(invalid_image("missing ImageDisk comment terminator"));
        }
        if let Some(end) = bytes.iter().position(|&byte| byte == 0x1a) {
            input.consume(end + 1);
            return Ok(());
        }
        let length = bytes.len();
        input.consume(length);
    }
}

fn describe_read_error(error: io::Error, message: &str) -> io::Error {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        invalid_image(message)
    } else {
        error
    }
}

/// The ID maps precede the data records and are indexed in rotational order.
fn read_track(
    input: &mut impl Read,
    bytes: &mut Vec<u8>,
    mode: u8,
    cylinder: u8,
    head_flags: u8,
    count: u8,
    size_code: u8,
) -> io::Result<Track> {
    let encoding = match mode {
        // 300 kbps captures of double-density media translate to the
        // Kaypro's 250 kbps reference rate at 300 RPM.
        1 | 2 => Encoding::Fm,
        4 | 5 => Encoding::Mfm,
        0 | 3 => {
            return Err(invalid_image(
                "500 kbps ImageDisk tracks exceed the Kaypro data rate",
            ));
        }
        _ => return Err(invalid_image(format!("invalid ImageDisk mode {mode}"))),
    };
    let count = usize::from(count);
    let mut ids = vec![0; count];
    let mut cylinders = vec![cylinder; count];
    let mut heads = vec![head_flags & 1; count];
    input.read_exact(&mut ids)?;
    if head_flags & 0x80 != 0 {
        input.read_exact(&mut cylinders)?;
    }
    if head_flags & 0x40 != 0 {
        input.read_exact(&mut heads)?;
    }

    let mut size_codes = vec![size_code; count];
    if size_code == 0xff {
        for code in &mut size_codes {
            let mut encoded = [0; 2];
            input.read_exact(&mut encoded)?;
            let size = u16::from_le_bytes(encoded);
            *code = match size {
                128 => 0,
                256 => 1,
                512 => 2,
                1024 => 3,
                _ => {
                    return Err(invalid_image(format!(
                        "unsupported WD1793 sector length {size}"
                    )));
                }
            };
        }
    } else if size_code > 3 {
        return Err(invalid_image(format!(
            "unsupported WD1793 sector size code {size_code}"
        )));
    }

    let mut sectors = Vec::with_capacity(count);
    for index in 0..count {
        let id = SectorId {
            cylinder: cylinders[index],
            head: heads[index],
            number: ids[index],
            size_code: size_codes[index],
        };
        let start = bytes.len();
        bytes.resize(start + id.len(), 0);
        let data = read_sector(input, &mut bytes[start..])?;
        sectors.push(Sector::new(id, start, data));
    }
    Track::new(encoding, sectors)
}

fn read_sector(input: &mut impl Read, payload: &mut [u8]) -> io::Result<SectorData> {
    let mut record = [0];
    input.read_exact(&mut record)?;
    let kind = record[0];
    match kind {
        0 => return Ok(SectorData::Unavailable),
        1 | 3 | 5 | 7 => input.read_exact(payload)?,
        2 | 4 | 6 | 8 => {
            let mut fill = [0];
            input.read_exact(&mut fill)?;
            payload.fill(fill[0]);
        }
        _ => {
            return Err(invalid_image(format!(
                "invalid ImageDisk sector record {kind}"
            )));
        }
    }
    Ok(SectorData::Available {
        deleted: matches!(kind, 3 | 4 | 7 | 8),
        bad_crc: kind >= 5,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_image_disk_data_record_type() {
        let mut image = b"IMD 1.18: 01/01/2000 00:00:00\r\n\x1a".to_vec();
        image.extend([5, 4, 0, 9, 0]);
        image.extend(0..=8);
        for kind in 0..=8 {
            image.push(kind);
            let length = if kind == 0 {
                0
            } else if kind % 2 == 0 {
                1
            } else {
                128
            };
            image.resize(image.len() + length, kind);
        }
        let disk = FloppyDisk::from_imd(&image).unwrap();
        let track = disk.track(4, 0).unwrap();
        assert!(matches!(track.sector(0).data, SectorData::Unavailable));
        for kind in 1..=8 {
            let sector = track.sector(kind);
            let SectorData::Available { deleted, bad_crc } = sector.data else {
                panic!("sector {kind} should be available");
            };
            assert_eq!(deleted, matches!(kind, 3 | 4 | 7 | 8));
            assert_eq!(bad_crc, kind >= 5);
            assert_eq!(disk.payload(sector), &[kind as u8; 128]);
        }
    }

    #[test]
    fn export_preserves_writes_and_controller_visible_track_fields() {
        let mut image = b"IMD 1.18: 01/01/2000 00:00:00\r\n\x1a".to_vec();
        // Out-of-order IDs with cylinder, head and size maps on side one.
        image.extend([5, 4, 0xc1, 3, 0xff]);
        image.extend([7, 1, 4, 4, 20, 4, 0, 3, 1]);
        image.extend([128, 0, 0, 1, 0, 2]);
        image.extend([0, 4, 0x33, 6, 0xc9]);
        image.extend([2, 5, 0, 1, 0, 3, 8, 0x17]);
        let mut disk = FloppyDisk::from_imd(&image).unwrap();
        disk.write_sector(4, 1, 1, &[0xa5; 256], true);

        let mut saved = Vec::new();
        disk.write_imd(&mut saved).unwrap();
        let remounted = FloppyDisk::from_imd(&saved).unwrap();
        assert_eq!(remounted.as_bytes(), disk.as_bytes());
        for (cylinder, head) in [(4, 1), (5, 0)] {
            assert_eq!(
                remounted.read_track(remounted.track(cylinder, head).unwrap()),
                disk.read_track(disk.track(cylinder, head).unwrap()),
            );
        }
        assert!(!remounted.has_changes());
    }

    #[test]
    fn rejects_malformed_and_incompatible_images() {
        let header = b"IMD 1.18: 01/01/2000 00:00:00\r\n\x1a";
        let cases: &[(&[u8], &str)] = &[
            (&[], "contains no tracks"),
            (&[5, 0], "truncated ImageDisk track header"),
            (&[3, 0, 0, 1, 0], "500 kbps"),
            (&[6, 0, 0, 1, 0], "invalid ImageDisk mode"),
            (&[5, 0, 2, 1, 0], "invalid ImageDisk physical head"),
            (&[5, 0, 0xc0, 1, 0, 1], "ImageDisk track 0/0"),
            (
                &[5, 0, 0, 1, 0xff, 1, 0, 8],
                "unsupported WD1793 sector length",
            ),
            (&[5, 0, 0, 1, 0, 1, 9], "invalid ImageDisk sector record"),
            (&[5, 0, 0, 1, 0, 1, 2], "ImageDisk track 0/0"),
            (
                &[5, 0, 0, 1, 0, 1, 0, 5, 0, 0, 1, 0, 1, 0],
                "duplicate ImageDisk track",
            ),
        ];
        for &(body, expected) in cases {
            let image = [header.as_slice(), body].concat();
            let error = FloppyDisk::from_imd(&image).err().expect("invalid image");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains(expected), "{error}");
        }
        let error = FloppyDisk::from_imd(&header[..header.len() - 1])
            .err()
            .unwrap();
        assert!(error.to_string().contains("comment terminator"));
    }
}
