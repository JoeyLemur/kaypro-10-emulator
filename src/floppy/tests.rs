//! Exercise controller deadlines and data transfers without relying on firmware.

use super::*;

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
    let (payload, deleted) = fdc.disk().unwrap().sector(0, 0, 0);
    assert_eq!(payload[..4], [0xa5, 0, 0xa5, 0xa5]);
    assert!(deleted);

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
        let (payload, _) = fdc.disk().unwrap().sector(0, 0, ordinal);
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
    assert_eq!(decoded[FIRST_ID + DATA_OFFSET], 0x40);
    assert_eq!(fdc.read_register(0), 0);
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
