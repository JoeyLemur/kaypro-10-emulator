//! Validate the 81-180 bus with synthetic firmware and the production CPU.

use kayproemu::machine::{BusDevice, BusOperation, BusTransfer, Kaypro10};
use kayproemu::rom::{ROM_SIZE, RomImages};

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
