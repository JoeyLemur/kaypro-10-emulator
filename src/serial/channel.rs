//! Asynchronous transmit and receive state for one Z80 SIO channel.

use std::collections::VecDeque;

use super::TransmittedFrame;

pub(super) const PARITY_ERROR: u8 = 0x10;
pub(super) const RX_OVERRUN: u8 = 0x20;
pub(super) const FRAMING_ERROR: u8 = 0x40;

const RX_AVAILABLE: u8 = 0x01;
const TX_EMPTY: u8 = 0x04;
const DCD: u8 = 0x08;
const CTS: u8 = 0x20;
const TX_UNDERRUN: u8 = 0x40;
const FIFO_DEPTH: usize = 3;
const CHARACTER_BITS: [u8; 4] = [5, 7, 6, 8];

/// WR0 operations that also affect the controller's shared daisy chain.
pub(super) enum InterruptControl {
    Unchanged,
    ChannelReset,
    Return,
}

/// The ratio of CPU edges to cycles at a serial clock input.
#[derive(Clone, Copy)]
pub(super) struct Clock {
    pub(super) edges: u64,
    pub(super) cycles: u64,
}

impl Clock {
    /// Convert half-clock units to an emulated edge deadline.
    fn duration(self, clocks_doubled: u64) -> u64 {
        (self.edges * clocks_doubled).div_ceil(2 * self.cycles)
    }

    pub(super) fn baud(self, multiplier: u64) -> f64 {
        f64::from(crate::cpu::CPU_EDGES_PER_SECOND) * self.cycles as f64
            / (self.edges * multiplier) as f64
    }
}

#[derive(Clone, Copy)]
struct Received {
    data: u8,
    errors: u8,
    first: bool,
}

struct Shift<T> {
    start: u64,
    due: u64,
    data: T,
}

/// CPU registers and the async shift registers on a single channel.
pub(super) struct Channel {
    pub(super) wr: [u8; 8],
    pub(super) pointer: usize,
    pub(super) in_service: u8,
    pub(super) received: u64,
    pub(super) transmitted: u64,
    input: VecDeque<u8>,
    output: VecDeque<TransmittedFrame>,
    output_limit: Option<usize>,
    output_overflow: bool,
    fifo: VecDeque<Received>,
    receive: Option<Shift<Received>>,
    send: Option<Shift<u8>>,
    holding: Option<u8>,
    errors: u8,
    tx_interrupt: bool,
    first_rx: bool,
    underrun: bool,
    modem: u8,
    external_latch: Option<u8>,
    external_interrupt: bool,
}

impl Channel {
    pub(super) fn new(cts: bool, dcd: bool) -> Self {
        Self {
            wr: [0; 8],
            pointer: 0,
            in_service: 0,
            received: 0,
            transmitted: 0,
            input: VecDeque::new(),
            output: VecDeque::new(),
            output_limit: None,
            output_overflow: false,
            fifo: VecDeque::with_capacity(FIFO_DEPTH),
            receive: None,
            send: None,
            holding: None,
            errors: 0,
            tx_interrupt: false,
            first_rx: true,
            underrun: true,
            modem: modem_bits(cts, dcd),
            external_latch: None,
            external_interrupt: false,
        }
    }

    /// Reset SIO state while retaining the host endpoint's queued bytes and pins.
    pub(super) fn reset(&mut self) {
        self.wr = [0; 8];
        self.pointer = 0;
        self.in_service = 0;
        self.fifo.clear();
        self.receive = None;
        self.send = None;
        self.holding = None;
        self.errors = 0;
        self.tx_interrupt = false;
        self.first_rx = true;
        self.underrun = true;
        self.external_latch = None;
        self.external_interrupt = false;
    }

    pub(super) fn queue(&mut self, data: u8) {
        self.input.push_back(data);
    }

    pub(super) fn pending_input(&self) -> usize {
        self.input.len() + usize::from(self.receive.is_some())
    }

    pub(super) fn take_output(&mut self) -> Option<TransmittedFrame> {
        self.output.pop_front()
    }

    pub(super) fn set_output_limit(&mut self, limit: Option<usize>) {
        self.output_limit = limit;
        if let Some(limit) = limit
            && self.output.len() > limit
        {
            self.output.truncate(limit);
            self.output_overflow = true;
        }
    }

    pub(super) fn take_output_overflow(&mut self) -> bool {
        std::mem::take(&mut self.output_overflow)
    }

    pub(super) fn transmit_start_edge(&self) -> Option<u64> {
        self.send.as_ref().map(|frame| frame.start)
    }

    pub(super) fn set_modem(&mut self, cts: bool, dcd: bool) {
        let modem = modem_bits(cts, dcd);
        if self.modem != modem && self.external_latch.is_none() {
            self.external_latch = Some(modem);
            self.external_interrupt = self.wr[1] & 1 != 0;
        }
        self.modem = modem;
    }

    pub(super) fn clock_multiplier(&self) -> u64 {
        [1, 16, 32, 64][usize::from(self.wr[4] >> 6)]
    }

    fn stop_half_bits(&self) -> u64 {
        [0, 2, 3, 4][usize::from((self.wr[4] >> 2) & 3)]
    }

    fn receive_bits(&self) -> u8 {
        CHARACTER_BITS[usize::from(self.wr[3] >> 6)]
    }

    fn transmit_bits(&self, data: u8) -> u8 {
        match (self.wr[5] >> 5) & 3 {
            // In five-or-less mode each leading one shortens the word by one bit.
            0 => 5 - data.leading_ones().min(4) as u8,
            code => CHARACTER_BITS[usize::from(code)],
        }
    }

    fn rx_enabled(&self) -> bool {
        self.wr[3] & 1 != 0 && (self.wr[3] & 0x20 == 0 || self.modem & DCD != 0)
    }

    fn tx_enabled(&self) -> bool {
        self.wr[5] & 0x18 == 0x08 && (self.wr[3] & 0x20 == 0 || self.modem & CTS != 0)
    }

    fn frame_duration(&self, clock: Clock, bits: u8) -> u64 {
        let half_bits =
            2 * (1 + u64::from(bits) + u64::from(self.wr[4] & 1)) + self.stop_half_bits();
        clock.duration(half_bits * self.clock_multiplier())
    }

    pub(super) fn rr0(&self) -> u8 {
        self.external_latch.unwrap_or(self.modem)
            | (u8::from(!self.fifo.is_empty()) * RX_AVAILABLE)
            | (u8::from(self.holding.is_none()) * TX_EMPTY)
            | (u8::from(self.underrun) * TX_UNDERRUN)
    }

    pub(super) fn rr1(&self) -> u8 {
        let front_errors = self.fifo.front().map_or(0, |byte| byte.errors);
        self.errors | front_errors | u8::from(self.holding.is_none() && self.send.is_none())
    }

    pub(super) fn read_data(&mut self) -> u8 {
        let Some(&byte) = self.fifo.front() else {
            return 0;
        };
        // First-character mode locks a special-condition character until Error Reset.
        let special = (self.errors | byte.errors) & (RX_OVERRUN | FRAMING_ERROR);
        if (self.wr[1] >> 3) & 3 != 1 || special == 0 {
            self.fifo.pop_front();
            self.errors |= byte.errors & (PARITY_ERROR | RX_OVERRUN);
        }
        byte.data
    }

    pub(super) fn write_data(&mut self, data: u8) {
        self.holding = Some(data);
        self.tx_interrupt = false;
    }

    pub(super) fn write_register(&mut self, register: usize, value: u8) {
        self.wr[register] = value;
        if register == 3 && !self.rx_enabled() {
            self.receive = None;
        }
    }

    /// Apply WR0 and report commands that also affect interrupt priority.
    pub(super) fn command(&mut self, value: u8) -> InterruptControl {
        if value & 0xc0 == 0xc0 {
            self.underrun = false;
        }
        self.pointer = usize::from(value & 7);
        match (value >> 3) & 7 {
            2 => {
                // A change hidden by the latch becomes a new status event on reset.
                let changed = self
                    .external_latch
                    .is_some_and(|latched| latched != self.modem);
                self.external_latch = changed.then_some(self.modem);
                self.external_interrupt = changed && self.wr[1] & 1 != 0;
            }
            3 => {
                self.reset();
                return InterruptControl::ChannelReset;
            }
            4 => self.first_rx = true,
            5 => self.tx_interrupt = false,
            6 => {
                self.errors = 0;
                if let Some(front) = self.fifo.front_mut() {
                    front.errors = 0;
                }
            }
            7 => return InterruptControl::Return,
            _ => {}
        }
        InterruptControl::Unchanged
    }

    /// Report RX (with optional special vector), TX, and external/status requests.
    pub(super) fn requests(&self) -> [Option<bool>; 3] {
        let rx_mode = (self.wr[1] >> 3) & 3;
        let receive = self.fifo.front().and_then(|byte| {
            let mut special = self.errors | byte.errors;
            if matches!(rx_mode, 1 | 3) {
                special &= !PARITY_ERROR;
            }
            (rx_mode != 0 && (rx_mode != 1 || byte.first || special != 0)).then_some(special != 0)
        });
        [
            receive,
            (self.wr[1] & 2 != 0 && self.tx_interrupt).then_some(false),
            (self.wr[1] & 1 != 0 && self.external_interrupt).then_some(false),
        ]
    }

    /// Advance at byte boundaries. Keyboard input uses its own fixed 8N1 clock.
    pub(super) fn advance(
        &mut self,
        now: u64,
        clock: Option<Clock>,
        keyboard: bool,
    ) -> Option<u64> {
        if self.receive.as_ref().is_some_and(|frame| frame.due <= now) {
            let byte = self.receive.take().unwrap().data;
            if self.rx_enabled() {
                self.push_received(byte);
            }
        }
        if self.send.as_ref().is_some_and(|frame| frame.due <= now) {
            let frame = self.send.take().unwrap();
            if self
                .output_limit
                .is_none_or(|limit| self.output.len() < limit)
            {
                self.output.push_back(TransmittedFrame {
                    byte: frame.data,
                    start_edge: frame.start,
                    end_edge: frame.due,
                });
            } else {
                self.output_overflow = true;
            }
            self.transmitted += 1;
        }
        if let Some(clock) = clock
            && self.stop_half_bits() != 0
        {
            if self.receive.is_none()
                && self.rx_enabled()
                && let Some(data) = self.input.pop_front()
            {
                let bits = self.receive_bits();
                let expected = self.frame_duration(clock, bits);
                let (wire_duration, data, errors) = if keyboard {
                    let (sampled, errors) = self.sample_keyboard(data, bits);
                    (clock.duration(20 * 16), sampled, errors)
                } else {
                    let data = data & bit_mask(bits);
                    let parity = (self.wr[4] & 1 != 0).then(|| self.parity_bit(data));
                    (expected, receive_character(data, bits, parity), 0)
                };
                self.receive = Some(Shift {
                    start: now,
                    due: now + wire_duration,
                    data: Received {
                        data,
                        errors,
                        first: false,
                    },
                });
            }
            if self.send.is_none()
                && self.tx_enabled()
                && let Some(data) = self.holding.take()
            {
                let bits = self.transmit_bits(data);
                self.send = Some(Shift {
                    start: now,
                    due: now + self.frame_duration(clock, bits),
                    data: data & bit_mask(bits),
                });
                self.tx_interrupt = true;
            }
        }
        self.receive
            .iter()
            .map(|frame| frame.due)
            .chain(self.send.iter().map(|frame| frame.due))
            .min()
    }

    /// Sample the keyboard's start, eight data bits, and idle-high stop
    /// interval using the receiver's programmed clock multiplier.
    fn sample_keyboard(&self, data: u8, bits: u8) -> (u8, u8) {
        let wire = u16::from(data) << 1 | 0xfe00;
        let sample = |half_bit: u64| {
            let wire_bit = (half_bit * self.clock_multiplier() / 32).min(15);
            (wire >> wire_bit) as u8 & 1
        };
        let mut sampled = 0;
        for bit in 0..bits {
            sampled |= sample(3 + 2 * u64::from(bit)) << bit;
        }
        let mut stop = 3 + 2 * u64::from(bits);
        let mut errors = 0;
        let parity = if self.wr[4] & 1 != 0 {
            let parity = sample(stop);
            if parity != self.parity_bit(sampled) {
                errors |= PARITY_ERROR;
            }
            stop += 2;
            Some(parity)
        } else {
            None
        };
        if sample(stop) == 0 {
            errors |= FRAMING_ERROR;
        }
        (receive_character(sampled, bits, parity), errors)
    }

    /// Compute the bit carried on the wire using the programmed parity sense.
    fn parity_bit(&self, data: u8) -> u8 {
        (data.count_ones() as u8 & 1) ^ u8::from(self.wr[4] & 2 == 0)
    }

    fn push_received(&mut self, mut byte: Received) {
        self.received += 1;
        if (self.wr[1] >> 3) & 3 == 1 {
            byte.first = self.first_rx;
            self.first_rx = false;
        }
        if self.fifo.len() == FIFO_DEPTH {
            // A new character replaces the last entry when the three-stage FIFO is full.
            let last = self.fifo.pop_back().unwrap();
            byte.first |= last.first;
            byte.errors |= RX_OVERRUN;
        }
        self.fifo.push_back(byte);
    }
}

/// The SIO keeps parity after short words and fills unused high bits with ones.
fn receive_character(data: u8, bits: u8, parity: Option<u8>) -> u8 {
    if bits == 8 {
        return data;
    }
    let length = bits + u8::from(parity.is_some());
    (data | (parity.unwrap_or(0) << bits)) | !bit_mask(length)
}

fn bit_mask(bits: u8) -> u8 {
    u8::MAX >> (8 - bits)
}

fn modem_bits(cts: bool, dcd: bool) -> u8 {
    (u8::from(cts) * CTS) | (u8::from(dcd) * DCD)
}
