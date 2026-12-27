//! Hayes command mode and outbound TCP calls for the Serial Data port.

mod telnet;

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use kayproemu::serial::{SerialPort, SerialPorts};
use serde::{Deserialize, Serialize};

use telnet::Telnet;

const PORT: SerialPort = SerialPort::Modem;
const DEFAULT_TCP_PORT: u16 = 23;
const COMMAND_LIMIT: usize = 256;
const SOCKET_BUFFER: usize = 8192;
const SERIAL_WINDOW: usize = 64;

/// The persisted choice of endpoint and wire protocol.
#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ModemMode {
    #[default]
    Off,
    Raw,
    Telnet,
}

impl ModemMode {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Off => "Disabled",
            Self::Raw => "Raw TCP",
            Self::Telnet => "Telnet",
        }
    }

    pub(super) fn is_off(&self) -> bool {
        *self == Self::Off
    }
}

/// Settings changed through the guest's AT command interface.
struct Profile {
    echo: bool,
    quiet: bool,
    verbose: bool,
    always_carrier: bool,
    hangup_on_dtr: bool,
    extended_result: bool,
    dial_seconds: u8,
    escape_character: u8,
    guard_ticks: u8,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            echo: true,
            quiet: false,
            verbose: true,
            always_carrier: false,
            hangup_on_dtr: false,
            extended_result: false,
            dial_seconds: 10,
            escape_character: b'+',
            guard_ticks: 50,
        }
    }
}

#[derive(Clone, Copy)]
enum ResultCode {
    Ok,
    Connect,
    NoCarrier,
    Error,
}

enum Link {
    Idle,
    Dialing {
        result: Receiver<io::Result<TcpStream>>,
        deadline: Instant,
    },
    Connected(Box<Call>),
}

/// The GUI endpoint. Guest framing and status latches still belong to the SIO.
pub(super) struct VirtualModem {
    mode: ModemMode,
    profile: Profile,
    link: Link,
    line: Vec<u8>,
    line_overflow: bool,
    replies: VecDeque<u8>,
    dtr: bool,
    pins: (bool, bool),
    baud: Option<u32>,
}

impl VirtualModem {
    pub(super) fn new(mode: ModemMode) -> Self {
        Self {
            mode,
            profile: Profile::default(),
            link: Link::Idle,
            line: Vec::new(),
            line_overflow: false,
            replies: VecDeque::new(),
            dtr: false,
            pins: (false, false),
            baud: None,
        }
    }

    pub(super) fn mode(&self) -> ModemMode {
        self.mode
    }

    pub(super) fn status(&self) -> &'static str {
        match &self.link {
            Link::Idle => self.mode.label(),
            Link::Dialing { .. } => "Dialing",
            Link::Connected(call) if call.online => "Online",
            Link::Connected(_) => "Online command mode",
        }
    }

    pub(super) fn button_label(&self) -> &'static str {
        match (&self.link, self.mode) {
            (Link::Dialing { .. }, _) => "Modem Dialing",
            (Link::Connected(call), _) if call.online => "Modem Online",
            (Link::Connected(_), _) => "Modem Command",
            (Link::Idle, ModemMode::Raw) => "Modem Raw TCP",
            (Link::Idle, ModemMode::Telnet) => "Modem Telnet",
            (Link::Idle, ModemMode::Off) => "Modem",
        }
    }

    pub(super) fn has_call(&self) -> bool {
        !matches!(self.link, Link::Idle)
    }

    /// Change wire protocols between calls and clear unfinished commands.
    pub(super) fn set_mode(&mut self, mode: ModemMode) {
        if self.mode != mode {
            self.hang_up();
            self.mode = mode;
            self.line.clear();
            self.line_overflow = false;
            if mode.is_off() {
                self.replies.clear();
            }
        }
    }

    /// End the current call or cancel a pending dial from the GUI.
    pub(super) fn hang_up(&mut self) {
        if self.has_call() {
            self.link = Link::Idle;
            self.result(ResultCode::NoCarrier);
        }
    }

    /// Exchange only the modem connector's bytes and signals at a frame boundary.
    pub(super) fn pump(&mut self, serial: &mut SerialPorts, now: Instant) {
        if self.mode.is_off() {
            self.set_pins(serial, false, false);
            return;
        }
        self.baud = serial.baud(PORT).map(|baud| baud.round() as u32);
        let dtr = serial
            .write_register_value(PORT, 5)
            .is_some_and(|wr5| wr5 & 0x80 != 0);
        if self.dtr && !dtr && self.profile.hangup_on_dtr {
            self.hang_up();
        }
        self.dtr = dtr;

        self.poll_link(now);
        while self.can_send()
            && let Some(byte) = serial.take_transmitted(PORT)
        {
            self.send(byte, now);
        }
        // Completed TX frames may already be queued after a delayed host pump.
        // Consume them before deciding that a held CR was a bare CR. Under
        // backpressure, defer the decision until the remaining TX can drain.
        if self.can_send()
            && let Link::Connected(call) = &mut self.link
            && let Some(telnet) = &mut call.telnet
        {
            telnet.flush_due(now, telnet::cr_wait(self.baud), &mut call.outgoing);
        }
        let carrier = self.profile.always_carrier || matches!(self.link, Link::Connected(_));
        self.set_pins(serial, self.can_send(), carrier);
        for _ in serial.pending_receive(PORT)..SERIAL_WINDOW {
            let Some(byte) = self.receive() else { break };
            serial.queue_receive(PORT, byte);
        }
    }

    fn set_pins(&mut self, serial: &mut SerialPorts, cts: bool, dcd: bool) {
        if self.pins != (cts, dcd) {
            serial.set_modem_inputs(PORT, cts, dcd);
            self.pins = (cts, dcd);
        }
    }

    fn can_send(&self) -> bool {
        self.replies.len() < SOCKET_BUFFER - COMMAND_LIMIT
            // A single byte can release three held escape bytes and a pending CR.
            && !matches!(&self.link, Link::Connected(call) if call.online && call.outgoing.len() >= SOCKET_BUFFER - 16)
    }

    fn receive(&mut self) -> Option<u8> {
        self.replies.pop_front().or_else(|| match &mut self.link {
            Link::Connected(call) if call.online => call.incoming.pop_front(),
            _ => None,
        })
    }

    fn poll_link(&mut self, now: Instant) {
        match &mut self.link {
            Link::Idle => {}
            Link::Dialing { deadline, .. } if now >= *deadline => self.hang_up(),
            Link::Dialing { result, .. } => match result.try_recv() {
                Ok(Ok(stream)) => {
                    self.link = Link::Connected(Box::new(Call::new(stream, self.mode, now)));
                    self.result(ResultCode::Connect);
                }
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => self.hang_up(),
                Err(TryRecvError::Empty) => {}
            },
            Link::Connected(call) => {
                let escaped = call.check_escape(now, &self.profile);
                if !call.poll_socket().unwrap_or(false) {
                    if call.online {
                        self.replies.append(&mut call.incoming);
                    }
                    self.hang_up();
                } else if escaped {
                    self.result(ResultCode::Ok);
                }
            }
        }
    }

    fn send(&mut self, byte: u8, now: Instant) {
        match &mut self.link {
            Link::Connected(call) if call.online => {
                call.send(byte, now, &self.profile);
                if call.check_escape(now, &self.profile) {
                    self.result(ResultCode::Ok);
                }
            }
            Link::Dialing { .. } => {
                // Terminals commonly send LF immediately after the dial command's CR.
                if byte != b'\n' {
                    self.hang_up();
                }
            }
            _ => self.command_byte(byte),
        }
    }

    fn command_byte(&mut self, byte: u8) {
        match byte {
            b'\r' => {
                if self.profile.echo {
                    self.replies.push_back(byte);
                }
                let line = std::mem::take(&mut self.line);
                if std::mem::take(&mut self.line_overflow) {
                    self.result(ResultCode::Error);
                } else if !line.is_empty() {
                    let command = String::from_utf8(line).expect("AT command input is ASCII");
                    if let Some(code) = self.execute(&command.to_ascii_uppercase()) {
                        self.result(code);
                    }
                }
            }
            8 | 127 => {
                if self.line.pop().is_some() && self.profile.echo {
                    self.replies.extend(b"\x08 \x08");
                }
            }
            b' '..=b'~' => {
                if self.profile.echo {
                    self.replies.push_back(byte);
                }
                if self.line.len() < COMMAND_LIMIT {
                    self.line.push(byte);
                } else {
                    self.line_overflow = true;
                }
            }
            _ => {}
        }
    }

    fn execute(&mut self, line: &str) -> Option<ResultCode> {
        let Some(mut commands) = line.trim_ascii().strip_prefix("AT") else {
            return Some(ResultCode::Error);
        };
        while let Some(command) = commands.trim_ascii_start().as_bytes().first().copied() {
            commands = &commands.trim_ascii_start()[1..];
            if command == b'D' {
                return self.dial(commands);
            }
            if command == b'S' {
                if !self.register_command(&mut commands) {
                    return Some(ResultCode::Error);
                }
                continue;
            }
            let command = if command == b'&' {
                let Some((letter, rest)) = split_command(commands) else {
                    return Some(ResultCode::Error);
                };
                commands = rest;
                [b'&', letter]
            } else {
                [0, command]
            };
            let Some(value) = number(&mut commands) else {
                return Some(ResultCode::Error);
            };
            match (command, value) {
                ([0, b'E'], 0 | 1) => self.profile.echo = value != 0,
                ([0, b'Q'], 0 | 1) => self.profile.quiet = value != 0,
                ([0, b'V'], 0 | 1) => self.profile.verbose = value != 0,
                ([0, b'X'], 0..=4) => self.profile.extended_result = value != 0,
                ([0, b'M'], 0..=3) | ([0, b'L'], 0..=3) => {} // No speaker on the virtual modem.
                ([0, b'H'], 0) => self.link = Link::Idle,
                ([0, b'O'], 0) if commands.trim_ascii().is_empty() => {
                    if let Link::Connected(call) = &mut self.link {
                        call.online = true;
                        return Some(ResultCode::Connect);
                    }
                    return Some(ResultCode::NoCarrier);
                }
                ([0, b'Z'], 0) => {
                    self.link = Link::Idle;
                    self.profile = Profile::default();
                }
                ([b'&', b'F'], 0) => self.profile = Profile::default(),
                ([b'&', b'C'], 0 | 1) => self.profile.always_carrier = value == 0,
                ([b'&', b'D'], 0 | 2) => self.profile.hangup_on_dtr = value == 2,
                _ => return Some(ResultCode::Error),
            }
        }
        Some(ResultCode::Ok)
    }

    /// Read or change the registers used by a dial-out session.
    fn register_command(&mut self, commands: &mut &str) -> bool {
        let Some(register) = number(commands) else {
            return false;
        };
        let current = match register {
            0 => 0,
            2 => self.profile.escape_character,
            7 => self.profile.dial_seconds,
            12 => self.profile.guard_ticks,
            _ => return false,
        };
        if let Some(rest) = commands.strip_prefix('?') {
            *commands = rest;
            self.replies.extend(format!("\r\n{current:03}\r\n").bytes());
            return true;
        }
        let Some(rest) = commands.strip_prefix('=') else {
            return false;
        };
        *commands = rest;
        let Some(value) = number(commands) else {
            return false;
        };
        match (register, value) {
            (0, 0) => {} // Dial-out sessions have no auto-answer.
            (2, _) => self.profile.escape_character = value,
            (7, 1..=255) => self.profile.dial_seconds = value,
            (12, _) => self.profile.guard_ticks = value,
            _ => return false,
        }
        true
    }

    fn dial(&mut self, target: &str) -> Option<ResultCode> {
        if self.has_call() {
            return Some(ResultCode::Error);
        }
        let target = target.trim_ascii();
        let target = target.strip_prefix(['T', 'P']).unwrap_or(target);
        let Some((host, port)) = tcp_address(target) else {
            return Some(ResultCode::Error);
        };
        let host = host.to_owned();
        let deadline = Instant::now() + Duration::from_secs(u64::from(self.profile.dial_seconds));
        let (sender, receiver) = mpsc::channel();
        // DNS and connect can block, even when subsequent socket I/O is nonblocking.
        if thread::Builder::new()
            .name("kaypro-modem-dial".into())
            .spawn(move || {
                let _ = sender.send(connect(&host, port, deadline));
            })
            .is_err()
        {
            return Some(ResultCode::NoCarrier);
        }
        self.link = Link::Dialing {
            result: receiver,
            deadline,
        };
        None
    }

    fn result(&mut self, result: ResultCode) {
        if self.profile.quiet {
            return;
        }
        if self.profile.verbose {
            let text = match result {
                ResultCode::Ok => "OK",
                ResultCode::Connect => "CONNECT",
                ResultCode::NoCarrier => "NO CARRIER",
                ResultCode::Error => "ERROR",
            };
            self.replies.extend(b"\r\n");
            self.replies.extend(text.bytes());
            if matches!(result, ResultCode::Connect)
                && self.profile.extended_result
                && let Some(baud) = self.baud
            {
                self.replies.extend(format!(" {baud}").bytes());
            }
            self.replies.extend(b"\r\n");
        } else {
            let number = match result {
                ResultCode::Ok => b'0',
                ResultCode::Connect => b'1',
                ResultCode::NoCarrier => b'3',
                ResultCode::Error => b'4',
            };
            self.replies.extend([number, b'\r']);
        }
    }
}

/// Consume an optional decimal Hayes argument, where omitted means zero.
fn number(input: &mut &str) -> Option<u8> {
    let count = input.bytes().take_while(u8::is_ascii_digit).count();
    if count == 0 {
        return Some(0);
    }
    let (digits, rest) = input.split_at(count);
    *input = rest;
    digits.parse().ok()
}

fn split_command(input: &str) -> Option<(u8, &str)> {
    let (&first, _) = input.as_bytes().split_first()?;
    Some((first, &input[1..]))
}

/// Split a hostname, IPv4 address, or bracketed IPv6 address from its port.
fn tcp_address(target: &str) -> Option<(&str, u16)> {
    let target = target.trim_ascii();
    let (host, port) = if let Some(address) = target.strip_prefix('[') {
        let (host, suffix) = address.split_once(']')?;
        if !matches!(host.parse::<IpAddr>(), Ok(IpAddr::V6(_))) {
            return None;
        }
        let port = if suffix.is_empty() {
            DEFAULT_TCP_PORT
        } else {
            suffix.strip_prefix(':')?.parse().ok()?
        };
        (host, port)
    } else if target.parse::<IpAddr>().is_ok() {
        (target, DEFAULT_TCP_PORT)
    } else if let Some((host, port)) = target.split_once(':') {
        (host, port.parse().ok()?)
    } else {
        (target, DEFAULT_TCP_PORT)
    };
    (!host.is_empty()
        && port != 0
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'_')))
    .then_some((host, port))
}

fn connect(host: &str, port: u16, deadline: Instant) -> io::Result<TcpStream> {
    for address in (host, port).to_socket_addrs()? {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if let Ok(stream) = TcpStream::connect_timeout(&address, remaining) {
            stream.set_nonblocking(true)?;
            stream.set_nodelay(true)?;
            return Ok(stream);
        }
    }
    Err(io::Error::other("could not connect to BBS"))
}

/// A nonblocking socket with bounded queues in each direction.
struct Call {
    stream: TcpStream,
    telnet: Option<Telnet>,
    incoming: VecDeque<u8>,
    outgoing: VecDeque<u8>,
    online: bool,
    last_send: Instant,
    escapes: u8,
}

impl Call {
    fn new(stream: TcpStream, mode: ModemMode, now: Instant) -> Self {
        Self {
            stream,
            telnet: (mode == ModemMode::Telnet).then(Telnet::default),
            incoming: VecDeque::new(),
            outgoing: VecDeque::new(),
            online: true,
            last_send: now,
            escapes: 0,
        }
    }

    fn check_escape(&mut self, now: Instant, profile: &Profile) -> bool {
        let guard = guard_time(profile);
        if self.escapes == 0
            || (guard.is_zero() && self.escapes < 3)
            || now.duration_since(self.last_send) < guard
        {
            return false;
        }
        if self.escapes == 3 {
            self.escapes = 0;
            self.online = false;
            return true;
        }
        self.flush_escapes(profile.escape_character);
        false
    }

    fn send(&mut self, byte: u8, now: Instant, profile: &Profile) {
        let starts_escape =
            self.escapes == 0 && now.duration_since(self.last_send) >= guard_time(profile);
        if byte == profile.escape_character
            && byte < 128
            && (starts_escape || (1..3).contains(&self.escapes))
        {
            self.escapes += 1;
        } else {
            self.flush_escapes(profile.escape_character);
            self.data_byte(byte, now);
        }
        self.last_send = now;
    }

    fn flush_escapes(&mut self, escape: u8) {
        for _ in 0..std::mem::take(&mut self.escapes) {
            self.data_byte(escape, self.last_send);
        }
    }

    fn data_byte(&mut self, byte: u8, now: Instant) {
        if let Some(telnet) = &mut self.telnet {
            telnet.send(byte, now, &mut self.outgoing);
        } else {
            self.outgoing.push_back(byte);
        }
    }

    /// Return false at EOF; leave unread bytes in TCP when the guest is behind.
    fn poll_socket(&mut self) -> io::Result<bool> {
        while !self.outgoing.is_empty() {
            match self.stream.write(self.outgoing.as_slices().0) {
                Ok(0) => return Ok(false),
                Ok(count) => {
                    self.outgoing.drain(..count);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        let mut buffer = [0; 1024];
        let mut count = buffer.len().min(SOCKET_BUFFER - self.incoming.len());
        if self.telnet.is_some() {
            // Leave room for option replies even when TCP is backed up.
            // A binary-mode negotiation may also flush a held CR.
            count = count.min((SOCKET_BUFFER.saturating_sub(self.outgoing.len() + 2)) / 3);
        }
        if count == 0 {
            return Ok(true);
        }
        match self.stream.read(&mut buffer[..count]) {
            Ok(0) => Ok(false),
            Ok(read) => {
                if let Some(telnet) = &mut self.telnet {
                    telnet.receive(&buffer[..read], &mut self.incoming, &mut self.outgoing);
                } else {
                    self.incoming.extend(&buffer[..read]);
                }
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(true)
            }
            Err(error) => Err(error),
        }
    }
}

fn guard_time(profile: &Profile) -> Duration {
    Duration::from_millis(u64::from(profile.guard_ticks) * 20)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hayes_profiles_control_echo_results_and_escape_timing() {
        let mut modem = VirtualModem::new(ModemMode::Raw);
        for &byte in b"ate0v0s12=5\r" {
            modem.command_byte(byte);
        }
        assert_eq!(modem.replies, b"ate0v0s12=5\r0\r".as_slice());
        assert_eq!(guard_time(&modem.profile), Duration::from_millis(100));
        modem.replies.clear();
        for &byte in b"ATS12?\rATO\rATZ\r" {
            modem.command_byte(byte);
        }
        assert_eq!(modem.replies, b"\r\n005\r\n0\r3\r\r\nOK\r\n".as_slice());
        assert!(modem.profile.echo && modem.profile.verbose);
    }

    #[test]
    fn accepts_hostnames_and_ip_addresses_with_optional_ports() {
        assert_eq!(tcp_address("bbs.example"), Some(("bbs.example", 23)));
        assert_eq!(tcp_address("bbs.example:2323"), Some(("bbs.example", 2323)));
        assert_eq!(tcp_address("[::1]:2323"), Some(("::1", 2323)));
        assert_eq!(tcp_address("[::1]"), Some(("::1", 23)));
        assert_eq!(tcp_address("127.0.0.1:0"), None);
        assert_eq!(tcp_address("[localhost]:23"), None);
        assert_eq!(tcp_address("bbs.example:70000"), None);
    }
}
