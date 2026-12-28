//! Exercise controller deadlines and data transfers without relying on firmware.

use super::*;
use crate::floppy::disk::{SECTOR_BYTES, SECTORS};

const BYTE_CLOCKS: u64 = 32;
const TRACK_BYTES: usize = 6_250;

fn controller() -> Wd1793 {
    let mut controller = Wd1793::new();
    controller.set_latch(0xd4); // Drive 0, head 0, MFM, motor on.
    controller.release_reset();
    controller.tick();
    assert!(controller.intrq());
    assert_eq!(controller.read_register(0), 0x04);
    assert_eq!(controller.read_register(2), 1);
    controller
}

fn clock_until(controller: &mut Wd1793, limit: u64, ready: impl Fn(&Wd1793) -> bool) {
    for _ in 0..limit {
        if ready(controller) {
            return;
        }
        controller.tick();
    }
    assert!(
        ready(controller),
        "controller did not reach the expected state"
    );
}

#[test]
fn seek_times_steps_and_restore_uses_the_physical_track_zero_sensor() {
    let mut fdc = controller();
    fdc.write_register(3, 2);
    fdc.write_register(0, 0x10);
    assert_eq!(fdc.status() & 1, 1);
    clock_until(&mut fdc, 12_001, Wd1793::intrq);
    assert_eq!(fdc.time, 12_002);
    assert_eq!(fdc.read_register(1), 2);
    assert_eq!(fdc.read_register(0), 0);

    fdc.write_register(0, 0x60); // Step out, leave the track register alone.
    clock_until(&mut fdc, 6_001, Wd1793::intrq);
    assert_eq!(fdc.cylinder, 1);
    assert_eq!(fdc.read_register(1), 2);

    fdc.write_register(0, 0x01); // Restore at 12 ms/step.
    clock_until(&mut fdc, 12_001, Wd1793::intrq);
    assert_eq!(fdc.read_register(1), 0);
    assert_eq!(fdc.read_register(0), 4);
    assert!(!fdc.intrq());
}

#[test]
fn force_interrupt_aborts_busy_commands_and_can_wait_for_index() {
    let mut fdc = controller();
    fdc.write_register(0, 0xc0);
    fdc.write_register(0, 0xe0); // Ignored while searching for an ID.
    assert_eq!(fdc.command, 0xc0);
    for _ in 0..REVOLUTION {
        fdc.tick();
    }
    assert_eq!(fdc.status(), 1); // READY is high even with no disk or index.
    fdc.write_register(0, 0xd8);
    assert_eq!(fdc.read_register(0), 0);
    assert!(fdc.intrq()); // Immediate force stays asserted until D0.
    fdc.write_register(0, 0xd0);
    assert!(!fdc.intrq());

    fdc.insert_disk(FloppyDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap());
    fdc.write_register(0, 0xd4);
    clock_until(&mut fdc, REVOLUTION, Wd1793::intrq);
    assert_eq!(fdc.phase, 0);
    assert_eq!(fdc.read_register(0), 0x26); // Head loaded, index and track zero.
    assert!(!fdc.intrq());
}

#[test]
fn reads_head_one_with_side_zero_ids_and_times_out_on_side_mismatch() {
    let mut fdc = controller();
    let mut raw = vec![0; IMAGE_BYTES];
    let offset = usize::from(SECTORS) * SECTOR_BYTES;
    raw[offset..offset + SECTOR_BYTES].fill(0x5a);
    fdc.insert_disk(FloppyDisk::from_bytes(raw).unwrap());
    fdc.set_latch(0xd0); // Side select low chooses physical head 1.
    fdc.write_register(2, 10);
    fdc.write_register(0, 0x82); // Enable side compare with S = 0.
    clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
    for _ in 0..SECTOR_BYTES {
        assert_eq!(fdc.status() & 3, 3);
        assert_eq!(fdc.read_register(3), 0x5a);
        assert!(!fdc.drq());
        for _ in 0..BYTE_CLOCKS {
            fdc.tick();
        }
    }
    clock_until(&mut fdc, 2 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), 0);

    fdc.write_register(0, 0x8a); // The physical side is 1, but S must match ID side 0.
    clock_until(&mut fdc, 4 * REVOLUTION, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), RECORD_NOT_FOUND);
}

#[test]
fn missed_read_byte_sets_lost_data_and_overwrites_the_register() {
    let mut fdc = controller();
    let mut raw = vec![0; IMAGE_BYTES];
    raw[..2].copy_from_slice(&[0x46, 0x81]);
    fdc.insert_disk(FloppyDisk::from_bytes(raw).unwrap());
    fdc.write_register(2, 0);
    fdc.write_register(0, 0x80);
    clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
    fdc.write_register(3, 0);
    assert!(fdc.drq()); // A data write cannot acknowledge a read request.
    for _ in 0..BYTE_CLOCKS {
        fdc.tick();
    }
    assert_eq!(fdc.status(), 0x07);
    assert_eq!(fdc.read_register(3), 0x81);
}

#[test]
fn eject_stops_an_active_transfer_before_another_disk_is_inserted() {
    let mut fdc = controller();
    fdc.insert_disk(FloppyDisk::from_bytes(vec![0x11; IMAGE_BYTES]).unwrap());
    fdc.write_register(2, 0);
    fdc.write_register(0, 0x80);
    clock_until(&mut fdc, REVOLUTION, Wd1793::drq);

    assert_eq!(fdc.eject_disk().unwrap().as_bytes()[0], 0x11);
    assert!(fdc.disk().is_none());
    assert!(!fdc.drq());
    assert!(fdc.intrq());
    assert_eq!(fdc.read_register(0), RECORD_NOT_FOUND);

    fdc.insert_disk(FloppyDisk::from_bytes(vec![0x22; IMAGE_BYTES]).unwrap());
    fdc.write_register(0, 0x80);
    clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
    assert_eq!(fdc.read_register(3), 0x22);
}

#[test]
fn replacing_media_aborts_commands_waiting_for_head_settle() {
    for command in [0x84, 0xa4, 0x04] {
        let mut fdc = controller();
        fdc.insert_disk(FloppyDisk::from_bytes(vec![0x11; IMAGE_BYTES]).unwrap());
        fdc.write_register(2, 0);
        fdc.write_register(0, command);
        if command == 0x04 {
            fdc.tick(); // Restore at track zero proceeds to verify settling.
        }
        assert!(matches!(fdc.state, State::Settle(_)));
        fdc.insert_disk(FloppyDisk::from_bytes(vec![0x22; IMAGE_BYTES]).unwrap());
        assert!(fdc.intrq(), "command {command:02x}");
        assert!(!fdc.drq());
        assert_eq!(fdc.read_register(0) & RECORD_NOT_FOUND, RECORD_NOT_FOUND);
        for _ in 0..2 * REVOLUTION {
            fdc.tick();
        }
        assert!(!fdc.drq());
        let disk = fdc.disk().unwrap();
        assert!(!disk.has_changes());
        assert!(disk.as_bytes().iter().all(|&byte| byte == 0x22));

        fdc.write_register(0, 0x80);
        clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
        assert_eq!(fdc.read_register(3), 0x22);
    }
}

#[test]
fn media_change_does_not_abort_positioning_or_initial_insertion() {
    let mut fdc = controller();
    fdc.write_register(2, 0);
    fdc.write_register(0, 0x84);
    fdc.insert_disk(FloppyDisk::from_bytes(vec![0x22; IMAGE_BYTES]).unwrap());
    assert!(!fdc.intrq());
    clock_until(&mut fdc, 2 * REVOLUTION, Wd1793::drq);
    assert_eq!(fdc.read_register(3), 0x22);

    fdc.write_register(0, 0xd0);
    fdc.write_register(0, 0x50); // Step in with track update, no verify.
    assert!(matches!(fdc.state, State::Position(_)));
    fdc.insert_disk(FloppyDisk::from_bytes(vec![0x33; IMAGE_BYTES]).unwrap());
    assert!(!fdc.intrq());
    clock_until(&mut fdc, 6_002, Wd1793::intrq);
    assert_eq!(fdc.cylinder, 1);
    assert_eq!(fdc.read_register(1), 1);
}

#[test]
fn writes_a_deleted_sector_and_honors_the_first_byte_deadline_and_write_protect() {
    let mut fdc = controller();
    fdc.insert_disk(FloppyDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap());
    fdc.write_register(2, 0);
    fdc.write_register(0, 0xa0);
    clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
    fdc.read_register(3);
    assert!(fdc.drq()); // A data read cannot acknowledge a write request.
    clock_until(&mut fdc, 22 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), LOST_DATA);
    assert_eq!(fdc.disk().unwrap().as_bytes()[0], 0);
    assert!(!fdc.disk().unwrap().has_changes());

    fdc.write_register(0, 0xa1);
    for index in 0..SECTOR_BYTES {
        clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
        // Later missed bytes are written as zero without aborting the record.
        if index != 1 {
            fdc.write_register(3, 0xa5);
        } else {
            for _ in 0..BYTE_CLOCKS {
                fdc.tick();
            }
        }
    }
    clock_until(&mut fdc, 4 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), LOST_DATA);
    let disk = fdc.disk().unwrap();
    assert!(disk.has_changes());
    let sector = disk.track(0, 0).unwrap().sector(0);
    let payload = disk.payload(sector);
    assert_eq!(payload[..4], [0xa5, 0, 0xa5, 0xa5]);
    assert!(matches!(
        sector.data,
        SectorData::Available {
            deleted: true,
            bad_crc: false
        }
    ));
    assert!(!disk.can_write_raw());
    assert!(disk.write_raw(std::io::sink()).is_err());
    fdc.mark_disk_saved();
    assert!(!fdc.disk().unwrap().has_changes());

    let mut protected = FloppyDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap();
    protected.set_write_protected(true);
    let original = fdc.insert_disk(protected).unwrap();
    assert_eq!(original.as_bytes()[0], 0xa5);
    fdc.write_register(0, 0xa0);
    clock_until(&mut fdc, 1, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), WRITE_PROTECT);
    assert!(!fdc.drq());
}

#[test]
fn formats_a_canonical_track_and_reads_it_back_until_index() {
    let mut fdc = controller();
    fdc.insert_disk(FloppyDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap());

    // Supply F5/F6 sync and F7 CRC tokens rather than literal generated bytes.
    let mut format = vec![0x4e; 80];
    format.extend([0; 12]);
    format.extend([0xf6, 0xf6, 0xf6, 0xfc]);
    format.extend([0x4e; 32]);
    for ordinal in 0..SECTORS {
        format.extend([0; 12]);
        format.extend([0xf5, 0xf5, 0xf5, 0xfe, 0, 0, ordinal, 2, 0xf7]);
        format.extend([0x4e; 22]);
        format.extend([0; 12]);
        format.extend([0xf5, 0xf5, 0xf5, 0xfb]);
        format.extend([ordinal + 0x40; SECTOR_BYTES]);
        format.push(0xf7);
        format.extend([0x4e; 32]);
    }
    format.resize(TRACK_BYTES - usize::from(SECTORS) * 2, 0x4e);

    fdc.write_register(0, 0xf0);
    for byte in format {
        clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
        fdc.write_register(3, byte);
    }
    clock_until(&mut fdc, 2 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.phase, 0);
    assert_eq!(fdc.read_register(0), 0);
    for ordinal in 0..SECTORS {
        let disk = fdc.disk().unwrap();
        let sector = disk.track(0, 0).unwrap().sector(usize::from(ordinal));
        let payload = disk.payload(sector);
        assert_eq!(payload, &[ordinal + 0x40; SECTOR_BYTES]);
    }

    fdc.write_register(0, 0xe0);
    let mut decoded = Vec::new();
    clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
    let start = fdc.time;
    while !fdc.intrq() {
        if fdc.drq() {
            decoded.push(fdc.read_register(3));
        }
        fdc.tick();
    }
    assert_eq!(fdc.time - start, REVOLUTION);
    assert_eq!(decoded.len(), TRACK_BYTES);
    assert_eq!(decoded[128 + Encoding::Mfm.data_start()], 0x40);
    assert_eq!(fdc.read_register(0), 0);
}

#[test]
fn rejects_extra_or_invalid_format_ids_without_mutating_the_disk() {
    // A trailing ID, an ID displaced by another, and an invalid ID must all
    // reject the entire operation, even when ten complete sectors follow.
    for variant in 0..6 {
        let case = variant % 3;
        let dirty = variant >= 3;
        let mut disk = FloppyDisk::from_bytes(vec![0x22; IMAGE_BYTES]).unwrap();
        if dirty {
            disk.write_sector(0, 0, 0, &[0x33; SECTOR_BYTES], false);
        }
        let original = disk.as_bytes().to_vec();
        let mut fdc = controller();
        fdc.insert_disk(disk);
        let mut format = vec![0x4e; 128];
        let extra = [
            0xf5,
            0xf5,
            0xf5,
            0xfe,
            0,
            0,
            if case == 2 { 99 } else { 0 },
            2,
            0xf7,
        ];
        if case != 0 {
            format.extend(extra);
        }
        for ordinal in 0..SECTORS {
            format.extend([0; 12]);
            format.extend([0xf5, 0xf5, 0xf5, 0xfe, 0, 0, ordinal, 2, 0xf7]);
            format.extend([0x4e; 22]);
            format.extend([0; 12]);
            format.extend([0xf5, 0xf5, 0xf5, 0xf8]);
            format.extend([ordinal + 0x40; SECTOR_BYTES]);
            format.push(0xf7);
            format.extend([0x4e; 32]);
        }
        if case == 0 {
            format.extend(extra);
        }
        format.resize(TRACK_BYTES - usize::from(SECTORS) * 2 - 1, 0x4e);
        fdc.write_register(0, 0xf0);
        for byte in format {
            clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
            fdc.write_register(3, byte);
        }
        clock_until(&mut fdc, 2 * BYTE_CLOCKS, Wd1793::intrq);
        assert_eq!(fdc.read_register(0), DELETED_OR_WRITE_FAULT, "case {case}");
        let disk = fdc.disk().unwrap();
        assert_eq!(disk.has_changes(), dirty, "variant {variant}");
        assert_eq!(disk.as_bytes(), original, "case {case}");
        assert!(disk.can_write_raw(), "case {case}");
        let ids: Vec<_> = disk
            .track(0, 0)
            .unwrap()
            .sectors()
            .iter()
            .map(|sector| sector.id.number)
            .collect();
        assert_eq!(ids, (0..SECTORS).collect::<Vec<_>>(), "case {case}");
    }
}

#[test]
fn formatted_interleave_writes_back_as_imd_and_survives_remount() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("floppy.img");
    std::fs::write(&path, vec![0; IMAGE_BYTES]).unwrap();
    let mut fdc = controller();
    fdc.insert_disk(FloppyDisk::mount(&path).unwrap());
    let order = [0, 5, 1, 6, 2, 7, 3, 8, 4, 9];
    let mut format = vec![0x4e; 128];
    for ordinal in order {
        format.extend([0; 12]);
        format.extend([0xf5, 0xf5, 0xf5, 0xfe, 0, 0, ordinal, 2, 0xf7]);
        format.extend([0x4e; 22]);
        format.extend([0; 12]);
        format.extend([0xf5, 0xf5, 0xf5, 0xfb]);
        format.extend([0; SECTOR_BYTES]);
        format.push(0xf7);
        format.extend([0x4e; 32]);
    }
    format.resize(TRACK_BYTES - usize::from(SECTORS) * 2, 0x4e);
    fdc.write_register(0, 0xf0);
    for byte in format {
        clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
        fdc.write_register(3, byte);
    }
    clock_until(&mut fdc, 2 * BYTE_CLOCKS, Wd1793::intrq);
    let disk = fdc.disk().unwrap();
    assert!(disk.has_changes());
    assert!(!disk.can_write_raw());
    assert!(disk.write_raw(std::io::sink()).is_err());
    let mut image = Vec::new();
    disk.write_imd(&mut image).unwrap();
    fdc.disk_mut().unwrap().flush_image().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), image);
    let remounted = FloppyDisk::load(&path).unwrap();
    let actual: Vec<_> = remounted
        .track(0, 0)
        .unwrap()
        .sectors()
        .iter()
        .map(|s| s.id.number)
        .collect();
    assert_eq!(actual, order);
    assert!(remounted.can_format(0, 0));

    let disk = fdc.disk_mut().unwrap();
    disk.write_sector(0, 0, 1, &[0x42; SECTOR_BYTES], true);
    disk.flush_image().unwrap();
    let reopened = FloppyDisk::load(&path).unwrap();
    let sector = reopened.track(0, 0).unwrap().sector(1);
    assert_eq!(reopened.payload(sector), &[0x42; SECTOR_BYTES]);
    assert!(matches!(
        sector.data,
        SectorData::Available { deleted: true, .. }
    ));
}

#[test]
fn multiple_read_advances_the_sector_register_and_reports_the_missing_record() {
    let mut fdc = controller();
    let mut raw = vec![0; IMAGE_BYTES];
    raw[8 * SECTOR_BYTES..9 * SECTOR_BYTES].fill(0x12);
    raw[9 * SECTOR_BYTES..10 * SECTOR_BYTES].fill(0x34);
    fdc.insert_disk(FloppyDisk::from_bytes(raw).unwrap());
    fdc.write_register(2, 8);
    fdc.write_register(0, 0x90);
    for (sector, expected) in [(8, 0x12), (9, 0x34)] {
        clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
        assert_eq!(fdc.read_register(2), sector);
        for _ in 0..SECTOR_BYTES {
            clock_until(&mut fdc, BYTE_CLOCKS, Wd1793::drq);
            assert_eq!(fdc.read_register(3), expected);
        }
    }
    clock_until(&mut fdc, 4 * REVOLUTION, Wd1793::intrq);
    assert_eq!(fdc.read_register(2), 10);
    assert_eq!(fdc.read_register(0), RECORD_NOT_FOUND);
}

/// Read a whole stream and verify the density's byte interval.
fn read_stream(fdc: &mut Wd1793, length: usize, byte_clocks: u64) -> Vec<u8> {
    // A command issued just after Read Address may wait through another
    // revolution and the gap after the newly matched ID.
    clock_until(fdc, REVOLUTION + 43 * byte_clocks, Wd1793::drq);
    let first = fdc.time;
    (0..length)
        .map(|index| {
            clock_until(fdc, byte_clocks, Wd1793::drq);
            assert_eq!(fdc.time, first + index as u64 * byte_clocks);
            fdc.read_register(3)
        })
        .collect()
}

#[test]
fn imd_preserves_mapped_address_fields_interleave_and_sector_status() {
    let mut fdc = controller();
    let mut image = b"IMD 1.18: 01/01/2000 00:00:00\r\nSynthetic media\r\n\x1a".to_vec();
    image.extend([4, 0, 0xc1, 3, 0xff]); // 300 kbps MFM, physical track 0/1.
    image.extend([18, 10, 14]); // Rotational order, independent of numeric ID.
    image.extend([7, 7, 7]); // Mapped ID cylinders.
    image.extend([0, 1, 0]); // Mapped ID heads.
    image.extend([128, 0, 0, 1, 128, 0]); // Per-sector sizes, little-endian.
    image.extend([8, 0xa5, 1]); // Deleted, bad CRC, compressed; then normal literal.
    image.extend(0..=255);
    image.push(0); // The third sector has an ID but no readable data.
    fdc.insert_disk(FloppyDisk::from_imd(&image).unwrap());
    fdc.set_latch(0xd0); // Read physical head 1.

    for address in [[7, 0, 18, 0, 0xed, 0x20], [7, 1, 10, 1, 0x40, 0xeb]] {
        fdc.write_register(0, 0xc0);
        assert_eq!(read_stream(&mut fdc, 6, BYTE_CLOCKS), address);
        clock_until(&mut fdc, BYTE_CLOCKS, Wd1793::intrq);
        assert_eq!(fdc.read_register(2), 7);
        assert_eq!(fdc.read_register(0), 0);
    }

    fdc.write_register(1, 7);
    fdc.write_register(2, 10);
    fdc.write_register(0, 0x8a); // Enable side comparison with ID head 1.
    assert_eq!(
        read_stream(&mut fdc, 256, BYTE_CLOCKS),
        (0..=255).collect::<Vec<_>>()
    );
    clock_until(&mut fdc, 3 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), 0);

    fdc.write_register(2, 18);
    fdc.write_register(0, 0x92); // A bad CRC also terminates a multiple-record read.
    assert_eq!(read_stream(&mut fdc, 128, BYTE_CLOCKS), [0xa5; 128]);
    for _ in 0..2 * BYTE_CLOCKS - 1 {
        fdc.tick();
    }
    assert_eq!(fdc.status(), 1); // BUSY stays set while the CRC is shifting in.
    assert!(!fdc.intrq());
    fdc.tick();
    assert!(fdc.intrq());
    assert_eq!(fdc.read_register(2), 18);
    assert_eq!(fdc.read_register(0), CRC_ERROR | DELETED_OR_WRITE_FAULT);

    fdc.write_register(2, 14);
    fdc.write_register(0, 0x82);
    clock_until(&mut fdc, REVOLUTION, |fdc| {
        matches!(fdc.state, State::MissingDataMark)
    });
    let id_end = fdc.time;
    clock_until(&mut fdc, 43 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.time - id_end, 43 * BYTE_CLOCKS);
    assert_eq!(fdc.read_register(0), RECORD_NOT_FOUND);
    assert!(!fdc.drq());

    // Writing an existing ID replaces unavailable data in the mounted image.
    fdc.write_register(0, 0xa2);
    for _ in 0..128 {
        clock_until(&mut fdc, REVOLUTION, Wd1793::drq);
        fdc.write_register(3, 0x7e);
    }
    clock_until(&mut fdc, 4 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), 0);
    fdc.write_register(0, 0x82);
    assert_eq!(read_stream(&mut fdc, 128, BYTE_CLOCKS), [0x7e; 128]);
    clock_until(&mut fdc, 3 * BYTE_CLOCKS, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), 0);
}

#[test]
fn imd_single_density_tracks_require_fm_and_use_64_clock_bytes() {
    let mut fdc = controller();
    let mut image = b"IMD 1.18: 01/01/2000 00:00:00\r\n\x1a".to_vec();
    image.extend([2, 0, 0, 1, 0, 1, 2, 0xe5]); // One 128-byte FM sector.
    fdc.insert_disk(FloppyDisk::from_imd(&image).unwrap());
    fdc.write_register(0, 0xc0);
    clock_until(&mut fdc, 4 * REVOLUTION, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), RECORD_NOT_FOUND);
    assert!(!fdc.drq());

    fdc.set_latch(0xf4); // Select single density without changing drive or head.
    let fm_clocks = Encoding::Fm.byte_clocks();
    fdc.write_register(0, 0xc0);
    assert_eq!(
        read_stream(&mut fdc, 6, fm_clocks),
        [0, 0, 1, 0, 0xd2, 0xc3]
    );
    clock_until(&mut fdc, fm_clocks, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), 0);

    fdc.write_register(2, 1);
    fdc.write_register(0, 0x80);
    let command_edge = fdc.time;
    clock_until(&mut fdc, REVOLUTION + 30 * fm_clocks, Wd1793::drq);
    // Read Address already passed the ID. Read Sector waits for its next
    // appearance, plus the gap, sync field and data mark in single density.
    assert_eq!(fdc.time - command_edge, REVOLUTION + 18 * fm_clocks);
    assert_eq!(read_stream(&mut fdc, 128, fm_clocks), [0xe5; 128]);
    clock_until(&mut fdc, 3 * fm_clocks, Wd1793::intrq);
    assert_eq!(fdc.read_register(0), 0);
}
