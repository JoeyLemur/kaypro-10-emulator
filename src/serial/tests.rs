//! Serial register, timing, and interrupt behavior without a CPU.

use super::*;

const KEYBOARD_CONTROL: u16 = 0x07;
const KEYBOARD_DATA: u16 = 0x05;
const KEYBOARD_FRAME_EDGES: u64 = KEYBOARD_CLOCK.edges * 16 * 10;

fn write_register(serial: &mut SerialPorts, port: u16, register: u8, value: u8) {
    serial.write(port, register);
    serial.write(port, value);
}

fn configure_keyboard(serial: &mut SerialPorts) {
    serial.write(KEYBOARD_CONTROL, 0x18);
    write_register(serial, KEYBOARD_CONTROL, 4, 0x44);
    write_register(serial, KEYBOARD_CONTROL, 3, 0xc1);
    write_register(serial, KEYBOARD_CONTROL, 5, 0xe8);
}

#[test]
fn keyboard_uses_its_own_clock_and_holds_rx_until_a_complete_frame() {
    let mut serial = SerialPorts::new();
    serial.queue_receive(SerialPort::Keyboard, 0xc3);
    serial.tick(0);
    assert_eq!(serial.status(SerialPort::Keyboard), 0x6c);

    configure_keyboard(&mut serial);
    serial.tick(1);
    serial.tick(KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.received(SerialPort::Keyboard), 0);
    serial.tick(KEYBOARD_FRAME_EDGES + 1);
    assert_eq!(serial.status(SerialPort::Keyboard), 0x6d);
    assert_eq!(serial.received(SerialPort::Keyboard), 1);
    assert_eq!(serial.read(KEYBOARD_DATA), 0xc3);
    assert_eq!(serial.read(KEYBOARD_CONTROL), 0x6c);
    assert!(!serial.irq());
}

#[test]
fn data_buffer_empty_precedes_the_end_of_transmission() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    serial.write(KEYBOARD_DATA, 0x04);
    assert_eq!(serial.status(SerialPort::Keyboard) & 4, 0);
    serial.tick(0);
    assert_eq!(serial.status(SerialPort::Keyboard) & 4, 4);
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & 1, 0);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), None);

    serial.write(KEYBOARD_DATA, 0x84);
    serial.tick(1);
    serial.tick(KEYBOARD_FRAME_EDGES - 1);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), None);
    serial.tick(KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x04));
    assert_eq!(serial.status(SerialPort::Keyboard) & 4, 4);
    serial.tick(2 * KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x84));
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & 1, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL), 0x6c); // Pointer returned to RR0.
}

#[test]
fn short_received_words_keep_parity_and_fill_unused_bits() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    write_register(&mut serial, KEYBOARD_CONTROL, 3, 1); // Five data bits.
    write_register(&mut serial, KEYBOARD_CONTROL, 4, 0x47); // 5E1 at x16.

    // Keyboard bit five falls in the SIO's parity slot, bit six in its stop slot.
    for byte in [0x41, 0x61] {
        serial.queue_receive(SerialPort::Keyboard, byte);
    }
    serial.tick(0);
    serial.tick(KEYBOARD_FRAME_EDGES);
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & channel::PARITY_ERROR, 0x10);
    assert_eq!(serial.read(KEYBOARD_DATA), 0xc1); // Zero parity bit is retained.
    serial.write(KEYBOARD_CONTROL, 0x30);
    serial.tick(2 * KEYBOARD_FRAME_EDGES);
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & channel::PARITY_ERROR, 0);
    assert_eq!(serial.read(KEYBOARD_DATA), 0xe1);

    // An external byte endpoint supplies valid parity using the same read format.
    write_register(&mut serial, 0x06, 3, 0x41); // Seven data bits.
    write_register(&mut serial, 0x06, 4, 0x47);
    serial.write_baud(0, 7); // 1200 baud at x16.
    serial.queue_receive(SerialPort::Modem, 0x03);
    serial.tick(2 * KEYBOARD_FRAME_EDGES);
    serial.tick(3 * KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.read(0x04), 0x03); // No unused bits with seven data bits and parity.
    write_register(&mut serial, 0x06, 4, 0x44); // Seven data bits without parity.
    serial.queue_receive(SerialPort::Modem, 0x03);
    serial.tick(3 * KEYBOARD_FRAME_EDGES);
    serial.tick(4 * KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.read(0x04), 0x83);
}

#[test]
fn transmitter_five_or_less_mode_uses_the_word_length_marker() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    write_register(&mut serial, KEYBOARD_CONTROL, 5, 0x08);
    serial.write(KEYBOARD_DATA, 0xe3); // Two data bits, both set.
    serial.tick(0);
    let end = 4 * 16 * KEYBOARD_CLOCK.edges; // Start, two data bits, stop.
    serial.tick(end - 1);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), None);
    serial.tick(end);
    assert_eq!(
        serial.take_transmitted_frame(SerialPort::Keyboard),
        Some(TransmittedFrame {
            byte: 3,
            start_edge: 0,
            end_edge: end,
        })
    );
}

#[test]
fn fifo_overrun_and_error_reset_follow_the_received_character() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    for byte in [0x11, 0x22, 0x33, 0x44] {
        serial.queue_receive(SerialPort::Keyboard, byte);
    }
    for index in 0..=4 {
        serial.tick(index * KEYBOARD_FRAME_EDGES);
    }
    assert_eq!(serial.read(KEYBOARD_DATA), 0x11);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x22);
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & 0x20, 0x20);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x44);
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & 0x20, 0x20);
    serial.write(KEYBOARD_CONTROL, 0x30); // WR0 error reset.
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & 0x20, 0);
}

#[test]
fn baud_latches_are_independent_and_use_the_low_nibble() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    write_register(&mut serial, 0x06, 4, 0x44);
    write_register(&mut serial, 0x0e, 4, 0x44);
    serial.write_baud(0x63, 0xf5); // Modem 300 baud through an alias.
    serial.write_baud(0x6a, 0x7e); // Printer 9600 baud.
    assert_eq!(serial.baud(SerialPort::Modem), Some(300.0));
    assert_eq!(serial.baud(SerialPort::Printer), Some(9600.0));
    assert_eq!(serial.baud(SerialPort::Expansion), None);
    assert!((serial.baud(SerialPort::Keyboard).unwrap() - 300.480_769).abs() < 0.001);
    serial.reset();
    write_register(&mut serial, 0x06, 4, 0x44);
    assert_eq!(serial.baud(SerialPort::Modem), Some(300.0));
}

#[test]
fn expansion_frames_wait_for_the_external_clock_and_use_wr4() {
    let mut serial = SerialPorts::new();
    let port = SerialPort::Expansion;
    write_register(&mut serial, 0x0f, 4, 0x44); // Asynchronous x16, one stop bit.
    write_register(&mut serial, 0x0f, 3, 0xc1); // Eight-bit receive.
    write_register(&mut serial, 0x0f, 5, 0x68); // Eight-bit transmit.
    serial.queue_receive(port, 0x41);
    serial.write(0x0d, 0x42);
    let start = 1_000_000;
    serial.tick(0);
    serial.tick(start);
    assert_eq!(serial.received(port), 0);
    assert_eq!(serial.transmit_start_edge(port), None);
    assert_eq!(serial.transmitted(port), 0);

    serial.set_expansion_clock(19_200);
    assert_eq!(serial.baud(port), Some(1200.0));
    serial.tick(start);
    assert_eq!(serial.transmit_start_edge(port), Some(start));
    let end = start + 66_667; // Ten bits at 1200 baud on the 8 MHz edge clock.
    serial.tick(end - 1);
    assert_eq!(serial.received(port), 0);
    assert_eq!(serial.take_transmitted_frame(port), None);
    serial.tick(end);
    assert_eq!(serial.received(port), 1);
    assert_eq!(serial.read(0x0d), 0x41);
    assert_eq!(
        serial.take_transmitted_frame(port),
        Some(TransmittedFrame {
            byte: 0x42,
            start_edge: start,
            end_edge: end,
        })
    );
}

#[test]
fn higher_priority_sio_can_interrupt_before_lower_priority_reti() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    write_register(&mut serial, KEYBOARD_CONTROL, 2, 0x40);
    write_register(&mut serial, KEYBOARD_CONTROL, 1, 0x14);
    write_register(&mut serial, 0x0f, 2, 0x80);
    write_register(&mut serial, 0x0f, 1, 0x04);
    write_register(&mut serial, 0x0e, 1, 0x01);

    serial.queue_receive(SerialPort::Keyboard, 0x41);
    serial.tick(0);
    serial.tick(KEYBOARD_FRAME_EDGES);
    assert!(serial.irq());
    serial.write(KEYBOARD_CONTROL, 2);
    assert_eq!(serial.read(KEYBOARD_CONTROL), 0x44);
    assert_eq!(serial.acknowledge(), 0x44);
    assert!(!serial.irq());

    serial.set_modem_inputs(SerialPort::Printer, true, true);
    assert!(serial.irq());
    assert_eq!(serial.acknowledge(), 0x8a);
    serial.write(0x0e, 0x10); // Clear external/status in the printer ISR.
    serial.reti();
    assert!(!serial.irq()); // The keyboard ISR still owns its source.
    assert_eq!(serial.read(KEYBOARD_DATA), 0x41);
    serial.reti();
    assert!(!serial.irq());
}

#[test]
fn resetting_channel_a_releases_channel_b_interrupt_service() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    write_register(&mut serial, KEYBOARD_CONTROL, 2, 0x40);
    write_register(&mut serial, KEYBOARD_CONTROL, 1, 0x14);

    serial.queue_receive(SerialPort::Keyboard, 0x41);
    serial.tick(0);
    serial.tick(KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.acknowledge(), 0x44);
    assert!(!serial.irq());
    serial.write(0x06, 0x18); // Software reset of channel A on the keyboard's SIO.
    assert!(serial.irq());
    assert_eq!(serial.acknowledge(), 0x44);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x41);
}

#[test]
fn external_status_interrupt_requires_an_enabled_unlatched_edge() {
    let mut serial = SerialPorts::new();
    let control = 0x06;
    serial.set_modem_inputs(SerialPort::Modem, true, true);
    assert_eq!(serial.status(SerialPort::Modem) & 0x28, 0x28);
    write_register(&mut serial, control, 1, 1);
    assert!(!serial.irq());
    // The status latch masks further changes until Reset External/Status.
    serial.set_modem_inputs(SerialPort::Modem, false, true);
    assert!(!serial.irq());
    assert_eq!(serial.status(SerialPort::Modem) & 0x28, 0x28);
    serial.write(control, 0x10);
    assert_eq!(serial.status(SerialPort::Modem) & 0x28, 0x08);
    assert!(serial.irq()); // Reset exposes the change hidden by the old latch.
    serial.write(control, 0x10);
    assert!(!serial.irq());
    serial.set_modem_inputs(SerialPort::Modem, true, true);
    assert!(serial.irq());
    write_register(&mut serial, control, 1, 0);
    assert!(!serial.irq());
    write_register(&mut serial, control, 1, 1);
    assert!(serial.irq());
    serial.write(control, 0x10);
    assert!(!serial.irq());
    serial.reset();
    write_register(&mut serial, control, 1, 1);
    assert!(!serial.irq());
}

#[test]
fn first_character_mode_locks_special_character_until_error_reset() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    write_register(&mut serial, KEYBOARD_CONTROL, 2, 0x40);
    write_register(&mut serial, KEYBOARD_CONTROL, 1, 0x0c);
    for byte in [0x11, 0x22, 0x33, 0x44] {
        serial.queue_receive(SerialPort::Keyboard, byte);
    }
    for index in 0..=4 {
        serial.tick(index * KEYBOARD_FRAME_EDGES);
    }
    assert_eq!(serial.acknowledge(), 0x44);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x11);
    serial.reti();
    assert_eq!(serial.read(KEYBOARD_DATA), 0x22);
    assert_eq!(serial.acknowledge(), 0x46);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x44);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x44);
    serial.write(KEYBOARD_CONTROL, 1);
    assert_eq!(serial.read(KEYBOARD_CONTROL) & 0x20, 0x20);
    serial.queue_receive(SerialPort::Keyboard, 0x55);
    serial.tick(4 * KEYBOARD_FRAME_EDGES);
    serial.tick(5 * KEYBOARD_FRAME_EDGES);
    serial.write(KEYBOARD_CONTROL, 0x30);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x44);
    assert_eq!(serial.read(KEYBOARD_DATA), 0x55);
    assert_eq!(serial.status(SerialPort::Keyboard) & 1, 0);
    serial.reti();
    assert!(!serial.irq());
}

#[test]
fn transmitted_frame_reports_completion_edge_and_shares_byte_drain() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    serial.write(KEYBOARD_DATA, 0x41);
    assert_eq!(serial.transmit_start_edge(SerialPort::Keyboard), None);
    serial.tick(10);
    assert_eq!(serial.transmit_start_edge(SerialPort::Keyboard), Some(10));
    serial.write(KEYBOARD_DATA, 0x42);
    assert_eq!(serial.transmit_start_edge(SerialPort::Keyboard), Some(10));
    // A late tick must report the frame deadline, not the tick time.
    serial.tick(10 + KEYBOARD_FRAME_EDGES + 7);
    assert_eq!(
        serial.take_transmitted_frame(SerialPort::Keyboard),
        Some(TransmittedFrame {
            byte: 0x41,
            start_edge: 10,
            end_edge: 10 + KEYBOARD_FRAME_EDGES
        })
    );
    assert_eq!(
        serial.transmit_start_edge(SerialPort::Keyboard),
        Some(10 + KEYBOARD_FRAME_EDGES + 7)
    );
    serial.tick(10 + 2 * KEYBOARD_FRAME_EDGES + 7);
    assert_eq!(serial.transmit_start_edge(SerialPort::Keyboard), None);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x42));
    assert_eq!(serial.take_transmitted_frame(SerialPort::Keyboard), None);
}

#[test]
fn transmit_queue_limit_preserves_oldest_and_survives_reset() {
    let mut serial = SerialPorts::new();
    configure_keyboard(&mut serial);
    serial.set_transmit_queue_limit(SerialPort::Keyboard, Some(2));
    for (index, byte) in [0x41, 0x42, 0x43].into_iter().enumerate() {
        let start = index as u64 * KEYBOARD_FRAME_EDGES;
        serial.write(KEYBOARD_DATA, byte);
        serial.tick(start);
        assert_eq!(
            serial.transmit_start_edge(SerialPort::Keyboard),
            Some(start)
        );
        serial.tick(start + KEYBOARD_FRAME_EDGES);
    }
    assert_eq!(serial.transmitted(SerialPort::Keyboard), 3);
    assert!(!serial.take_transmit_overflow(SerialPort::Printer));
    serial.reset();
    assert!(serial.take_transmit_overflow(SerialPort::Keyboard));
    assert!(!serial.take_transmit_overflow(SerialPort::Keyboard));
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x41));
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x42));
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), None);

    configure_keyboard(&mut serial);
    for (index, byte) in [0x44, 0x45, 0x46].into_iter().enumerate() {
        let start = (index as u64 + 4) * KEYBOARD_FRAME_EDGES;
        serial.write(KEYBOARD_DATA, byte);
        serial.tick(start);
        serial.tick(start + KEYBOARD_FRAME_EDGES);
    }
    assert!(serial.take_transmit_overflow(SerialPort::Keyboard));
    serial.set_transmit_queue_limit(SerialPort::Keyboard, Some(1));
    assert!(serial.take_transmit_overflow(SerialPort::Keyboard));
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x44));
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), None);
    serial.set_transmit_queue_limit(SerialPort::Keyboard, Some(0));
    serial.write(KEYBOARD_DATA, 0x47);
    serial.tick(8 * KEYBOARD_FRAME_EDGES);
    serial.tick(9 * KEYBOARD_FRAME_EDGES);
    assert!(serial.take_transmit_overflow(SerialPort::Keyboard));
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), None);
    serial.set_transmit_queue_limit(SerialPort::Keyboard, None);
    serial.write(KEYBOARD_DATA, 0x48);
    serial.tick(10 * KEYBOARD_FRAME_EDGES);
    serial.tick(11 * KEYBOARD_FRAME_EDGES);
    assert_eq!(serial.take_transmitted(SerialPort::Keyboard), Some(0x48));
    assert!(!serial.take_transmit_overflow(SerialPort::Keyboard));
}
