//! Exercise the WD1002-HDO task file, reset, and sector-buffer deadlines.

use super::*;

const READY: u8 = STATUS_READY | STATUS_SEEK_COMPLETE;
const SELECT_512: u8 = 0xa8;

fn controller(image: Vec<u8>) -> Wd1002 {
    let mut controller = Wd1002::new();
    controller.insert_disk(WinchesterDisk::from_bytes(image).unwrap());
    controller.set_reset(false, 0);
    controller.tick(DIAGNOSTIC_EDGES);
    assert_eq!(controller.read_register(7, DIAGNOSTIC_EDGES), 0);
    controller.write_register(6, SELECT_512, DIAGNOSTIC_EDGES);
    controller
}

/// Drive the same absolute edge counter as the 81-180 board.
fn advance_busy(controller: &mut Wd1002) -> u64 {
    let Phase::Busy { until, .. } = controller.phase else {
        panic!("expected a scheduled Winchester operation");
    };
    controller.tick(until - 1);
    assert_eq!(controller.status(), STATUS_BUSY);
    controller.tick(until);
    until
}

#[test]
fn reset_diagnostics_keep_media_and_discard_an_incomplete_write() {
    let mut controller = controller(vec![0x4d; IMAGE_BYTES]);
    let now = DIAGNOSTIC_EDGES;
    controller.write_register(7, 0x30, now);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    controller.write_register(0, 0xa3, now + 1);

    controller.set_reset(true, now + 2);
    assert_eq!(controller.status(), STATUS_BUSY);
    assert!(!controller.intrq());
    controller.set_reset(false, now + 3);
    controller.write_register(6, SELECT_512, now + 4);
    let now = advance_busy(&mut controller);
    assert_eq!(controller.status(), 0); // Reset discarded the SDH write.
    assert!(controller.intrq());
    assert_eq!(controller.read_register(7, now), 0);
    assert!(!controller.intrq());
    assert_eq!(controller.read_register(1, now), 0);
    assert_eq!(controller.disk().unwrap().as_bytes()[0], 0x4d);
}

#[test]
fn restore_and_seek_use_the_10_bit_cylinder_task_file() {
    let mut controller = controller(vec![0; IMAGE_BYTES]);
    let now = DIAGNOSTIC_EDGES;
    controller.write_register(4, 0x31, now);
    controller.write_register(5, 0xfd, now); // Only the low two bits are latched.
    assert_eq!(controller.read_register(5, now), 1);
    controller.write_register(7, 0x71, now); // 0.5 ms per step.
    assert_eq!(
        advance_busy(&mut controller),
        now + 305 * (EDGES_PER_MS / 2) + SECTOR_EDGES
    );
    assert_eq!(controller.cylinder, 305);
    assert_eq!(controller.status(), READY);
    controller.write_register(7, 0x10, now + DIAGNOSTIC_EDGES);
    let now = advance_busy(&mut controller);
    assert_eq!(controller.cylinder, 0);
    assert_eq!(controller.read_register(4, now), 0);
    assert_eq!(controller.read_register(5, now), 0);
}

#[test]
fn programmed_read_raises_drq_for_the_full_addressed_sector() {
    let index = WinchesterDisk::sector_index(305, 3, 16).unwrap();
    assert_eq!(index * SECTOR_BYTES, IMAGE_BYTES - SECTOR_BYTES);
    let mut image = vec![0; IMAGE_BYTES];
    image[index * SECTOR_BYTES] = 0x61;
    image[IMAGE_BYTES - 1] = 0x4e;
    let mut controller = controller(image);
    let now = DIAGNOSTIC_EDGES;
    controller.write_register(4, 0x31, now);
    controller.write_register(5, 1, now);
    controller.write_register(6, SELECT_512 | 3, now);
    controller.write_register(3, 16, now);
    controller.write_register(7, 0x20, now);
    assert_eq!(controller.read_register(0, now), 0xff);

    let now = advance_busy(&mut controller);
    assert!(controller.intrq());
    assert_eq!(controller.read_register(7, now), READY | STATUS_DRQ);
    assert!(!controller.intrq());
    assert_eq!(controller.read_register(0, now), 0x61);
    for _ in 1..SECTOR_BYTES - 1 {
        assert_eq!(controller.read_register(0, now), 0);
    }
    assert_eq!(controller.read_register(0, now), 0x4e);
    assert_eq!(controller.status(), READY);
    assert_eq!(controller.read_register(0, now), 0xff);
}

#[test]
fn multiple_write_commits_each_full_sector_and_stops_at_the_missing_id() {
    let mut controller = controller(vec![0; IMAGE_BYTES]);
    let now = DIAGNOSTIC_EDGES;
    controller.write_register(2, 0, now); // Zero means 256 sectors.
    controller.write_register(3, 16, now); // Last ID on head zero.
    controller.write_register(7, 0x34, now);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    for _ in 0..SECTOR_BYTES {
        controller.write_register(0, 0xa1, now);
    }
    assert_eq!(controller.disk().unwrap().as_bytes()[16 * SECTOR_BYTES], 0);
    advance_busy(&mut controller);
    assert_eq!(
        controller.disk().unwrap().as_bytes()[16 * SECTOR_BYTES],
        0xa1
    );
    // The next ID is not present on this track. Head one's sector zero stays intact.
    assert_eq!(controller.disk().unwrap().as_bytes()[17 * SECTOR_BYTES], 0);
    let now = advance_busy(&mut controller);
    assert_eq!(controller.read_register(7, now), READY | STATUS_ERROR);
    assert_eq!(controller.read_register(1, now), ERROR_ID_NOT_FOUND);
    assert_eq!(controller.read_register(2, now), 255);
    assert_eq!(controller.read_register(3, now), 17);
}

#[test]
fn multiple_read_interrupts_after_the_last_buffer_drains() {
    let mut image = vec![0x62; IMAGE_BYTES];
    image[..SECTOR_BYTES].fill(0x39);
    let mut controller = controller(image);
    let now = DIAGNOSTIC_EDGES;
    controller.write_register(2, 2, now);
    controller.write_register(7, 0x2c, now);
    let mut now = now;
    for byte in [0x39, 0x62] {
        now = advance_busy(&mut controller);
        assert!(!controller.intrq());
        assert_eq!(controller.status(), READY | STATUS_DRQ);
        for _ in 0..SECTOR_BYTES {
            assert_eq!(controller.read_register(0, now), byte);
        }
    }
    assert!(controller.intrq());
    assert_eq!(controller.read_register(7, now), READY);
    assert!(!controller.intrq());
    assert_eq!(controller.read_register(2, now), 0);
    assert_eq!(controller.read_register(3, now), 2);
}

#[test]
fn format_validates_all_descriptors_before_zeroing_the_track() {
    let mut controller = controller(vec![0xac; IMAGE_BYTES]);
    let mut descriptors = [0; SECTOR_BYTES];
    for (id, pair) in (0..SECTORS).rev().zip(descriptors.as_chunks_mut::<2>().0) {
        pair[0] = if id == 2 { 0x80 } else { 0 };
        pair[1] = id;
    }
    let mut now = DIAGNOSTIC_EDGES;
    for valid in [false, true] {
        descriptors[1] = if valid { 16 } else { 15 }; // Duplicate ID in the first attempt.
        controller.write_register(2, SECTORS, now);
        controller.write_register(7, 0x50, now);
        assert_eq!(controller.status(), READY | STATUS_DRQ);
        for byte in descriptors {
            controller.write_register(0, byte, now);
        }
        now = advance_busy(&mut controller);
        let sector = controller.disk().unwrap().as_bytes()[0];
        if valid {
            assert_eq!(controller.status(), READY);
            assert_eq!(sector, 0);
            assert_eq!(controller.read_register(2, now), 0);
        } else {
            assert_eq!(controller.status(), READY | STATUS_ERROR);
            assert_eq!(sector, 0xac);
        }
    }
    assert_eq!(
        controller.disk().unwrap().as_bytes()[17 * SECTOR_BYTES],
        0xac
    );
    controller.write_register(3, 2, now);
    controller.write_register(7, 0x20, now);
    let now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_ERROR);
    assert_eq!(controller.read_register(1, now), ERROR_BAD_BLOCK);
}
