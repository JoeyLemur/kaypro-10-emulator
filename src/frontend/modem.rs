//! Hayes command mode and outbound TCP calls for the Serial Data port.

mod telnet;

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use kaypro_10_emulator::cpu::CPU_EDGES_PER_SECOND;
use kaypro_10_emulator::serial::{SerialPort, SerialPorts, TransmittedFrame};
use serde::{Deserialize, Serialize};

use telnet::Telnet;

const PORT: SerialPort = SerialPort::Modem;
const DEFAULT_TCP_PORT: u16 = 23;
const COMMAND_LIMIT: usize = 256;
const SOCKET_BUFFER: usize = 8192;
const SERIAL_WINDOW: usize = 64;
// A canceled dial can still occupy a worker until DNS or connect returns.
const MAX_DIAL_WORKERS: usize = 4;
// Leave room for a full host clock step at the COM8116's fastest 1× setting.
const SERIAL_TX_LIMIT: usize = 8192;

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
        // Dropping this end tells the worker to stop making connection attempts.
        _cancel: mpsc::Sender<()>,
        deadline: Instant,
        ready: Option<TcpStream>,
    },
    Connected(Box<Call>),
}

/// The GUI endpoint. Guest framing and status latches still belong to the SIO.
pub(super) struct VirtualModem {
    mode: ModemMode,
    attached_after: Option<u64>,
    profile: Profile,
    link: Link,
    dial_workers: Vec<thread::JoinHandle<()>>,
    line: Vec<u8>,
    line_overflow: bool,
    dial_lf_until: Option<u64>,
    replies: VecDeque<u8>,
    dtr: bool,
    pins: (bool, bool),
    baud: Option<u32>,
}

impl VirtualModem {
    pub(super) fn new(mode: ModemMode) -> Self {
        Self {
            mode,
            attached_after: None,
            profile: Profile::default(),
            link: Link::Idle,
            dial_workers: Vec::new(),
            line: Vec::new(),
            line_overflow: false,
            dial_lf_until: None,
            replies: VecDeque::new(),
            dtr: false,
            pins: (false, false),
            baud: None,
        }
    }

    pub(super) fn mode(&self) -> ModemMode {
        self.mode
    }

    /// Bound the completed frames held for this endpoint on a new machine.
    pub(super) fn limit_transmit_queue(serial: &mut SerialPorts) {
        serial.set_transmit_queue_limit(PORT, Some(SERIAL_TX_LIMIT));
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
    pub(super) fn set_mode(&mut self, mode: ModemMode, edge: u64) {
        if self.mode != mode {
            self.hang_up();
            self.mode = mode;
            self.attached_after = Some(edge);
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
            self.dial_lf_until = None;
            self.result(ResultCode::NoCarrier);
        }
    }

    /// Exchange only the modem connector's bytes and signals at a frame boundary.
    pub(super) fn pump(&mut self, serial: &mut SerialPorts, edge: u64, now: Instant) {
        let overflow = serial.take_transmit_overflow(PORT);
        if self.mode.is_off() || overflow {
            // CTS only stops guests using hardware flow control. Discard data
            // when disconnected or when a missing frame broke the byte stream.
            while serial.take_transmitted(PORT).is_some() {}
        }
        if self.mode.is_off() {
            self.set_pins(serial, false, false);
            return;
        }
        if overflow {
            // End a truncated call and require a fresh command line. A frame
            // already shifting still belongs to the interrupted transfer.
            self.attached_after = Some(edge);
            self.line.clear();
            self.line_overflow = true;
            self.hang_up();
        }
        self.baud = serial.baud(PORT).map(|baud| baud.round() as u32);
        let dtr = serial
            .write_register_value(PORT, 5)
            .is_some_and(|wr5| wr5 & 0x80 != 0);
        if self.dtr && !dtr && self.profile.hangup_on_dtr {
            self.hang_up();
        }
        self.dtr = dtr;

        while self.can_send()
            && let Some(frame) = serial.take_transmitted_frame(PORT)
        {
            // The shift register can finish a byte from before the mode change.
            if self
                .attached_after
                .is_none_or(|edge| frame.start_edge > edge)
            {
                self.send(frame, now);
            }
        }
        // Resolve serial idle timers only after draining completed TX. A
        // frame still shifting ends the wire silence at its start.
        let idle_through = self
            .can_send()
            .then(|| serial.transmit_start_edge(PORT).unwrap_or(edge));
        self.finish_transmit(edge, idle_through, now);
        self.poll_socket();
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

    /// Apply dial results on the host clock and serial idle deadlines on the guest clock.
    fn finish_transmit(&mut self, edge: u64, idle_through: Option<u64>, now: Instant) {
        if let Link::Dialing {
            result,
            deadline,
            ready,
            ..
        } = &mut self.link
        {
            // A successful connection may be queued while the GUI is paused.
            // Hold it under backpressure so queued serial input can still cancel.
            if ready.is_none() {
                match result.try_recv() {
                    Ok(Ok(stream)) => *ready = Some(stream),
                    Err(TryRecvError::Empty) if now < *deadline => {}
                    _ => {
                        self.hang_up();
                        return;
                    }
                }
            }
            if idle_through.is_some()
                && let Some(stream) = ready.take()
            {
                self.link = Link::Connected(Box::new(Call::new(stream, self.mode, edge)));
                self.result(ResultCode::Connect);
            }
            return;
        }
        if let (Some(idle_through), Link::Connected(call)) = (idle_through, &mut self.link) {
            let escaped = call.online && call.check_escape(idle_through, &self.profile);
            if let Some(telnet) = &mut call.telnet {
                telnet.flush_due(idle_through, telnet::cr_wait(self.baud), &mut call.outgoing);
            }
            if escaped {
                self.result(ResultCode::Ok);
            }
        }
    }

    fn poll_socket(&mut self) {
        if let Link::Connected(call) = &mut self.link
            && call.poll_socket().is_err()
        {
            if call.online {
                self.replies.append(&mut call.incoming);
            }
            self.hang_up();
        }
    }

    fn send(&mut self, frame: TransmittedFrame, now: Instant) {
        if self
            .dial_lf_until
            .take()
            .is_some_and(|until| frame.byte == b'\n' && frame.end_edge <= until)
        {
            return;
        }
        if let Link::Connected(call) = &mut self.link
            && call.online
        {
            // A frame arriving before the post-guard expires cancels the
            // sequence, even if the host consumes it long after that deadline.
            if !call.check_escape(frame.start_edge, &self.profile) {
                call.send(frame, &self.profile);
                return;
            }
            self.result(ResultCode::Ok);
        }
        match &mut self.link {
            Link::Dialing { .. } => {
                // Terminals commonly send LF immediately after the dial command's CR.
                if frame.byte != b'\n' {
                    self.hang_up();
                }
            }
            _ => self.command_byte(frame.byte, frame.end_edge, now),
        }
    }

    fn command_byte(&mut self, byte: u8, edge: u64, now: Instant) {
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
                    if let Some(code) = self.execute(&command.to_ascii_uppercase(), edge, now) {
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

    fn execute(&mut self, line: &str, edge: u64, now: Instant) -> Option<ResultCode> {
        let Some(mut commands) = line.trim_ascii().strip_prefix("AT") else {
            return Some(ResultCode::Error);
        };
        while let Some(command) = commands.trim_ascii_start().as_bytes().first().copied() {
            commands = &commands.trim_ascii_start()[1..];
            if command == b'D' {
                return self.dial(commands, edge, now);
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
                        call.last_tx_edge = edge;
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

    /// Start a call while limiting the number of outstanding resolver threads.
    fn dial(&mut self, target: &str, edge: u64, now: Instant) -> Option<ResultCode> {
        if self.has_call() {
            return Some(ResultCode::Error);
        }
        let target = target.trim_ascii();
        let target = target.strip_prefix(['T', 'P']).unwrap_or(target);
        let Some((host, port)) = tcp_address(target) else {
            return Some(ResultCode::Error);
        };
        self.dial_workers.retain(|worker| !worker.is_finished());
        if self.dial_workers.len() >= MAX_DIAL_WORKERS {
            return Some(ResultCode::NoCarrier);
        }
        let host = host.to_owned();
        let deadline = now + Duration::from_secs(u64::from(self.profile.dial_seconds));
        let (sender, receiver) = mpsc::channel();
        let (cancel_sender, cancel) = mpsc::channel();
        // DNS and connect can block, even when subsequent socket I/O is nonblocking.
        let worker = thread::Builder::new()
            .name("kaypro-modem-dial".into())
            .spawn(move || {
                let _ = sender.send(connect(&host, port, deadline, &cancel));
            });
        let Ok(worker) = worker else {
            return Some(ResultCode::NoCarrier);
        };
        self.dial_workers.push(worker);
        self.link = Link::Dialing {
            result: receiver,
            _cancel: cancel_sender,
            deadline,
            ready: None,
        };
        // Leave room for two async characters (up to 12 bits each). A
        // terminal's CRLF can straddle both host frames and TCP connect.
        let baud = u64::from(self.baud.unwrap_or(300).max(1));
        let lf_window = (24 * u64::from(CPU_EDGES_PER_SECOND)).div_ceil(baud);
        self.dial_lf_until = Some(edge.saturating_add(lf_window));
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

/// Check for cancellation before DNS and before each resolved TCP attempt.
fn connect(
    host: &str,
    port: u16,
    deadline: Instant,
    cancel: &Receiver<()>,
) -> io::Result<TcpStream> {
    let canceled = || cancel.try_recv() == Err(TryRecvError::Disconnected);
    if canceled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    for address in (host, port).to_socket_addrs()? {
        if canceled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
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
    read_eof: bool,
    telnet: Option<Telnet>,
    incoming: VecDeque<u8>,
    outgoing: VecDeque<u8>,
    online: bool,
    last_tx_edge: u64,
    escapes: u8,
}

impl Call {
    fn new(stream: TcpStream, mode: ModemMode, edge: u64) -> Self {
        Self {
            stream,
            read_eof: false,
            telnet: (mode == ModemMode::Telnet).then(Telnet::default),
            incoming: VecDeque::new(),
            outgoing: VecDeque::new(),
            online: true,
            last_tx_edge: edge,
            escapes: 0,
        }
    }

    /// Finish an escape or release an incomplete sequence on the guest clock.
    fn check_escape(&mut self, edge: u64, profile: &Profile) -> bool {
        let guard = guard_edges(profile);
        if self.escapes == 0
            || (guard == 0 && self.escapes < 3)
            || edge.saturating_sub(self.last_tx_edge) < guard
        {
            return false;
        }
        if self.escapes == 3 {
            self.escapes = 0;
            self.online = false;
            return true;
        }
        self.flush_escapes(profile.escape_character, edge);
        false
    }

    fn send(&mut self, frame: TransmittedFrame, profile: &Profile) {
        let starts_escape = self.escapes == 0
            && frame.start_edge.saturating_sub(self.last_tx_edge) >= guard_edges(profile);
        if frame.byte == profile.escape_character
            && frame.byte < 128
            && (starts_escape || (1..3).contains(&self.escapes))
        {
            self.escapes += 1;
        } else {
            self.flush_escapes(profile.escape_character, frame.end_edge);
            self.data_byte(frame.byte, frame.end_edge);
        }
        self.last_tx_edge = frame.end_edge;
    }

    fn flush_escapes(&mut self, escape: u8, edge: u64) {
        for _ in 0..std::mem::take(&mut self.escapes) {
            self.data_byte(escape, edge);
        }
    }

    fn data_byte(&mut self, byte: u8, edge: u64) {
        if let Some(telnet) = &mut self.telnet {
            telnet.send(byte, edge, &mut self.outgoing);
        } else {
            self.outgoing.push_back(byte);
        }
    }

    /// Keep the write side alive after peer FIN. TCP cannot distinguish a
    /// write-half shutdown from a full peer close until a later write fails.
    /// Leave unread bytes in TCP under pressure.
    fn poll_socket(&mut self) -> io::Result<()> {
        while !self.outgoing.is_empty() {
            match self.stream.write(self.outgoing.as_slices().0) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => {
                    self.outgoing.drain(..count);
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        if self.read_eof {
            return self.stream.take_error()?.map_or(Ok(()), Err);
        }
        let mut buffer = [0; 1024];
        let mut count = buffer.len().min(SOCKET_BUFFER - self.incoming.len());
        if self.telnet.is_some() {
            // Leave room for option replies even when TCP is backed up.
            // A binary-mode negotiation may also flush a held CR.
            count = count.min((SOCKET_BUFFER.saturating_sub(self.outgoing.len() + 2)) / 3);
        }
        if count == 0 {
            return Ok(());
        }
        match self.stream.read(&mut buffer[..count]) {
            Ok(0) => {
                self.read_eof = true;
                Ok(())
            }
            Ok(read) => {
                if let Some(telnet) = &mut self.telnet {
                    telnet.receive(&buffer[..read], &mut self.incoming, &mut self.outgoing);
                } else {
                    self.incoming.extend(&buffer[..read]);
                }
                Ok(())
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// Hayes S12 is measured in fiftieths of a second.
fn guard_edges(profile: &Profile) -> u64 {
    u64::from(profile.guard_ticks) * (u64::from(CPU_EDGES_PER_SECOND) / 50)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaypro_10_emulator::machine::Kaypro10;
    use kaypro_10_emulator::rom::{ROM_SIZE, RomImages};
    use std::net::{Shutdown, TcpListener};

    /// Pair a nonblocking modem socket with a peer that has a bounded read.
    fn loopback() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        stream.set_nonblocking(true).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        (stream, peer)
    }

    /// Boot a synthetic transmitter with time for the pre-guard.
    fn guest_transmitter(baud_code: u8, bytes: &[u8]) -> Kaypro10 {
        let mut program = vec![
            0x3e, baud_code, 0xd3, 0x00, // BAUDA.
            0x3e, 0x04, 0xd3, 0x06, 0x3e, 0x44, 0xd3, 0x06, // WR4: x16, one stop bit.
            0x3e, 0x05, 0xd3, 0x06, 0x3e, 0x68, 0xd3, 0x06, // WR5: 8-bit transmit.
            0x0e, 32, 0x06, 0, 0x10, 0xfe, 0x0d, 0x20, 0xf9, // Wait over 20 ms.
        ];
        for &byte in bytes {
            program.extend([
                0xdb, 0x06, 0xe6, 4, 0x28, 0xfa, // Poll Tx Buffer Empty.
                0x3e, byte, 0xd3, 0x04,
            ]);
        }
        program.push(0x76); // HALT.
        let mut monitor = [0; ROM_SIZE];
        monitor[..program.len()].copy_from_slice(&program);
        Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]))
    }

    fn run_to_tx(machine: &mut Kaypro10, count: u64) -> u64 {
        while machine.serial().transmitted(PORT) < count {
            assert!(machine.elapsed_edges() < u64::from(CPU_EDGES_PER_SECOND));
            machine.tick();
        }
        machine.elapsed_edges()
    }

    fn frame_at(byte: u8, edge: u64) -> TransmittedFrame {
        TransmittedFrame {
            byte,
            start_edge: edge,
            end_edge: edge + 1,
        }
    }

    #[test]
    fn new_dial_fails_while_canceled_workers_are_still_busy() {
        let mut modem = VirtualModem::new(ModemMode::Raw);
        let release = std::sync::Arc::new(std::sync::Barrier::new(MAX_DIAL_WORKERS + 1));
        for _ in 0..MAX_DIAL_WORKERS {
            let release = release.clone();
            modem.dial_workers.push(thread::spawn(move || {
                release.wait();
            }));
        }

        let result = modem.dial("T127.0.0.1:1", 0, Instant::now());
        release.wait();
        assert!(matches!(result, Some(ResultCode::NoCarrier)));
        assert!(!modem.has_call());
        for worker in modem.dial_workers.drain(..) {
            worker.join().unwrap();
        }
    }

    #[test]
    fn disabled_modem_drains_output_and_ignores_a_frame_already_shifting_on_attach() {
        let mut modem = VirtualModem::new(ModemMode::Off);
        let mut machine = guest_transmitter(0x0e, b"XXXAT\r");
        let now = Instant::now();
        for count in 1..=2 {
            let edge = run_to_tx(&mut machine, count);
            modem.pump(machine.serial_mut(), edge, now);
            assert_eq!(machine.serial_mut().take_transmitted_frame(PORT), None);
        }

        let edge = machine.elapsed_edges();
        assert_eq!(machine.serial().transmit_start_edge(PORT), Some(edge));
        modem.set_mode(ModemMode::Raw, edge);
        let edge = run_to_tx(&mut machine, 6);
        modem.pump(machine.serial_mut(), edge, now);

        // Only AT echoes and returns OK. The in-flight X belonged to the
        // disconnected endpoint and would otherwise turn AT into an error.
        assert_eq!(
            machine.serial().pending_receive(PORT),
            b"AT\r\r\nOK\r\n".len()
        );
    }

    #[test]
    fn dial_times_out_even_when_replies_are_backpressured() {
        let mut modem = VirtualModem::new(ModemMode::Raw);
        modem.replies.resize(SOCKET_BUFFER, b'R');
        let mut machine = guest_transmitter(0x0e, b"");
        let (_sender, result) = mpsc::channel();
        let (cancel, canceled) = mpsc::channel();
        let now = Instant::now();
        let deadline = now + Duration::from_secs(1);
        modem.link = Link::Dialing {
            result,
            _cancel: cancel,
            deadline,
            ready: None,
        };
        modem.pump(machine.serial_mut(), 0, now);
        assert!(!modem.pins.0);
        assert!(matches!(modem.link, Link::Dialing { .. }));
        modem.pump(machine.serial_mut(), 0, deadline);
        assert!(!modem.has_call());
        assert_eq!(canceled.try_recv(), Err(TryRecvError::Disconnected));
        assert!(
            modem
                .replies
                .make_contiguous()
                .ends_with(b"\r\nNO CARRIER\r\n")
        );
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn delayed_pump_keeps_a_queued_successful_dial_result() {
        let (stream, _peer) = loopback();
        let mut modem = VirtualModem::new(ModemMode::Raw);
        let (sender, result) = mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(1);
        modem.link = Link::Dialing {
            result,
            _cancel: mpsc::channel().0,
            deadline,
            ready: None,
        };
        sender.send(Ok(stream)).unwrap();

        let late = deadline + Duration::from_secs(1);
        modem.finish_transmit(0, None, late);
        assert!(matches!(modem.link, Link::Dialing { ready: Some(_), .. }));
        assert!(modem.replies.is_empty());
        modem.finish_transmit(0, Some(0), late);
        assert_eq!(modem.status(), "Online");
        assert_eq!(modem.replies, *b"\r\nCONNECT\r\n");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn socket_backpressure_preserves_transmit_order_below_the_limit() {
        let (stream, mut peer) = loopback();
        let mut modem = VirtualModem::new(ModemMode::Raw);
        let mut call = Call::new(stream, ModemMode::Raw, 0);
        call.outgoing.resize(SOCKET_BUFFER, b'X');
        modem.link = Link::Connected(Box::new(call));
        let mut machine = guest_transmitter(0x0e, b"ABC");
        machine.serial_mut().set_transmit_queue_limit(PORT, Some(3));
        let edge = run_to_tx(&mut machine, 3);

        // This pump sends the older socket backlog. The next can consume the
        // three queued frames and send them in the order the guest used.
        let now = Instant::now();
        assert!(!modem.can_send());
        modem.pump(machine.serial_mut(), edge, now);
        let mut backlog = vec![0; SOCKET_BUFFER];
        peer.read_exact(&mut backlog).unwrap();
        assert_eq!(backlog, vec![b'X'; SOCKET_BUFFER]);
        modem.pump(machine.serial_mut(), edge, now);
        let mut bytes = [0; 3];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"ABC");
        assert_eq!(modem.status(), "Online");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn transmit_overflow_aborts_call_and_recovers_at_a_command_boundary() {
        let (stream, mut peer) = loopback();
        let mut modem = VirtualModem::new(ModemMode::Raw);
        modem.link = Link::Connected(Box::new(Call::new(stream, ModemMode::Raw, 0)));
        // Hold the reply queue full while this transmit-only guest ignores CTS.
        modem.replies.resize(SOCKET_BUFFER, b'R');
        let mut machine = guest_transmitter(0x0e, b"ABCX\rAT\r");
        machine.serial_mut().set_transmit_queue_limit(PORT, Some(2));
        let now = Instant::now();
        modem.pump(machine.serial_mut(), 0, now);
        assert!(!modem.pins.0);

        let edge = run_to_tx(&mut machine, 2);
        modem.pump(machine.serial_mut(), edge, now);
        assert!(modem.has_call());
        let edge = run_to_tx(&mut machine, 3);
        assert_eq!(machine.serial().transmit_start_edge(PORT), Some(edge));
        modem.pump(machine.serial_mut(), edge, now);
        assert!(!modem.has_call());
        assert!(!modem.pins.1);
        assert_eq!(machine.serial_mut().take_transmitted_frame(PORT), None);
        let replies = modem.replies.make_contiguous();
        assert!(replies.ends_with(b"\r\nNO CARRIER\r\n"));
        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);

        // Restore room for replies. The already shifting X is discarded,
        // the first CR ends the interrupted line, and a new AT succeeds.
        modem.replies.clear();
        for count in 4..=8 {
            let edge = run_to_tx(&mut machine, count);
            modem.pump(machine.serial_mut(), edge, now);
        }
        assert_eq!(modem.replies, *b"\r\r\nERROR\r\nAT\r\r\nOK\r\n");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn peer_write_shutdown_keeps_guest_transmit_open() {
        let (stream, mut peer) = loopback();
        peer.write_all(b"ready").unwrap();
        peer.shutdown(Shutdown::Write).unwrap();

        let mut modem = VirtualModem::new(ModemMode::Raw);
        modem.link = Link::Connected(Box::new(Call::new(stream, ModemMode::Raw, 0)));
        let mut machine = guest_transmitter(0x0e, b"reply");
        let mut edge = 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(&modem.link, Link::Connected(call) if call.read_eof) {
            assert!(Instant::now() < deadline, "timed out waiting for peer FIN");
            modem.pump(machine.serial_mut(), edge, Instant::now());
            thread::yield_now();
        }
        assert_eq!(machine.serial().pending_receive(PORT), 5);
        edge = run_to_tx(&mut machine, 5);
        modem.pump(machine.serial_mut(), edge, Instant::now());
        let mut reply = [0; 5];
        peer.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"reply");
        assert_eq!(modem.status(), "Online");
        modem.hang_up();
        assert_eq!(peer.read(&mut reply).unwrap(), 0);
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn queued_byte_inside_post_guard_cancels_escape_after_host_stall() {
        let (stream, mut peer) = loopback();
        let mut modem = VirtualModem::new(ModemMode::Raw);
        modem.profile.guard_ticks = 1;
        modem.link = Link::Connected(Box::new(Call::new(stream, ModemMode::Raw, 0)));
        let mut machine = guest_transmitter(0x0e, b"+++X");

        let third = run_to_tx(&mut machine, 3);
        let now = Instant::now();
        modem.pump(machine.serial_mut(), third, now);
        assert!(matches!(&modem.link, Link::Connected(call) if call.escapes == 3));

        let fourth = run_to_tx(&mut machine, 4);
        let guard = guard_edges(&modem.profile);
        assert!(fourth - third < guard);
        for _ in 0..guard {
            machine.tick();
        }
        let elapsed = machine.elapsed_edges();
        modem.pump(machine.serial_mut(), elapsed, now + Duration::from_secs(2));
        assert_eq!(modem.status(), "Online");
        let mut output = [0; 4];
        peer.read_exact(&mut output).unwrap();
        assert_eq!(&output, b"+++X");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn slow_frames_do_not_look_like_wire_silence() {
        for bytes in [b"X+++", b"+++X"] {
            let (stream, mut peer) = loopback();
            let mut modem = VirtualModem::new(ModemMode::Raw);
            modem.profile.guard_ticks = 1;
            modem.link = Link::Connected(Box::new(Call::new(stream, ModemMode::Raw, 0)));
            let mut machine = guest_transmitter(5, bytes); // 300 baud, 33 ms per 8N1 frame.
            let third = run_to_tx(&mut machine, 3);
            let guard = guard_edges(&modem.profile);
            for _ in 0..guard {
                machine.tick();
            }
            let edge = machine.elapsed_edges();
            assert_eq!(machine.serial().transmitted(PORT), 3);
            assert_eq!(machine.serial().transmit_start_edge(PORT), Some(third));
            modem.pump(machine.serial_mut(), edge, Instant::now());
            assert_eq!(modem.status(), "Online");
            let fourth = run_to_tx(&mut machine, 4);
            assert!(fourth - third > guard);
            modem.pump(machine.serial_mut(), fourth, Instant::now());
            assert_eq!(modem.status(), "Online");
            let mut output = [0; 4];
            peer.read_exact(&mut output).unwrap();
            assert_eq!(&output, bytes);
        }
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn telnet_crlf_survives_host_delay_while_lf_is_in_flight() {
        let (stream, mut peer) = loopback();
        let mut modem = VirtualModem::new(ModemMode::Telnet);
        modem.link = Link::Connected(Box::new(Call::new(stream, ModemMode::Telnet, 0)));
        let mut machine = guest_transmitter(5, b"\r\n");
        let cr = run_to_tx(&mut machine, 1);
        let now = Instant::now();
        modem.pump(machine.serial_mut(), cr, now);
        assert_eq!(machine.serial().transmit_start_edge(PORT), Some(cr));
        // Elapse wall time while LF is still shifting on the emulated UART.
        modem.pump(machine.serial_mut(), cr, now + Duration::from_secs(2));
        let lf = run_to_tx(&mut machine, 2);
        modem.pump(machine.serial_mut(), lf, now + Duration::from_secs(2));
        let mut output = [0; 2];
        peer.read_exact(&mut output).unwrap();
        assert_eq!(&output, b"\r\n");
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn completed_post_guard_routes_next_byte_to_command_mode() {
        let (stream, _peer) = loopback();
        let mut modem = VirtualModem::new(ModemMode::Raw);
        modem.profile.guard_ticks = 1;
        modem.link = Link::Connected(Box::new(Call::new(stream, ModemMode::Raw, 0)));
        let guard = guard_edges(&modem.profile);
        let now = Instant::now();
        for (offset, &byte) in b"+++".iter().enumerate() {
            modem.send(frame_at(byte, guard + offset as u64), now);
        }
        for (offset, &byte) in b"AT\r".iter().enumerate() {
            modem.send(frame_at(byte, 2 * guard + 3 + offset as u64), now);
        }
        assert_eq!(modem.status(), "Online command mode");
        assert_eq!(modem.replies, *b"\r\nOK\r\nAT\r\r\nOK\r\n");
        assert!(matches!(&modem.link, Link::Connected(call) if call.outgoing.is_empty()));
    }

    #[test]
    #[ignore = "requires permission to bind a loopback TCP socket"]
    fn dial_crlf_tail_is_consumed_even_after_fast_connect() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let mut modem = VirtualModem::new(ModemMode::Raw);
        modem.baud = Some(1200);
        let now = Instant::now();
        let dial_edge = 8_000_000;
        for byte in format!("ATDT{address}\r").bytes() {
            modem.send(frame_at(byte, dial_edge), now);
        }
        let deadline = now + Duration::from_secs(5);
        while matches!(modem.link, Link::Dialing { .. }) {
            assert!(Instant::now() < deadline, "timed out connecting to peer");
            modem.finish_transmit(dial_edge + 1, Some(dial_edge + 1), Instant::now());
            thread::yield_now();
        }
        assert_eq!(modem.status(), "Online");
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        // The first LF is the dial terminator. The second is actual payload.
        let frame = u64::from(CPU_EDGES_PER_SECOND) * 10 / 1200;
        modem.send(frame_at(b'\n', dial_edge + frame), now);
        modem.send(frame_at(b'X', dial_edge + 2 * frame), now);
        modem.send(frame_at(b'\n', dial_edge + 3 * frame), now);
        modem.poll_socket();
        let mut output = [0; 2];
        peer.read_exact(&mut output).unwrap();
        assert_eq!(&output, b"X\n");
    }

    #[test]
    fn hayes_profiles_control_echo_results_and_escape_timing() {
        let mut modem = VirtualModem::new(ModemMode::Raw);
        let now = Instant::now();
        for &byte in b"ate0v0s12=5\r" {
            modem.command_byte(byte, 0, now);
        }
        assert_eq!(modem.replies, b"ate0v0s12=5\r0\r".as_slice());
        assert_eq!(guard_edges(&modem.profile), 800_000);
        modem.replies.clear();
        for &byte in b"ATS12?\rATO\rATZ\r" {
            modem.command_byte(byte, 0, now);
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
