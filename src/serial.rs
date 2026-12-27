//! The Kaypro 10's two Z80 SIOs, baud generator, and serial byte endpoints.

mod channel;

use channel::{Channel, Clock, InterruptControl};

const CRYSTAL_HZ: u64 = 5_068_800;
// WD1943/COM8116 with the 5.0688 MHz crystal fitted at Y1.
const BAUD_DIVISORS: [u64; 16] = [
    6336, 4224, 2880, 2355, 2112, 1056, 528, 264, 176, 158, 132, 88, 66, 44, 33, 16,
];
// One 1 MHz cycle is eight CPU edges. U53 divides by 13 and U59 by 16.
const KEYBOARD_CLOCK: Clock = Clock {
    edges: 8 * 13 * 16,
    cycles: 1,
};
const NO_VECTOR: u8 = 0xff;

/// Serial endpoints in 81-180 port order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SerialPort {
    /// U23 channel A, the J3 modem connector.
    Modem,
    /// U23 channel B, the J5 TTL serial keyboard.
    Keyboard,
    /// U27 channel A, the J4 serial printer connector.
    Printer,
    /// SIO2 channel B, the expansion pads on 81-180 and onboard modem SIO on Universal.
    Expansion,
}

impl SerialPort {
    const ALL: [Self; 4] = [Self::Modem, Self::Keyboard, Self::Printer, Self::Expansion];

    fn index(self) -> usize {
        self as usize
    }

    fn from_address(address: u16) -> Self {
        Self::ALL[usize::from(((address >> 2) & 2) | (address & 1))]
    }
}

/// A completed transmitted character and its absolute emulated edge times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransmittedFrame {
    /// Transmitted data byte.
    pub byte: u8,
    /// Edge at which the transmitter started the frame.
    pub start_edge: u64,
    /// Edge at which the transmitter completed the frame.
    pub end_edge: u64,
}

/// A pending daisy-chain source, including the receive condition for RR2.
#[derive(Clone, Copy)]
struct Request {
    channel: usize,
    source: usize,
    special: bool,
}

enum Priority {
    Idle,
    Blocked,
    Pending(Request),
}

/// Asynchronous serial I/O on the 81-180 board.
pub struct SerialPorts {
    channels: [Channel; 4],
    baud_select: [Option<u8>; 2],
    universal_board: bool,
    expansion_clock_hz: Option<u32>,
    next_edge: Option<u64>,
    pending: Option<Request>,
}

impl SerialPorts {
    pub(crate) fn new() -> Self {
        Self {
            channels: [
                Channel::new(false, false),
                Channel::new(true, true), // Keyboard CTS and DCD are tied low.
                Channel::new(false, true), // Printer DCD is tied low.
                Channel::new(false, false),
            ],
            baud_select: [None; 2],
            universal_board: false,
            expansion_clock_hz: None,
            next_edge: None,
            pending: None,
        }
    }

    /// Select the board wiring before starting or resetting the machine.
    pub(crate) fn set_universal_board(&mut self, universal: bool) {
        self.universal_board = universal;
    }

    /// Reset the SIOs. U16 has no reset input, so the clock selections persist.
    pub(crate) fn reset(&mut self) {
        for channel in &mut self.channels {
            channel.reset();
        }
        self.next_edge = None;
        self.pending = None;
    }

    /// Inspect a programmed write register without changing its pointer.
    #[must_use]
    pub fn write_register_value(&self, port: SerialPort, register: usize) -> Option<u8> {
        self.channels[port.index()].wr.get(register).copied()
    }

    /// Inspect status register RR0 without changing the register pointer.
    #[must_use]
    pub fn status(&self, port: SerialPort) -> u8 {
        let index = port.index();
        let pending =
            index.is_multiple_of(2) && matches!(self.priority(index), Priority::Pending(_));
        self.channels[index].rr0() | (u8::from(pending) << 1)
    }

    /// Return the configured asynchronous bit rate, if the port has a clock.
    #[must_use]
    pub fn baud(&self, port: SerialPort) -> Option<f64> {
        self.clock(port)
            .map(|clock| clock.baud(self.channels[port.index()].clock_multiplier()))
    }

    /// Number of frames received by the selected SIO channel since power-on.
    #[must_use]
    pub fn received(&self, port: SerialPort) -> u64 {
        self.channels[port.index()].received
    }

    /// Number of frames transmitted by the selected SIO channel since power-on.
    #[must_use]
    pub fn transmitted(&self, port: SerialPort) -> u64 {
        self.channels[port.index()].transmitted
    }

    /// Queue a byte at the host endpoint until the guest enables its receiver.
    ///
    /// Keyboard frames use fixed 8N1 timing. Other endpoints use the guest's
    /// selected asynchronous framing and clock.
    pub fn queue_receive(&mut self, port: SerialPort, byte: u8) {
        self.channels[port.index()].queue(byte);
        self.next_edge = Some(0);
    }

    /// Count host input bytes that have yet to finish shifting into the SIO.
    #[must_use]
    pub fn pending_receive(&self, port: SerialPort) -> usize {
        self.channels[port.index()].pending_input()
    }

    /// Take the next byte that has completed transmission on this port.
    pub fn take_transmitted(&mut self, port: SerialPort) -> Option<u8> {
        self.take_transmitted_frame(port).map(|frame| frame.byte)
    }

    /// Take the next completed frame and its absolute emulated edge times.
    pub fn take_transmitted_frame(&mut self, port: SerialPort) -> Option<TransmittedFrame> {
        self.channels[port.index()].take_output()
    }

    /// Limit completed frames retained for a host endpoint. None means unlimited.
    ///
    /// The oldest frames are retained. New frames beyond the limit are dropped;
    /// lowering the limit drops the newest queued frames. A zero limit drops all.
    /// The limit and overflow flag survive SIO reset with the endpoint queue.
    pub fn set_transmit_queue_limit(&mut self, port: SerialPort, limit: Option<usize>) {
        self.channels[port.index()].set_output_limit(limit);
    }

    /// Return and clear the endpoint's sticky completed-frame overflow flag.
    pub fn take_transmit_overflow(&mut self, port: SerialPort) -> bool {
        self.channels[port.index()].take_output_overflow()
    }

    /// Return the start edge of the frame currently in the transmit shift register.
    pub fn transmit_start_edge(&self, port: SerialPort) -> Option<u64> {
        self.channels[port.index()].transmit_start_edge()
    }

    /// Drive connector CTS and DCD inputs. The keyboard pins are hard-wired,
    /// and the printer has a fixed asserted DCD.
    pub fn set_modem_inputs(&mut self, port: SerialPort, cts: bool, dcd: bool) {
        if port != SerialPort::Keyboard {
            self.channels[port.index()].set_modem(cts, dcd || port == SerialPort::Printer);
            self.next_edge = Some(0);
            self.update_interrupt();
        }
    }

    /// Override the expansion channel's clock in hertz. Zero disconnects it.
    ///
    /// The setting survives reset and applies to frames started after the change.
    pub fn set_expansion_clock(&mut self, hz: u32) {
        self.expansion_clock_hz = Some(hz);
        self.next_edge = Some(0);
    }

    pub(crate) fn tick(&mut self, now: u64) {
        if !self.next_edge.is_some_and(|edge| now >= edge) {
            return;
        }
        let mut next = None;
        for port in SerialPort::ALL {
            let clock = self.clock(port);
            if let Some(due) =
                self.channels[port.index()].advance(now, clock, port == SerialPort::Keyboard)
            {
                next = Some(next.map_or(due, |previous: u64| previous.min(due)));
            }
        }
        self.next_edge = next;
        self.update_interrupt();
    }

    fn clock(&self, port: SerialPort) -> Option<Clock> {
        let baud_select = match port {
            SerialPort::Keyboard => return Some(KEYBOARD_CLOCK),
            SerialPort::Expansion => {
                return match self.expansion_clock_hz {
                    Some(0) => None,
                    Some(hz) => Some(Clock {
                        edges: u64::from(crate::cpu::CPU_EDGES_PER_SECOND),
                        cycles: u64::from(hz),
                    }),
                    // U17 B shares U11 B's keyboard clock on the Universal board.
                    None => self.universal_board.then_some(KEYBOARD_CLOCK),
                };
            }
            SerialPort::Modem => self.baud_select[0],
            SerialPort::Printer => self.baud_select[1],
        };
        baud_select.map(|code| Clock {
            edges: BAUD_DIVISORS[usize::from(code)] * u64::from(crate::cpu::CPU_EDGES_PER_SECOND),
            cycles: CRYSTAL_HZ,
        })
    }

    /// Latch the lower data nibble on either COM8116 strobe.
    pub(crate) fn write_baud(&mut self, address: u16, data: u8) {
        self.baud_select[usize::from((address >> 3) & 1)] = Some(data & 0x0f);
        self.next_edge = Some(0);
    }

    pub(crate) fn read(&mut self, address: u16) -> u8 {
        let port = SerialPort::from_address(address);
        let index = port.index();
        if address & 2 == 0 {
            let data = self.channels[index].read_data();
            self.update_interrupt();
            return data;
        }
        let register = std::mem::take(&mut self.channels[index].pointer);
        match register {
            0 => self.status(port),
            1 => self.channels[index].rr1(),
            2 if index & 1 != 0 => {
                let pending = match self.priority(index - 1) {
                    Priority::Pending(request) => Some(request),
                    _ => None,
                };
                self.vector(index, pending)
            }
            _ => 0,
        }
    }

    pub(crate) fn write(&mut self, address: u16, data: u8) {
        let index = SerialPort::from_address(address).index();
        let channel = &mut self.channels[index];
        if address & 2 == 0 {
            channel.write_data(data);
        } else {
            let register = std::mem::take(&mut channel.pointer);
            if register == 0 {
                match channel.command(data) {
                    InterruptControl::Return if index & 1 == 0 => {
                        self.release_interrupt(index);
                    }
                    InterruptControl::ChannelReset if index & 1 == 0 => {
                        // A reset on channel A also resets this SIO's priority logic.
                        self.channels[index + 1].in_service = 0;
                    }
                    _ => {}
                }
            } else if register != 2 || index & 1 != 0 {
                channel.write_register(register, data);
            }
        }
        self.next_edge = Some(0);
        self.update_interrupt();
    }

    /// Assert INT for the highest-priority request not blocked by an in-service source.
    #[must_use]
    pub fn irq(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn acknowledge(&mut self) -> u8 {
        let Some(pending) = self.pending else {
            return NO_VECTOR;
        };
        let vector = self.vector(pending.channel | 1, Some(pending));
        self.channels[pending.channel].in_service |= 1 << pending.source;
        self.update_interrupt();
        vector
    }

    /// Both chips see RETI on M1. U27 sees IEI before U23.
    pub(crate) fn reti(&mut self) {
        if !self.release_interrupt(2) {
            self.release_interrupt(0);
        }
        self.update_interrupt();
    }

    fn release_interrupt(&mut self, first: usize) -> bool {
        for channel in &mut self.channels[first..first + 2] {
            if channel.in_service != 0 {
                channel.in_service &= channel.in_service - 1;
                return true;
            }
        }
        false
    }

    fn update_interrupt(&mut self) {
        self.pending = match self.priority(2) {
            Priority::Pending(request) => Some(request),
            Priority::Blocked => None,
            Priority::Idle => match self.priority(0) {
                Priority::Pending(request) => Some(request),
                _ => None,
            },
        };
    }

    fn priority(&self, first: usize) -> Priority {
        for (offset, channel) in self.channels[first..first + 2].iter().enumerate() {
            let requests = channel.requests();
            for (source, request) in requests.into_iter().enumerate() {
                if channel.in_service & (1 << source) != 0 {
                    return Priority::Blocked;
                }
                if let Some(special) = request {
                    return Priority::Pending(Request {
                        channel: first + offset,
                        source,
                        special,
                    });
                }
            }
        }
        Priority::Idle
    }

    /// WR2 belongs to channel B. In status-vector mode it replaces vector bits 3–1.
    fn vector(&self, channel_b: usize, request: Option<Request>) -> u8 {
        let channel = &self.channels[channel_b];
        let base = channel.wr[2];
        if channel.wr[1] & 4 == 0 {
            return base;
        }
        let code = request.map_or(6, |request| {
            let status = match (request.source, request.special) {
                (0, false) => 4,
                (0, true) => 6,
                (1, _) => 0,
                _ => 2,
            };
            status | if request.channel & 1 == 0 { 8 } else { 0 }
        });
        (base & !0x0e) | code
    }
}

#[cfg(test)]
mod tests;
