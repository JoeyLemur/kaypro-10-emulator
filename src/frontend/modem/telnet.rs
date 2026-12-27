//! Telnet framing and the options used by interactive BBS sessions.

use std::collections::VecDeque;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;
const BINARY: u8 = 1;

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

    pub(super) fn send(&self, byte: u8, output: &mut VecDeque<u8>) {
        output.push_back(byte);
        if byte == IAC {
            output.push_back(IAC);
        } else if byte == b'\r' && self.local & BINARY == 0 {
            output.push_back(0);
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
        telnet.send(b'\r', &mut output);
        telnet.receive(&[IAC, DO, 0], &mut input, &mut output);
        telnet.send(b'\r', &mut output);
        telnet.send(IAC, &mut output);
        assert_eq!(output, [b'\r', 0, IAC, WILL, 0, b'\r', IAC, IAC]);
    }
}
