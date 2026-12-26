//! Synthetic archives exercise compression, sector metadata and malformed input.

use super::*;

// A 128-byte sector of repeated KAY! stored as a literal sector, then
// compressed with the independent retrocompressor 1.0.1 TD0 encoder.
const ADVANCED_IMAGE: &[u8] = &[
    0x74, 0x64, 0x00, 0x00, 0x15, 0x00, 0x00, 0x00, 0x00, 0x01, 0x4c, 0x71, 0xc6, 0xe3, 0x31, 0x08,
    0x30, 0xc6, 0x80, 0x0d, 0x83, 0x70, 0xdd, 0xd7, 0xe6, 0xf9, 0x75, 0xb8, 0xd0, 0x1d, 0xc8, 0x0f,
    0x00, 0x07, 0x16,
];

#[test]
fn reads_advanced_compression_and_rejects_a_truncated_stream() {
    let disk = read(ADVANCED_IMAGE).unwrap();
    assert_eq!(disk.as_bytes(), b"KAY!".repeat(32));
    assert_eq!(disk.track(0, 0).unwrap().sector(0).id.number, 0);
    let error = read(&ADVANCED_IMAGE[..25]).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("truncated"));
}

#[test]
fn preserves_address_order_and_sector_status() {
    let header = [b'T', b'D', 0, 0, 21, 0, 0, COMMENT, 0, 2];
    let mut image = header.to_vec();
    image.extend(checksum(&header).to_le_bytes());
    let comment = [3, 0, 100, 0, 1, 0, 0, 0, b'h', b'i', 0];
    image.extend(checksum(&comment).to_le_bytes());
    image.extend(comment);
    let track = [4, 0, 0x81];
    image.extend(track);
    image.push(checksum(&track) as u8);

    let pairs = [0xa5, 0x5a].repeat(64);
    let mixed = [b"KAY!".as_slice(), &[b'!'; 124]].concat();
    append_sector(&mut image, 9, 6, &pairs, &[1, 64, 0, 0xa5, 0x5a]);
    append_sector(&mut image, 3, 0x20, &[], &[]);
    append_sector(&mut image, 8, MISSING_ID, &pairs, &[1, 64, 0, 0xa5, 0x5a]);
    append_sector(
        &mut image,
        2,
        0,
        &mixed,
        &[2, 0, 4, b'K', b'A', b'Y', b'!', 1, 62, b'!', b'!'],
    );
    image.push(END_OF_TRACKS);

    let disk = read(image.as_slice()).unwrap();
    let physical_track = disk.track(0, 1).unwrap();
    assert!(physical_track.encoding == Encoding::Fm);
    assert_eq!(
        [0, 1, 2].map(|ordinal| physical_track.sector(ordinal).id.number),
        [9, 3, 2]
    );
    assert_eq!(physical_track.sector(0).id.head, 0);
    assert!(matches!(
        physical_track.sector(0).data,
        SectorData::Available {
            deleted: true,
            bad_crc: true
        }
    ));
    assert!(matches!(
        physical_track.sector(1).data,
        SectorData::Unavailable
    ));
    assert_eq!(disk.as_bytes(), [pairs, vec![0; 128], mixed].concat());

    // Damage the stored pattern while leaving the sector checksum intact.
    let last_pattern_byte = image.len() - 2;
    image[last_pattern_byte] ^= 1;
    let error = read(image.as_slice()).err().unwrap();
    assert!(error.to_string().contains("sector 2 checksum"));
}

#[test]
fn track_flags_distinguish_mixed_density_and_keep_legacy_disk_wide_fm() {
    let header = [b'T', b'D', 0, 0, 21, SINGLE_DENSITY, 0, 0, 0, 1];
    let mut image = header.to_vec();
    image.extend(checksum(&header).to_le_bytes());
    let payload = [0x5a; 128];
    let mut record = vec![0];
    record.extend(payload);
    for track in [[1, 0, 0], [1, 1, SINGLE_DENSITY]] {
        image.extend(track);
        image.push(checksum(&track) as u8);
        append_sector(&mut image, 1, 0, &payload, &record);
        if track[1] == 0 {
            let legacy = read([image.as_slice(), &[END_OF_TRACKS]].concat().as_slice()).unwrap();
            assert!(legacy.track(0, 0).unwrap().encoding == Encoding::Fm);
        }
    }
    image.push(END_OF_TRACKS);
    let mixed = read(image.as_slice()).unwrap();
    assert!(mixed.track(0, 0).unwrap().encoding == Encoding::Mfm);
    assert!(mixed.track(1, 0).unwrap().encoding == Encoding::Fm);
}

/// Append a 128-byte sector with a head ID of zero, regardless of physical side.
fn append_sector(image: &mut Vec<u8>, number: u8, flags: u8, data: &[u8], record: &[u8]) {
    image.extend([0, 0, number, 0, flags, checksum(data) as u8]);
    if !record.is_empty() {
        image.extend((record.len() as u16).to_le_bytes());
        image.extend(record);
    }
}
