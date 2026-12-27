//! Exercises the public CPU pins with a synthetic memory and I/O bus.

use kaypro_10_emulator::cpu::{CpuInputs, CpuOutputs, Z80a};

/// Supplies memory reads and records writes at the end of each strobe.
struct TestBus {
    cpu: Z80a,
    ram: [u8; 65_536],
    io_writes: Vec<(u16, u8)>,
}

impl TestBus {
    fn new(program: &[u8]) -> Self {
        let mut ram = [0; 65_536];
        ram[..program.len()].copy_from_slice(program);
        Self {
            cpu: Z80a::new(),
            ram,
            io_writes: Vec::new(),
        }
    }

    /// Let the caller choose I/O data, interrupt levels, and wait levels.
    fn tick(&mut self, mut inputs: CpuInputs) -> CpuOutputs {
        let previous = self.cpu.outputs();
        if previous.mreq && previous.read {
            inputs.data = self.ram[usize::from(previous.address)];
        }
        let next = self.cpu.tick(inputs);
        if previous.write && !next.write {
            if previous.mreq {
                self.ram[usize::from(previous.address)] = previous.data;
            } else if previous.iorq {
                self.io_writes.push((previous.address, previous.data));
            }
        }
        next
    }
}

#[test]
fn reset_restarts_the_four_t_state_opcode_fetch() {
    let mut bus = TestBus::new(&[0x76]); // HALT
    for _ in 0..8 {
        bus.tick(CpuInputs::default());
    }
    assert!(bus.cpu.outputs().halt);

    bus.cpu.reset();
    bus.ram[0] = 0x00; // NOP
    let idle = bus.cpu.outputs();
    assert!(!idle.m1 && !idle.mreq && !idle.iorq);
    assert!(!idle.read && !idle.write && !idle.refresh && !idle.halt);

    // Zilog UM0080 Figure 5: fetch at T1b–T2b and refresh request at T3b–T4a.
    let trace: Vec<_> = (0..8).map(|_| bus.tick(CpuInputs::default())).collect();
    assert_eq!(trace[0].address, 0);
    for (edge, pins) in trace.iter().enumerate() {
        assert_eq!(pins.m1, edge < 4, "M1 after edge {edge}");
        assert_eq!(pins.read, (1..=3).contains(&edge), "RD after edge {edge}");
        assert_eq!(pins.refresh, edge >= 4, "RFSH after edge {edge}");
        let request = (1..=3).contains(&edge) || (5..=6).contains(&edge);
        assert_eq!(pins.mreq, request, "MREQ after edge {edge}");
    }

    let next = bus.tick(CpuInputs::default());
    assert!(next.m1);
    assert_eq!(next.address, 1);
}

#[test]
fn io_wait_stretches_the_strobe_by_whole_t_states_and_accepts_late_data() {
    let program = [
        0x3e, 0x5a, // LD A,5Ah       (7 T)
        0xdb, 0x1f, // IN A,(1Fh)   (11 T plus external waits)
        0xd3, 0x1c, // OUT (1Ch),A  (11 T)
        0x32, 0x00, 0x40, // LD (4000h),A (13 T)
        0x76, // HALT          (4 T)
    ];

    for (wait_edges, extra_t_states) in [(1..=1, 0), (3..=5, 2)] {
        let mut bus = TestBus::new(&program);
        let mut read_edges = 0;
        let mut halt_edge = None;

        for edge in 1..=128 {
            let pins = bus.cpu.outputs();
            let mut inputs = CpuInputs::default();
            if pins.iorq && pins.read {
                assert_eq!(pins.address, 0x5a1f);
                read_edges += 1;
                // The first edge precedes WAIT sampling at the end of the
                // automatic TW. In the stretched case data settles during TW.
                inputs.wait = wait_edges.contains(&read_edges);
                inputs.data = if read_edges <= 1 + 2 * extra_t_states {
                    0xff
                } else {
                    0xa6
                };
            }
            if bus.tick(inputs).halt {
                halt_edge = Some(edge);
                break;
            }
        }

        assert_eq!(halt_edge, Some(2 * (46 + extra_t_states)));
        assert_eq!(read_edges, 5 + 2 * extra_t_states);
        assert_eq!(bus.io_writes, [(0xa61c, 0xa6)]);
        assert_eq!(bus.ram[0x4000], 0xa6);
    }
}

#[test]
fn interrupt_mode_two_wakes_halt_and_reads_the_device_vector() {
    let program = [
        0x31, 0x00, 0x80, // LD SP,8000h
        0x3e, 0x20, // LD A,20h
        0xed, 0x47, // LD I,A
        0xed, 0x5e, // IM 2
        0xfb, // EI
        0x76, // HALT
    ];
    let mut bus = TestBus::new(&program);
    bus.ram[0x2040..=0x2041].copy_from_slice(&0x1234_u16.to_le_bytes());
    let mut halt_edge = None;
    let mut handler_edge = None;
    let mut saw_ack = false;

    for edge in 1..=160 {
        let pins = bus.cpu.outputs();
        let acknowledge = pins.m1 && pins.iorq;
        if acknowledge {
            saw_ack = true;
        }
        let pins = bus.tick(CpuInputs {
            irq: true,
            data: if acknowledge { 0x40 } else { 0xff },
            ..CpuInputs::default()
        });
        if pins.halt {
            halt_edge.get_or_insert(edge);
        }
        if pins.m1 && pins.address == 0x1234 {
            handler_edge = Some(edge);
            break;
        }
    }

    // EI defers INT through HALT. IM 2 takes 19 T-states before the next M1.
    assert_eq!(halt_edge, Some(84));
    assert!(saw_ack);
    assert_eq!(handler_edge, Some(84 + 2 * 19 + 1));
    assert_eq!(&bus.ram[0x7ffe..0x8000], &[0x0b, 0x00]);
}

#[test]
fn nmi_latches_a_short_pulse_during_an_instruction() {
    let program = [
        0x31, 0x00, 0x80, // LD SP,8000h (10 T)
        0x00, // NOP (4 T)
    ];
    let mut bus = TestBus::new(&program);
    let mut handler_edge = None;

    for edge in 1..=80 {
        let pins = bus.tick(CpuInputs {
            nmi: edge == 22, // One half-cycle during NOP.
            ..CpuInputs::default()
        });
        assert!(!(pins.m1 && pins.iorq), "NMI needs no device vector");
        if pins.m1 && pins.address == 0x0066 {
            handler_edge = Some(edge);
            break;
        }
    }

    assert_eq!(handler_edge, Some(2 * (10 + 4 + 11) + 1));
    assert_eq!(&bus.ram[0x7ffe..0x8000], &[0x04, 0x00]);
}

#[test]
fn index_prefix_clears_the_flag_latch_before_scf_and_ccf() {
    for prefix in [None, Some(0xdd), Some(0xfd)] {
        for carry_op in [0x37, 0x3f] {
            let mut program = vec![
                0x31, 0x00, 0x80, // LD SP,8000h (10 T)
                0xaf, // XOR A (4 T): clear A and carry.
                0x06, 0x27, // LD B,27h (7 T)
                0x04, // INC B (4 T): sets F3/F5 and the flag latch.
            ];
            program.extend(prefix);
            program.extend([carry_op, 0xf5, 0x76]); // SCF/CCF, PUSH AF, HALT

            let mut bus = TestBus::new(&program);
            let halt_edge = (1..=100).find(|_| bus.tick(CpuInputs::default()).halt);

            let extra_t_states = if prefix.is_some() { 4 } else { 0 };
            assert_eq!(halt_edge, Some(2 * (44 + extra_t_states)));
            let expected_flags = if prefix.is_some() { 0x29 } else { 0x01 };
            assert_eq!(bus.ram[0x7ffe], expected_flags, "program {program:02x?}");
        }
    }
}
