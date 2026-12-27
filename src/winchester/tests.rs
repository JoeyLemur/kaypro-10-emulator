//! Exercise the WD1002-HDO task file, reset, and sector-buffer deadlines.

use super::*;
use disk::SECTORS;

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
    assert_eq!(controller.read_register(1, now), 1);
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
    let index = WinchesterDisk::track_index(305, 3).unwrap() * usize::from(SECTORS) + 16;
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
fn a_failed_sector_lookup_retains_the_completed_implied_seek() {
    for command in [0x20, 0x30] {
        let mut controller = controller(vec![0; IMAGE_BYTES]);
        let now = DIAGNOSTIC_EDGES;
        controller.write_register(4, 200, now);
        controller.write_register(3, SECTORS, now); // No such ID on the selected track.
        controller.write_register(7, command, now);
        if command == 0x30 {
            for _ in 0..SECTOR_BYTES {
                controller.write_register(0, 0xe5, now);
            }
        }
        let now = advance_busy(&mut controller);
        assert_eq!(controller.read_register(1, now), ERROR_ID_NOT_FOUND);
        assert_eq!(controller.cylinder, 200);

        controller.write_register(4, 201, now);
        controller.write_register(3, 0, now);
        controller.write_register(7, 0x20, now);
        let next = advance_busy(&mut controller);
        assert_eq!(next - now, Wd1002::step_rate(0) + SECTOR_EDGES);
        assert_eq!(controller.status(), READY | STATUS_DRQ);
    }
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
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    for _ in 0..SECTOR_BYTES {
        controller.write_register(0, 0xb2, now);
    }
    let now = advance_busy(&mut controller);
    assert_eq!(controller.read_register(7, now), READY | STATUS_ERROR);
    assert_eq!(controller.read_register(1, now), ERROR_ID_NOT_FOUND);
    assert_eq!(controller.read_register(2, now), 255);
    assert_eq!(controller.read_register(3, now), 17);
}

#[test]
fn invalid_sector_write_requests_all_data_before_reporting_error() {
    for (command, length) in [(0x30, SECTOR_BYTES), (0x32, SECTOR_BYTES + ECC_BYTES)] {
        let mut controller = controller(vec![0x4d; IMAGE_BYTES]);
        let now = DIAGNOSTIC_EDGES;
        controller.write_register(4, 0xff, now);
        controller.write_register(5, 3, now); // Cylinder 1023 is outside the drive.
        controller.write_register(7, command, now);
        assert_eq!(controller.status(), READY | STATUS_DRQ);
        for _ in 0..length {
            controller.write_register(0, 0xa3, now);
        }
        let now = advance_busy(&mut controller);
        assert_eq!(controller.read_register(7, now), READY | STATUS_ERROR);
        assert_eq!(controller.read_register(1, now), ERROR_ID_NOT_FOUND);
        assert_eq!(controller.cylinder, 0);
        assert!(
            controller
                .disk()
                .unwrap()
                .as_bytes()
                .iter()
                .all(|&byte| byte == 0x4d)
        );
    }
}

#[test]
fn write_long_commits_payload_and_bad_ecc_only_after_all_516_bytes() {
    let mut controller = controller(vec![0x4d; IMAGE_BYTES]);
    let mut now = DIAGNOSTIC_EDGES;
    let payload = [0x6d; SECTOR_BYTES];
    let bad_ecc = [0, 1, 1, 1];

    controller.write_register(7, 0x32, now);
    for byte in payload.into_iter().chain(bad_ecc[..3].iter().copied()) {
        controller.write_register(0, byte, now);
    }
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    assert_eq!(controller.disk().unwrap().as_bytes()[0], 0x4d);
    controller.write_register(0, bad_ecc[3], now);
    assert_eq!(controller.status(), STATUS_BUSY);
    assert_eq!(controller.disk().unwrap().as_bytes()[0], 0x4d);
    assert!(!controller.disk().unwrap().has_changes());
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY);
    assert!(controller.intrq());
    assert!(controller.disk().unwrap().has_changes());
    assert_eq!(
        &controller.disk().unwrap().as_bytes()[..SECTOR_BYTES],
        &payload
    );
    controller.mark_disk_saved();
    assert!(!controller.disk().unwrap().has_changes());
    assert_eq!(controller.status(), READY);
    assert!(controller.intrq());

    let mut saved = Vec::new();
    controller.disk().unwrap().write_image(&mut saved).unwrap();
    let remounted = WinchesterDisk::read_image(saved.as_slice()).unwrap();
    assert!(!remounted.has_changes());
    let mut saved_again = Vec::new();
    remounted.write_image(&mut saved_again).unwrap();
    assert!(saved == saved_again);
    controller.insert_disk(remounted);
    controller.write_register(7, 0x20, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ | STATUS_ERROR);
    assert_eq!(controller.read_register(1, now), ERROR_UNCORRECTABLE);
    assert_eq!(controller.read_register(0, now), payload[0]);

    // The data field can be repaired by a normal write despite its bad ECC.
    controller.write_register(7, 0x30, now);
    for byte in payload {
        controller.write_register(0, byte, now);
    }
    now = advance_busy(&mut controller);
    assert!(controller.disk().unwrap().has_changes());
    controller.write_register(7, 0x20, now);
    advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    saved.clear();
    controller.disk().unwrap().write_image(&mut saved).unwrap();
    assert_eq!(saved.len(), IMAGE_BYTES);
}

#[test]
fn multiple_write_long_checks_good_ecc_and_discards_partial_sector_on_reset() {
    let mut controller = controller(vec![0x4d; IMAGE_BYTES]);
    let mut now = DIAGNOSTIC_EDGES;
    controller.write_register(2, 2, now);
    controller.write_register(7, 0x36, now);
    // Independent polynomial division over A1 F8 and 512 zero bytes.
    for byte in [0; SECTOR_BYTES]
        .into_iter()
        .chain([0x15, 0xcf, 0xe3, 0xa9])
    {
        controller.write_register(0, byte, now);
    }
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    assert_eq!(controller.read_register(2, now), 1);
    assert_eq!(controller.read_register(3, now), 1);
    for _ in 0..SECTOR_BYTES {
        controller.write_register(0, 0xa5, now);
    }
    controller.set_reset(true, now);
    controller.set_reset(false, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.disk().unwrap().as_bytes()[SECTOR_BYTES], 0x4d);

    controller.write_register(6, SELECT_512, now);
    controller.write_register(7, 0x20, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    assert_eq!(controller.read_register(0, now), 0);
}

#[test]
fn normal_read_corrects_a_burst_without_changing_a_read_long_result() {
    let mut controller = controller(vec![0; IMAGE_BYTES]);
    let mut now = DIAGNOSTIC_EDGES;
    let generated = [0x15, 0xcf, 0xe3, 0xa9];
    controller.write_register(7, 0x22, now);
    now = advance_busy(&mut controller);
    for expected in [0; SECTOR_BYTES].into_iter().chain(generated) {
        assert_eq!(controller.read_register(0, now), expected);
    }
    assert_eq!(controller.status(), READY);

    // A five-bit burst crossing a byte boundary with the original check bytes.
    let mut damaged = [0; SECTOR_BYTES];
    damaged[31] = 0x03;
    damaged[32] = 0xa0;
    controller.write_register(7, 0x32, now);
    for byte in damaged.into_iter().chain(generated) {
        controller.write_register(0, byte, now);
    }
    now = advance_busy(&mut controller);
    controller.write_register(7, 0x20, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ | STATUS_CORRECTED);
    assert_eq!(controller.read_register(1, now), 0);
    for _ in 0..SECTOR_BYTES {
        assert_eq!(controller.read_register(0, now), 0);
    }
    assert_eq!(controller.status(), READY | STATUS_CORRECTED);

    controller.write_register(7, 0x22, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    for expected in damaged.into_iter().chain(generated) {
        assert_eq!(controller.read_register(0, now), expected);
    }
    assert_eq!(controller.status(), READY);
}

#[test]
fn formatter_can_switch_a_track_between_256_and_512_byte_sectors() {
    let mut controller = controller(vec![0x4d; IMAGE_BYTES]);
    let mut now = DIAGNOSTIC_EDGES;
    controller.write_register(6, 0x88, now);
    controller.write_register(2, 32, now);
    controller.write_register(7, 0x50, now);
    let mut descriptors = [0; 256];
    for (id, pair) in (0..32).zip(descriptors.as_chunks_mut::<2>().0) {
        pair[0] = if id == 28 { 0x80 } else { 0 };
        pair[1] = id;
    }
    for byte in descriptors {
        controller.write_register(0, byte, now);
    }
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY);
    controller.write_register(3, 31, now);
    controller.write_register(7, 0x31, now);
    for _ in 0..256 {
        controller.write_register(0, 0xa9, now);
    }
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY);

    let mut image = Vec::new();
    controller.disk().unwrap().write_image(&mut image).unwrap();
    controller.insert_disk(WinchesterDisk::read_image(image.as_slice()).unwrap());
    controller.write_register(7, 0x21, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_DRQ);
    for _ in 0..256 {
        assert_eq!(controller.read_register(0, now), 0xa9);
    }
    assert_eq!(controller.status(), READY);
    controller.write_register(3, 28, now);
    controller.write_register(7, 0x20, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.read_register(1, now), ERROR_BAD_BLOCK);

    controller.write_register(6, SELECT_512, now);
    controller.write_register(3, 0, now);
    controller.write_register(7, 0x20, now);
    now = advance_busy(&mut controller);
    assert_eq!(controller.read_register(1, now), ERROR_ID_NOT_FOUND);
    controller.write_register(2, SECTORS, now);
    controller.write_register(7, 0x50, now);
    let mut descriptors = [0; SECTOR_BYTES];
    for (id, pair) in (0..SECTORS).zip(descriptors.as_chunks_mut::<2>().0) {
        pair[1] = id;
    }
    for byte in descriptors {
        controller.write_register(0, byte, now);
    }
    advance_busy(&mut controller);
    assert_eq!(controller.status(), READY);
    image.clear();
    controller.disk().unwrap().write_image(&mut image).unwrap();
    assert_eq!(image.len(), IMAGE_BYTES);
    assert_eq!(image[17 * SECTOR_BYTES], 0x4d);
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
    let address = controller
        .disk()
        .unwrap()
        .address(0, 0, SectorSize::Wide)
        .unwrap();
    controller.disk.as_mut().unwrap().write_sector(
        address,
        &[0xac; SECTOR_BYTES],
        Some([0; ECC_BYTES]),
    );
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
            assert_eq!(controller.disk().unwrap().explicit_ecc(address), None);
            assert_eq!(controller.read_register(2, now), 0);
        } else {
            assert_eq!(controller.status(), READY | STATUS_ERROR);
            assert_eq!(sector, 0xac);
            assert_eq!(
                controller.disk().unwrap().explicit_ecc(address),
                Some([0; ECC_BYTES])
            );
        }
    }
    assert_eq!(
        controller.disk().unwrap().as_bytes()[17 * SECTOR_BYTES],
        0xac
    );
    let mut saved = Vec::new();
    controller.disk().unwrap().write_image(&mut saved).unwrap();
    controller.insert_disk(WinchesterDisk::read_image(saved.as_slice()).unwrap());
    controller.write_register(3, 2, now);
    controller.write_register(7, 0x20, now);
    let now = advance_busy(&mut controller);
    assert_eq!(controller.status(), READY | STATUS_ERROR);
    assert_eq!(controller.read_register(1, now), ERROR_BAD_BLOCK);
}
