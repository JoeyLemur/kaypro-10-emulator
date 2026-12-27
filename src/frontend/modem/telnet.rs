//! Telnet framing and the options used by interactive BBS sessions.

use kaypro_10_emulator::cpu::CPU_EDGES_PER_SECOND;
use std::collections::VecDeque;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const BINARY: u8 = 1;
/// Allow a maximum-length asynchronous frame plus 20 ms of guest idle time.
pub(super) fn cr_wait(baud: Option<u32>) -> u64 {
    let baud = u64::from(baud.unwrap_or(300).max(1));
    let edges_per_second = u64::from(CPU_EDGES_PER_SECOND);
    (12 * edges_per_second).div_ceil(baud) + edges_per_second / 50
}

#[derive(Default)]
enum Parse {
    #[default]
    Data,
    Command,
    Option(u8),
    Subnegotiation,
    SubnegotiationCommand,
}

/// Track enabled options in each direction and decode across TCP reads.
#[derive(Default)]
pub(super) struct Telnet {
    state: Parse,
    local: u8,
    remote: u8,
    after_cr: bool,
    pending_cr: Option<u64>,
}

impl Telnet {
    pub(super) fn receive(
        &mut self,
        bytes: &[u8],
        input: &mut VecDeque<u8>,
        output: &mut VecDeque<u8>,
    ) {
        for &byte in bytes {
            self.state = match self.state {
                Parse::Data if byte == IAC => Parse::Command,
                Parse::Data => {
                    self.data_byte(byte, input);
                    Parse::Data
                }
                Parse::Command => match byte {
                    WILL | WONT | DO | DONT => Parse::Option(byte),
                    SB => Parse::Subnegotiation,
                    IAC => {
                        self.data_byte(byte, input);
                        Parse::Data
                    }
                    _ => Parse::Data,
                },
                Parse::Option(command) => {
                    self.negotiate(command, byte, output);
                    Parse::Data
                }
                Parse::Subnegotiation if byte == IAC => Parse::SubnegotiationCommand,
                Parse::SubnegotiationCommand if byte == SE => Parse::Data,
                Parse::Subnegotiation | Parse::SubnegotiationCommand => Parse::Subnegotiation,
            };
        }
    }

    pub(super) fn send(&mut self, byte: u8, edge: u64, output: &mut VecDeque<u8>) {
        if self.pending_cr.take().is_some() {
            output.push_back(b'\r');
            if byte == b'\n' {
                output.push_back(b'\n');
                return;
            }
            output.push_back(0);
        }
        if byte == b'\r' && self.local & BINARY == 0 {
            self.pending_cr = Some(edge);
        } else {
            output.push_back(byte);
            if byte == IAC {
                output.push_back(IAC);
            }
        }
    }

    pub(super) fn flush_due(&mut self, edge: u64, wait: u64, output: &mut VecDeque<u8>) {
        if self
            .pending_cr
            .is_some_and(|at| edge.saturating_sub(at) >= wait)
        {
            self.flush_cr(output);
        }
    }

    fn flush_cr(&mut self, output: &mut VecDeque<u8>) {
        if self.pending_cr.take().is_some() {
            output.extend([b'\r', 0]);
        }
    }

    fn data_byte(&mut self, byte: u8, input: &mut VecDeque<u8>) {
        let binary = self.remote & BINARY != 0;
        if binary || !self.after_cr || byte != 0 {
            input.push_back(byte);
        }
        self.after_cr = !binary && byte == b'\r';
    }

    fn negotiate(&mut self, command: u8, option: u8, output: &mut VecDeque<u8>) {
        // Finish the old NVT sequence before changing the transmit mode.
        let binary_enabled = self.local & BINARY != 0;
        if option == 0
            && ((command == DO && !binary_enabled) || (command == DONT && binary_enabled))
        {
            self.flush_cr(output);
        }
        let mask = 1u8.checked_shl(u32::from(option)).unwrap_or(0);
        let (active, yes, no, allowed) = match command {
            WILL | WONT => (&mut self.remote, DO, DONT, matches!(option, 0 | 1 | 3)),
            _ => (&mut self.local, WILL, WONT, matches!(option, 0 | 3)),
        };
        if matches!(command, WILL | DO) {
            if !allowed {
                output.extend([IAC, no, option]);
            } else if *active & mask == 0 {
                *active |= mask;
                output.extend([IAC, yes, option]);
            }
        } else if *active & mask != 0 {
            *active &= !mask;
            output.extend([IAC, no, option]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_options_and_keeps_only_guest_data() {
        let mut telnet = Telnet::default();
        let mut input = VecDeque::new();
        let mut output = VecDeque::new();
        telnet.receive(&[IAC, WILL], &mut input, &mut output);
        telnet.receive(
            &[1, IAC, WILL, 1, IAC, DO, 24, b'X', b'\r'],
            &mut input,
            &mut output,
        );
        telnet.receive(
            &[0, IAC, SB, 24, 1, IAC, SE, IAC, IAC],
            &mut input,
            &mut output,
        );
        assert_eq!(input, [b'X', b'\r', IAC]);
        assert_eq!(output, [IAC, DO, 1, IAC, WONT, 24]);
        output.clear();
        let now = 0;
        telnet.send(b'\r', now, &mut output);
        telnet.receive(&[IAC, DO, 0], &mut input, &mut output);
        telnet.send(b'\r', now, &mut output);
        telnet.send(IAC, now, &mut output);
        assert_eq!(output, [b'\r', 0, IAC, WILL, 0, b'\r', IAC, IAC]);
    }

    #[test]
    fn nvt_preserves_crlf_and_bounds_bare_cr_delay() {
        let mut telnet = Telnet::default();
        let mut output = VecDeque::new();
        let now = 0;
        for &byte in b"a\r\nb\rc\r\r\n\xff" {
            telnet.send(byte, now, &mut output);
        }
        assert_eq!(output, b"a\r\nb\r\0c\r\0\r\n\xff\xff");
        telnet.send(b'\r', now, &mut output);
        let wait = cr_wait(Some(9600));
        telnet.flush_due(now + wait / 2, wait, &mut output);
        assert_eq!(output.len(), 13);
        telnet.flush_due(now + wait, wait, &mut output);
        telnet.send(b'\n', now + wait, &mut output);
        assert!(
            output
                .iter()
                .copied()
                .eq(b"a\r\nb\r\0c\r\0\r\n\xff\xff\r\0\n".iter().copied())
        );
    }

    #[test]
    fn redundant_binary_refusal_keeps_pending_nvt_newline() {
        let mut telnet = Telnet::default();
        let mut output = VecDeque::new();
        let now = 0;
        telnet.send(b'\r', now, &mut output);
        telnet.receive(&[IAC, DONT, 0], &mut VecDeque::new(), &mut output);
        telnet.send(b'\n', now, &mut output);
        assert_eq!(output, *b"\r\n");
    }

    #[test]
    fn low_baud_crlf_survives_separate_and_delayed_pumps() {
        let mut telnet = Telnet::default();
        let mut output = VecDeque::new();
        let now = 0;
        let wait = cr_wait(Some(300));
        let forty_ms = u64::from(CPU_EDGES_PER_SECOND) / 25;
        assert!(wait > forty_ms);
        telnet.send(b'\r', now, &mut output);
        telnet.flush_due(now + forty_ms, wait, &mut output);
        assert!(output.is_empty());
        // A delayed pump drains completed TX before checking the deadline.
        let later = now + u64::from(CPU_EDGES_PER_SECOND) / 5;
        telnet.send(b'\n', later, &mut output);
        telnet.flush_due(later, wait, &mut output);
        assert!(output.iter().copied().eq(b"\r\n".iter().copied()));
        output.clear();
        telnet.send(b'\r', later, &mut output);
        telnet.flush_due(later + wait, wait, &mut output);
        assert!(output.iter().copied().eq(b"\r\0".iter().copied()));
    }
}
