//! Validate the Kaypro 10 bus with synthetic firmware and the production CPU.

use kaypro_10_emulator::machine::{BusDevice, BusOperation, BusTransfer, Kaypro10};
use kaypro_10_emulator::rom::{ROM_SIZE, RomImages, UNIVERSAL_ROM_SIZE};

#[test]
fn reset_releases_into_the_mirrored_monitor_aperture() {
    let mut monitor = [0; ROM_SIZE]; // NOP at the reset vector.
    monitor[ROM_SIZE - 1] = 0x95;
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0x5a; ROM_SIZE]));

    assert!(machine.reset_active());
    assert!(machine.monitor_rom_selected());
    assert_eq!(machine.character_rom(), &[0x5a; ROM_SIZE]);
    for address in (0x0fff..0x8000).step_by(ROM_SIZE) {
        assert_eq!(machine.read_memory(address), 0x95);
    }
    assert_eq!(machine.read_memory(0x8000), 0);

    for _ in 0..6 {
        assert!(machine.reset_active());
        assert_eq!(machine.tick(), None);
    }
    assert!(!machine.reset_active());
    for _ in 0..4 {
        assert_eq!(machine.tick(), None);
    }
    assert_eq!(
        machine.tick(),
        Some(BusTransfer {
            edge: 11,
            operation: BusOperation::OpcodeFetch,
            device: BusDevice::MonitorRom,
            address: 0,
            data: 0,
            wait_states: 0,
        })
    );
}

#[test]
fn universal_monitor_decodes_a12_and_keeps_optional_ports_separate() {
    let mut monitor = [0; UNIVERSAL_ROM_SIZE];
    monitor[..3].copy_from_slice(&[0xc3, 0x00, 0x10]); // JP 1000h
    let program = [
        0x3e, 0x85, 0xd3, 0x54, // Enable ROM through the A6 system-port mirror.
        0xaf, 0xd3, 0x34, // A5 selects the optional port bank and leaves BANK high.
        0xd3, 0x20, // PIO address must not alias the baud-rate latch.
        0xdb, 0x24, // RTC is unpopulated.
        0x32, 0x00, 0x80, // Save the open-bus value to high RAM.
        0x76,
    ];
    monitor[0x1000..][..program.len()].copy_from_slice(&program);
    let mut machine = Kaypro10::new(RomImages::universal(monitor, [0; ROM_SIZE]));
    assert!(machine.uses_universal_board());
    for base in (0..0x8000).step_by(UNIVERSAL_ROM_SIZE) {
        assert_eq!(machine.read_memory(base), 0xc3);
        assert_eq!(machine.read_memory(base + 0x1000), 0x3e);
    }

    let ports: Vec<_> = (0..300)
        .filter_map(|_| machine.tick())
        .filter(|transfer| {
            matches!(
                transfer.operation,
                BusOperation::IoRead | BusOperation::IoWrite
            )
        })
        .map(|transfer| (transfer.address as u8, transfer.device))
        .collect();
    assert_eq!(
        ports,
        [
            (0x54, BusDevice::SystemPort),
            (0x34, BusDevice::UnmodeledIo),
            (0x20, BusDevice::UnmodeledIo),
            (0x24, BusDevice::UnmodeledIo),
        ]
    );
    assert!(machine.monitor_rom_selected());
    assert_eq!(machine.read_memory(0x8000), 0xff);
}

#[test]
fn expansion_clock_follows_the_board_and_keeps_explicit_overrides() {
    use kaypro_10_emulator::serial::SerialPort;

    let original = || RomImages::new([0; ROM_SIZE], [0; ROM_SIZE]);
    let universal = || RomImages::universal([0; UNIVERSAL_ROM_SIZE], [0; ROM_SIZE]);
    let port = SerialPort::Expansion;
    let mut machine = Kaypro10::new(universal());
    assert!(machine.serial().baud(port).is_some());
    assert_eq!(
        machine.serial().baud(port),
        machine.serial().baud(SerialPort::Keyboard)
    );

    machine.replace_roms_and_reset(original());
    assert_eq!(machine.serial().baud(port), None);
    machine.replace_roms_and_reset(universal());
    assert_eq!(
        machine.serial().baud(port),
        machine.serial().baud(SerialPort::Keyboard)
    );

    machine.serial_mut().set_expansion_clock(19_200);
    machine.replace_roms_and_reset(original());
    assert_eq!(machine.serial().baud(port), Some(19_200.0));
    machine.serial_mut().set_expansion_clock(0);
    machine.replace_roms_and_reset(universal());
    assert_eq!(machine.serial().baud(port), None);
}

#[test]
fn parallel_printer_samples_only_the_falling_strobe_on_both_boards() {
    let program = [
        0x3e, 0x87, 0xd3, 0x14, // Strobe with no data latch value yet.
        0x3e, 0xe5, 0xd3, 0x18, // Load the latch with the strobe low.
        0x3e, 0x8f, 0xd3, 0x14, // Release the strobe.
        0xaf, 0xd3, 0x59, // Replace the data through a common mirror.
        0x3e, 0x87, 0xd3, 0x56, // Strobe NUL through a system-port mirror.
        0x3e, 0x1b, 0xd3, 0x1a, // Change the data while the strobe is low.
        0x3e, 0x87, 0xd3, 0x14, // Writing low again delivers no byte.
        0x3e, 0x8f, 0xd3, 0x15, 0x3e, 0x87, 0xd3, 0x14, // Strobe ESC.
        0x3e, 0x0c, 0xd3, 0x3b, // A5 selects a data mirror on the original board only.
        0x3e, 0x8f, 0xd3, 0x14, 0x3e, 0x87, 0xd3, 0x14, // Strobe the current byte.
        0x3e, 0xc7, 0xd3, 0x14, // Latch D6 high to check that input D6 comes from BUSY.
        0xdb, 0x14, 0x32, 0x00, 0x80, // Save the printer-ready status.
        0xdb, 0x18, 0x32, 0x01, 0x80, // The data latch is write-only.
        0x76,
    ];
    let mut original = [0; ROM_SIZE];
    let mut universal = [0; UNIVERSAL_ROM_SIZE];
    original[..program.len()].copy_from_slice(&program);
    universal[..program.len()].copy_from_slice(&program);
    for (roms, final_byte) in [
        (RomImages::new(original, [0; ROM_SIZE]), 0x0c),
        (RomImages::universal(universal, [0; ROM_SIZE]), 0x1b),
    ] {
        let mut machine = Kaypro10::new(roms);
        machine.set_parallel_printer_ready(true);
        for _ in 0..700 {
            machine.tick();
        }
        assert_eq!(machine.read_memory(0x8000), 0x87);
        assert_eq!(machine.read_memory(0x8001), 0xff);
        assert_eq!(
            machine.drain_parallel_output().collect::<Vec<_>>(),
            [0, 0x1b, final_byte]
        );
        machine.reset();
        assert_eq!(machine.drain_parallel_output().next(), None);
    }
}

#[test]
fn replacing_roms_reboots_the_new_board_and_preserves_both_disks() {
    use kaypro_10_emulator::floppy::{FloppyDisk, IMAGE_BYTES};
    use kaypro_10_emulator::winchester::{IMAGE_BYTES as WINCHESTER_BYTES, WinchesterDisk};

    let mut monitor = [0; ROM_SIZE];
    monitor[..6].copy_from_slice(&[0x3e, 0x42, 0x32, 0x00, 0x80, 0x76]); // Write RAM, then HALT.
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));
    machine.insert_floppy(FloppyDisk::from_bytes(vec![0x35; IMAGE_BYTES]).unwrap());
    machine.insert_hard_disk(WinchesterDisk::from_bytes(vec![0x46; WINCHESTER_BYTES]).unwrap());
    for _ in 0..80 {
        machine.tick();
    }
    assert_eq!(machine.read_memory(0x8000), 0x42);

    let elapsed = machine.elapsed_edges();
    machine.replace_roms_and_reset(RomImages::universal(
        [0x76; UNIVERSAL_ROM_SIZE],
        [0x57; ROM_SIZE],
    ));
    assert!(machine.reset_active());
    assert!(machine.uses_universal_board());
    assert_eq!(machine.elapsed_edges(), elapsed);
    assert_eq!(machine.read_memory(0), 0x76);
    assert_eq!(machine.read_memory(0x8000), 0);
    assert_eq!(machine.character_rom()[0], 0x57);
    assert_eq!(machine.floppy().disk().unwrap().as_bytes()[0], 0x35);
    assert_eq!(machine.winchester().disk().unwrap().as_bytes()[0], 0x46);
}

#[test]
fn video_aliases_stretch_each_io_cycle_by_one_external_t_state() {
    let program = [
        0x3e, 0x08, 0xd3, 0x7c, // Select R8 through a VIDCS mirror.
        0x3e, 0x48, 0xd3, 0x3d, // Enable transparent blanking updates.
        0x3e, 0x1f, 0xd3, 0x1c, // Select the update strobe register.
        0x3e, 0xa5, 0xd3, 0x5f, // Write character RAM through a mirror.
        0xdb, 0x9c, // A7 high leaves the video decoder disabled.
        0x76, // HALT
    ];
    let mut monitor = [0; ROM_SIZE];
    monitor[..program.len()].copy_from_slice(&program);
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));

    let ports: Vec<_> = (0..320)
        .filter_map(|_| machine.tick())
        .filter(|transfer| {
            matches!(
                transfer.operation,
                BusOperation::IoRead | BusOperation::IoWrite
            )
        })
        .map(|transfer| {
            (
                transfer.edge,
                transfer.address,
                transfer.device,
                transfer.wait_states,
            )
        })
        .collect();
    assert_eq!(
        ports,
        [
            (44, 0x087c, BusDevice::Crtc, 1),
            (82, 0x483d, BusDevice::Crtc, 1),
            (120, 0x1f1c, BusDevice::Crtc, 1),
            (158, 0xa55f, BusDevice::VideoRam, 1),
            (180, 0xa59c, BusDevice::UnmodeledIo, 0),
        ]
    );
    assert_eq!(machine.video().characters()[0], 0xa5);
    assert_eq!(machine.video().ram_writes(), [1, 0]);
}

#[test]
fn system_port_aliases_bank_the_low_half_and_warm_reset_restores_the_monitor() {
    // Run these instructions in high RAM so changing BANK does not remap code.
    let high_ram_code = [
        0xdb, 0x74, // IN A,(74h): reset pull-ups and BANK high.
        0x3e, 0x07, 0xd3, 0x77, // OUT (77h),07h: bank out monitor through a mirror.
        0x3a, 0xff, 0x7f, 0x32, 0x00, 0xfe, // Save untouched RAM under the monitor.
        0x3e, 0x42, 0x32, 0x00, 0x00, // Store 42h in low RAM with the monitor out.
        0xdb, 0x35, // IN A,(35h): latch readback with printer status substituted.
        0x3e, 0x86, 0xd3, 0x54, // OUT (54h),86h: restore monitor through another mirror.
        0x3a, 0x00, 0x40, 0x32, 0x01, 0xfe, // Save the monitor byte read at 4000h.
        0x3e, 0x03, 0xd3, 0x16, // OUT (16h),03h: switch back to RAM.
        0x3a, 0x00, 0x00, 0x32, 0x02, 0xfe, // Save the recovered byte from low RAM.
        0x3e, 0x80, 0xd3, 0x94, // A7 high: this port must leave the bank alone.
        0x76, // HALT
    ];
    let entry = [
        0x3e,
        0x5a, // LD A,5Ah
        0x32,
        0xff,
        0x7f, // LD (7FFFh),A is blocked by the ROM aperture.
        0x32,
        0x00,
        0x80, // LD (8000h),A must always reach RAM.
        0x21,
        0x00,
        0x01, // LD HL,0100h
        0x11,
        0x00,
        0x90, // LD DE,9000h
        0x01,
        high_ram_code.len() as u8,
        0x00, // LD BC,length
        0xed,
        0xb0, // LDIR
        0xc3,
        0x00,
        0x90, // JP 9000h
    ];
    let mut monitor = [0; ROM_SIZE];
    monitor[..entry.len()].copy_from_slice(&entry);
    monitor[0x100..][..high_ram_code.len()].copy_from_slice(&high_ram_code);
    monitor[ROM_SIZE - 1] = 0x95;
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));
    let mut ports = Vec::new();

    for _ in 0..5_000 {
        let Some(transfer) = machine.tick() else {
            continue;
        };
        if matches!(
            transfer.operation,
            BusOperation::IoRead | BusOperation::IoWrite
        ) {
            ports.push((
                transfer.address,
                transfer.data,
                transfer.device,
                machine.monitor_rom_selected(),
            ));
        }
        if transfer.address == 0x8094 && transfer.operation == BusOperation::IoWrite {
            break;
        }
    }

    assert_eq!(
        ports,
        [
            (0x5a74, 0xff, BusDevice::SystemPort, true),
            (0x0777, 0x07, BusDevice::SystemPort, false),
            (0x4235, 0x47, BusDevice::SystemPort, false),
            (0x8654, 0x86, BusDevice::SystemPort, true),
            (0x0316, 0x03, BusDevice::SystemPort, false),
            (0x8094, 0x80, BusDevice::UnmodeledIo, false),
        ]
    );
    assert_eq!(machine.read_memory(0), 0x42);
    assert_eq!(machine.read_memory(0x8000), 0x5a);
    assert_eq!(machine.read_memory(0xfe00), 0x00);
    assert_eq!(machine.read_memory(0xfe01), entry[0]);
    assert_eq!(machine.read_memory(0xfe02), 0x42);

    let reset_edge = machine.elapsed_edges();
    machine.reset();
    assert!(machine.reset_active());
    assert!(machine.monitor_rom_selected());
    assert_eq!(machine.read_memory(0x7fff), 0x95);
    assert_eq!(machine.read_memory(0x8000), 0x5a);
    for _ in 0..10 {
        assert_eq!(machine.tick(), None);
    }
    let first_fetch = machine
        .tick()
        .expect("warm reset must fetch from the monitor");
    assert_eq!(first_fetch.edge, reset_edge + 11);
    assert_eq!(first_fetch.operation, BusOperation::OpcodeFetch);
    assert_eq!(first_fetch.device, BusDevice::MonitorRom);
    assert_eq!(first_fetch.address, 0);
    assert_eq!(first_fetch.data, entry[0]);
}

#[test]
fn floppy_requests_only_vector_a_halted_cpu_and_acknowledge_on_aliased_reads() {
    use kaypro_10_emulator::floppy::{FloppyDisk, IMAGE_BYTES};

    let program = [
        0x31, 0x00, 0x90, // LD SP,9000h
        0x3e, 0xd4, 0xd3, 0x14, // Select drive 0, head 0, MFM, motor on.
        0x3e, 0xd0, 0xd3, 0x30, // Cancel the reset-issued Restore via an alias.
        0x3e, 0xd8, 0xd3, 0x90, // A7 prevents a Force Interrupt here.
        0xaf, 0xd3, 0x70, // Restore. INTRQ arrives while the CPU is running.
        0x3e, 0x99, 0x32, 0x00, 0x80, // Record we ran before taking NMI.
        0x76, 0xdb, 0x50, // HALT, then acknowledge INTRQ through a status alias.
        0x32, 0x01, 0x80, // Save type I status.
        0x3e, 0xc0, 0xd3, 0x10, // Read Address.
        0xdb, 0x30, 0xe6, 0x02, 0x28, 0xfa, // Poll status until DRQ, before HALT.
        0x21, 0x02, 0x80, 0x01, 0x73, 0x06, // HL=8002h, B=6, C=73h (data alias).
        0x76, 0xed, 0xa2, 0x20, 0xfb, // HALT; INI; JR NZ back to HALT.
        0x76, 0xdb, 0x30, // HALT, then acknowledge command completion.
        0x32, 0x08, 0x80, // Save type III status.
        0x3e, 0x42, 0x32, 0x09, 0x80, // Signal test completion.
        0x18, 0xfe, // JR to self.
    ];
    let mut monitor = [0; ROM_SIZE];
    monitor[..program.len()].copy_from_slice(&program);
    monitor[0x0066..0x0068].copy_from_slice(&[0xed, 0x45]); // RETN.
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));
    machine.insert_floppy(FloppyDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap());

    let mut requests = Vec::new();
    let mut was_nmi = false;
    let mut vector_fetches = 0;
    let mut saw_running_drq = false;
    let mut saw_running_intrq = false;
    for _ in 0..150_000 {
        let transfer = machine.tick();
        let nmi = machine.floppy_nmi_asserted();
        let drq = machine.floppy().drq();
        let intrq = machine.floppy().intrq();
        if nmi && !was_nmi {
            assert_eq!(machine.read_memory(0x8000), 0x99);
            requests.push((drq, intrq));
        }
        saw_running_drq |= drq && !nmi && requests.len() == 1;
        saw_running_intrq |= intrq && !nmi && requests.is_empty();
        was_nmi = nmi;

        if let Some(transfer) = transfer {
            if transfer.device == BusDevice::Floppy {
                assert_eq!(transfer.wait_states, 0);
            }
            if transfer.operation == BusOperation::OpcodeFetch && transfer.address == 0x0066 {
                vector_fetches += 1;
            }
        }
        if machine.read_memory(0x8009) == 0x42 {
            break;
        }
    }
    assert!(saw_running_drq && saw_running_intrq);
    assert_eq!(
        requests,
        [
            (false, true),
            (true, false),
            (true, false),
            (true, false),
            (true, false),
            (true, false),
            (true, false),
            (false, true),
        ]
    );
    assert_eq!(vector_fetches, requests.len());
    assert_eq!(machine.read_memory(0x8001), 0x06); // Track zero during index.
    assert_eq!(machine.read_memory(0x8002), 0); // Cylinder.
    assert_eq!(machine.read_memory(0x8003), 0); // Side ID.
    assert_eq!(machine.read_memory(0x8004), 0); // Sector ID.
    assert_eq!(machine.read_memory(0x8005), 2); // 512-byte size code.
    assert_eq!(machine.read_memory(0x8008), 0); // Successful Read Address.
    assert_eq!(machine.read_memory(0x8009), 0x42);
    assert!(!machine.floppy().intrq() && !machine.floppy().drq());
}

#[test]
fn winchester_ports_follow_the_adapter_decode_and_transfer_a_sector_by_pio() {
    use kaypro_10_emulator::winchester::{IMAGE_BYTES, WinchesterDisk};

    let program = [
        0x31, 0x00, 0x90, 0xfb, // LD SP,9000h; EI. The adapter leaves INTRQ disconnected.
        0xdb, 0x87, 0x32, 0x00, 0x80, // Status while the system latch holds reset.
        0x3e, 0xfd, 0xd3, 0x34, // Release reset through a system-port alias.
        0xdb, 0x87, 0xe6, 0x80, 0x20, 0xfa, // Poll BUSY through diagnostics.
        0x3e, 0xa8, 0xd3, 0x86, // Select the disk, head zero, 512 bytes.
        0xdb, 0x8f, 0x32, 0x01, 0x80, // A3 must prevent task-file selection.
        0x3e, 0x20, 0xd3, 0x87, // Read CHS 0/0/0.
        0xdb, 0x87, 0xe6, 0x80, 0x20, 0xfa, // Poll BUSY until the buffer is full.
        0x21, 0x00, 0x81, 0x01, 0x80, 0x00, // LD HL,8100h; LD BC,0080h.
        0xed, 0xb2, 0xed, 0xb2, // INIR twice to drain the 512-byte buffer.
        0xdb, 0x87, 0x32, 0x02, 0x80, // Save the final status.
        0x3e, 0x42, 0x32, 0x03, 0x80, // Mark completion.
        0x76, // HALT.
    ];
    let mut monitor = [0; ROM_SIZE];
    monitor[..program.len()].copy_from_slice(&program);
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));
    let payload: Vec<_> = (0..512).map(|index| (index ^ (index >> 8)) as u8).collect();
    let mut image = vec![0; IMAGE_BYTES];
    image[..payload.len()].copy_from_slice(&payload);
    machine.insert_hard_disk(WinchesterDisk::from_bytes(image).unwrap());
    let mut data_reads = 0;

    for _ in 0..8_050_000 {
        let Some(transfer) = machine.tick() else {
            continue;
        };
        if transfer.device == BusDevice::Winchester {
            assert_eq!(transfer.wait_states, 0);
            if transfer.operation == BusOperation::IoRead && transfer.address as u8 == 0x80 {
                data_reads += 1;
            }
        }
        if transfer.operation == BusOperation::MemoryWrite && transfer.address == 0x8003 {
            break;
        }
        if transfer.operation == BusOperation::OpcodeFetch {
            assert!(!matches!(transfer.address, 0x0038 | 0x0066));
        }
    }

    assert_eq!(machine.read_memory(0x8000), 0x80);
    assert_eq!(machine.read_memory(0x8001), 0xff);
    assert_eq!(machine.read_memory(0x8002), 0x50);
    assert_eq!(machine.read_memory(0x8003), 0x42);
    assert_eq!(data_reads, 512);
    let ram: Vec<_> = (0x8100..0x8300)
        .map(|address| machine.read_memory(address))
        .collect();
    assert_eq!(ram, payload);
}

#[test]
fn keyboard_sio_vectors_through_im2_and_accepts_another_byte_after_reti() {
    use kaypro_10_emulator::serial::SerialPort;

    let program = [
        0x31, 0x00, 0x90, // LD SP,9000h
        0x3e, 0x80, 0xed, 0x47, // LD I,80h
        0x21, 0x70, 0x01, 0x22, 0x44, 0x80, // IM 2 vector at 8044h points to 0170h.
        0x3e, 0x18, 0xd3, 0x27, // Reset channel B through an address mirror.
        0x3e, 0x04, 0xd3, 0x27, 0x3e, 0x44, 0xd3, 0x27, // WR4, async x16 8N1 timing.
        0x3e, 0x03, 0xd3, 0x27, 0x3e, 0xc1, 0xd3, 0x27, // WR3, 8-bit receive.
        0x3e, 0x02, 0xd3, 0x27, 0x3e, 0x40, 0xd3, 0x27, // WR2, vector base 40h.
        0x3e, 0x01, 0xd3, 0x27, 0x3e, 0x14, 0xd3, 0x27, // WR1, vectored RX interrupt.
        0x21, 0x00, 0x81, // Transfer two received bytes to 8100h and 8101h.
        0xed, 0x5e, 0xfb, 0x76, 0x18, 0xfd, // IM 2; EI; HALT; JR to HALT.
    ];
    let isr = [
        0xdb, 0x65, // IN A,(65h), keyboard data port through a mirror.
        0x77, 0x23, // LD (HL),A; INC HL.
        0xfb, 0xed, 0x4d, // EI; RETI releases the in-service source.
    ];
    let mut monitor = [0; ROM_SIZE];
    monitor[..program.len()].copy_from_slice(&program);
    monitor[0x170..0x170 + isr.len()].copy_from_slice(&isr);
    let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));
    for data in [0x61, 0xa2] {
        machine
            .serial_mut()
            .queue_receive(SerialPort::Keyboard, data);
    }

    let mut vector_fetches = 0;
    let mut data_reads = Vec::new();
    for _ in 0..540_000 {
        let Some(transfer) = machine.tick() else {
            continue;
        };
        if transfer.device == BusDevice::Serial {
            assert_eq!(transfer.wait_states, 0);
        }
        if transfer.operation == BusOperation::OpcodeFetch && transfer.address == 0x0170 {
            vector_fetches += 1;
        }
        if transfer.operation == BusOperation::IoRead && transfer.device == BusDevice::Serial {
            data_reads.push((transfer.address as u8, transfer.data));
        }
    }

    assert_eq!(vector_fetches, 2);
    assert_eq!(data_reads, [(0x65, 0x61), (0x65, 0xa2)]);
    assert_eq!(machine.read_memory(0x8100), 0x61);
    assert_eq!(machine.read_memory(0x8101), 0xa2);
    assert!(!machine.serial().irq());
}
