//! Command-line entry point for the Kaypro 10 emulator.

#[cfg(feature = "gui")]
mod frontend;
mod image_files;

use std::env;
use std::ffi::OsString;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kaypro_10_emulator::floppy::FloppyDisk;
use kaypro_10_emulator::machine::{BusDevice, BusOperation, BusTransfer, Kaypro10};
use kaypro_10_emulator::rom::RomImages;
use kaypro_10_emulator::serial::SerialPort;
use kaypro_10_emulator::video::Video;
use kaypro_10_emulator::winchester::WinchesterDisk;

use image_files::{BlankImage, export_winchester};

const USAGE: &str = "Usage: kaypro-10-emulator [--boot-rom FILE] [--character-rom FILE] [--floppy FILE] [--floppy-at COUNT] [--hard-disk FILE] [--save-hard-disk NEWFILE] [--keyboard-at COUNT] [--keyboard-byte HEX] [--expansion-clock HZ] [--t-states COUNT] [--screen | --gui]
       kaypro-10-emulator create-floppy NEWFILE
       kaypro-10-emulator create-hard-disk NEWFILE
Create commands write blank raw images without loading ROMs.\n\
Run a headless boot. --t-states defaults to 2500000.\n\
Use --gui for the SDL3 window and media pickers. GUI ROM and Winchester selections are remembered. Build with Cargo's gui feature. Headless runs require both ROM paths.\n\
An 8 KiB boot ROM selects the Universal board. A 4 KiB boot ROM selects the original board.\n\
Floppy images may be write-protected TeleDisk (.td0), ImageDisk (.imd), or raw 400 KiB Kaypro media. --floppy-at sets the insertion T-state (default 0).\n\
Hard disk images may be raw 10 MB Kaypro Winchester media or saved images with sector metadata. Writable images are updated during emulation. --save-hard-disk exports a copy to a new file.\n\
Repeat --keyboard-byte to queue keyboard bytes in hexadecimal. --keyboard-at sets the T-state for subsequent bytes (default 0).\n\
--expansion-clock HZ overrides the SIO2 channel B input clock. Use 0 to disconnect it.\n\
Use --screen to print the final video text display after the full budget.\n\
The default trace shows reset, initial memory transfers, and I/O through the first unmodeled I/O read.";
const DEFAULT_T_STATES: u64 = 2_500_000;
const TRACED_MEMORY_TRANSFERS: u64 = 16;
const TRACED_VIDEO_TRANSFERS: u64 = 96;

/// A byte to enqueue on the keyboard's serial link at an emulated edge.
struct KeyboardInput {
    edge: u64,
    byte: u8,
}

/// External inputs at startup and events scheduled relative to reset.
struct BootInput<'a> {
    floppy: Option<FloppyDisk>,
    floppy_edge: u64,
    keyboard: &'a [KeyboardInput],
    expansion_clock_hz: Option<u32>,
}

impl BootInput<'_> {
    /// Power on with the optional external SIO clock already connected.
    fn new_machine(&self, roms: RomImages) -> Kaypro10 {
        let mut machine = Kaypro10::new(roms);
        if let Some(hz) = self.expansion_clock_hz {
            machine.serial_mut().set_expansion_clock(hz);
        }
        machine
    }

    /// Apply due events before advancing the board by one edge.
    fn tick(&mut self, machine: &mut Kaypro10) -> Option<BusTransfer> {
        let edge = machine.elapsed_edges();
        if edge == self.floppy_edge
            && let Some(disk) = self.floppy.take()
        {
            machine.insert_floppy(disk);
        }
        while let Some((input, rest)) = self.keyboard.split_first() {
            if input.edge > edge {
                break;
            }
            machine
                .serial_mut()
                .queue_receive(SerialPort::Keyboard, input.byte);
            self.keyboard = rest;
        }
        machine.tick()
    }

    fn tick_headless(&mut self, machine: &mut Kaypro10) -> io::Result<Option<BusTransfer>> {
        let transfer = self.tick(machine);
        // Batch host writes across about 8 ms of guest time.
        if machine.elapsed_edges().is_multiple_of(65_536) {
            machine.flush_disk_images()?;
        }
        Ok(transfer)
    }
}

/// Paths to firmware selected for this run and the trace time limit.
struct Options {
    boot_rom: Option<PathBuf>,
    character_rom: Option<PathBuf>,
    floppy: Option<PathBuf>,
    floppy_edge: u64,
    hard_disk: Option<PathBuf>,
    save_hard_disk: Option<PathBuf>,
    keyboard: Vec<KeyboardInput>,
    expansion_clock_hz: Option<u32>,
    edge_budget: u64,
    mode: RunMode,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum RunMode {
    #[default]
    Trace,
    Screen,
    Gui,
}

impl Options {
    /// Accept OS-native paths and validate that the T-state budget fits in edges.
    fn parse(mut arguments: impl Iterator<Item = OsString>) -> io::Result<Self> {
        let mut boot_rom = None;
        let mut character_rom = None;
        let mut floppy = None;
        let mut floppy_edge = None;
        let mut hard_disk = None;
        let mut save_hard_disk = None;
        let mut keyboard = Vec::new();
        let mut keyboard_edge = 0;
        let mut expansion_clock_hz = None;
        let mut t_states = None;
        let mut mode = RunMode::Trace;
        while let Some(option) = arguments.next() {
            let flag = option.to_string_lossy();
            match flag.as_ref() {
                "--boot-rom" if boot_rom.is_none() => {
                    boot_rom = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
                }
                "--character-rom" if character_rom.is_none() => {
                    character_rom = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
                }
                "--floppy" if floppy.is_none() => {
                    floppy = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
                }
                "--floppy-at" if floppy_edge.is_none() => {
                    floppy_edge = Some(option_edge(&mut arguments, &flag)?);
                }
                "--hard-disk" if hard_disk.is_none() => {
                    hard_disk = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
                }
                "--save-hard-disk" if save_hard_disk.is_none() => {
                    save_hard_disk = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
                }
                "--keyboard-at" => {
                    keyboard_edge = option_edge(&mut arguments, &flag)?;
                }
                "--keyboard-byte" => {
                    let value = option_value(&mut arguments, &flag)?;
                    let byte = value
                        .to_str()
                        .and_then(|value| u8::from_str_radix(value, 16).ok())
                        .ok_or_else(|| {
                            argument_error("--keyboard-byte needs a hexadecimal byte")
                        })?;
                    keyboard.push(KeyboardInput {
                        edge: keyboard_edge,
                        byte,
                    });
                }
                "--expansion-clock" if expansion_clock_hz.is_none() => {
                    let hz = option_value(&mut arguments, &flag)?
                        .to_str()
                        .and_then(|value| value.parse::<u32>().ok())
                        .ok_or_else(|| {
                            argument_error("--expansion-clock needs a nonnegative frequency in Hz")
                        })?;
                    expansion_clock_hz = Some(hz);
                }
                "--t-states" if t_states.is_none() => {
                    let value = option_value(&mut arguments, &flag)?;
                    let count = value
                        .to_str()
                        .and_then(|value| value.parse::<u64>().ok())
                        .filter(|&count| count > 0)
                        .ok_or_else(|| argument_error("--t-states needs a positive integer"))?;
                    t_states = Some(count);
                }
                "--screen" if mode == RunMode::Trace => mode = RunMode::Screen,
                "--gui" if mode == RunMode::Trace => mode = RunMode::Gui,
                _ => return Err(argument_error(format!("unexpected option '{flag}'"))),
            }
        }
        if mode != RunMode::Gui && save_hard_disk.is_some() && hard_disk.is_none() {
            return Err(argument_error("--save-hard-disk needs --hard-disk"));
        }
        if floppy_edge.is_some() && floppy.is_none() {
            return Err(argument_error("--floppy-at needs --floppy"));
        }
        if mode == RunMode::Gui {
            if !cfg!(feature = "gui") {
                return Err(argument_error("--gui needs a build with --features gui"));
            }
            if t_states.is_some() {
                return Err(argument_error("--t-states applies to headless runs"));
            }
        } else if boot_rom.is_none() || character_rom.is_none() {
            let missing = if boot_rom.is_none() {
                "--boot-rom"
            } else {
                "--character-rom"
            };
            return Err(argument_error(format!("{missing} is required")));
        }
        // Keep the order of bytes scheduled for the same edge.
        keyboard.sort_by_key(|input| input.edge);
        let edge_budget = t_states
            .unwrap_or(DEFAULT_T_STATES)
            .checked_mul(2)
            .ok_or_else(|| argument_error("--t-states is too large"))?;
        Ok(Self {
            boot_rom,
            character_rom,
            floppy,
            floppy_edge: floppy_edge.unwrap_or(0),
            hard_disk,
            save_hard_disk,
            keyboard,
            expansion_clock_hz,
            edge_budget,
            mode,
        })
    }

    /// Load scheduled media and carry the host inputs into the session.
    fn boot_input(&self) -> io::Result<BootInput<'_>> {
        Ok(BootInput {
            floppy: self.floppy.as_ref().map(FloppyDisk::mount).transpose()?,
            floppy_edge: self.floppy_edge,
            keyboard: &self.keyboard,
            expansion_clock_hz: self.expansion_clock_hz,
        })
    }

    /// Load the Winchester selected on the command line, if any.
    fn load_hard_disk(&self) -> io::Result<Option<WinchesterDisk>> {
        self.hard_disk
            .as_ref()
            .map(WinchesterDisk::mount)
            .transpose()
    }
}

/// Read a required option argument.
fn option_value(
    arguments: &mut impl Iterator<Item = OsString>,
    flag: &str,
) -> io::Result<OsString> {
    arguments
        .next()
        .ok_or_else(|| argument_error(format!("{flag} needs a value")))
}

/// Convert an event's T-state count to a clock edge, allowing reset at zero.
fn option_edge(arguments: &mut impl Iterator<Item = OsString>, flag: &str) -> io::Result<u64> {
    option_value(arguments, flag)?
        .to_str()
        .and_then(|value| value.parse::<u64>().ok())
        .and_then(|count| count.checked_mul(2))
        .ok_or_else(|| argument_error(format!("{flag} needs a valid T-state count")))
}

/// Include the command syntax with errors in its arguments.
fn argument_error(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{message}\n{USAGE}"))
}

/// Create a blank disk or run the selected emulator frontend.
fn run(mut arguments: impl Iterator<Item = OsString>) -> io::Result<()> {
    let first = arguments.next();
    if let Some(command) = first.as_ref().and_then(|arg| arg.to_str()) {
        let image = match command {
            "create-floppy" => Some(BlankImage::Floppy),
            "create-hard-disk" => Some(BlankImage::Winchester),
            _ => None,
        };
        if let Some(image) = image {
            let path = option_value(&mut arguments, command)?;
            if arguments.next().is_some() {
                return Err(argument_error(format!(
                    "{command} takes one output filename"
                )));
            }
            if path == "--help" || path == "-h" {
                println!("{USAGE}");
                return Ok(());
            }
            return image.create(Path::new(&path));
        }
    }
    let options = Options::parse(first.into_iter().chain(arguments))?;
    #[cfg(feature = "gui")]
    if options.mode == RunMode::Gui {
        return frontend::run(&options);
    }
    let roms = RomImages::load(
        options
            .boot_rom
            .as_ref()
            .expect("validated headless options"),
        options
            .character_rom
            .as_ref()
            .expect("validated headless options"),
    )?;
    let mut input = options.boot_input()?;
    let mut machine = input.new_machine(roms);
    discard_headless_output(&mut machine);
    if let Some(disk) = options.load_hard_disk()? {
        machine.insert_hard_disk(disk);
    }
    let mut output = BufWriter::new(io::stdout().lock());
    if options.mode == RunMode::Screen {
        for _ in 0..options.edge_budget {
            input.tick_headless(&mut machine)?;
        }
        machine.flush_disk_images()?;
        write_screen(&mut output, machine.video())?;
    } else {
        let trace = trace_boot(&mut machine, options.edge_budget, &mut input, &mut output);
        let flush = machine.flush_disk_images();
        trace.and(flush)?;
    }
    output.flush()?;
    if let Some(path) = options.save_hard_disk.as_deref() {
        export_winchester(path, machine.winchester().disk())?;
    }
    Ok(())
}

/// Headless runs do not consume endpoint output; retain counters and bus behavior.
fn discard_headless_output(machine: &mut Kaypro10) {
    for port in [
        SerialPort::Modem,
        SerialPort::Keyboard,
        SerialPort::Printer,
        SerialPort::Expansion,
    ] {
        machine.serial_mut().set_transmit_queue_limit(port, Some(0));
    }
    machine.set_parallel_output_retention(false);
}

/// Print the visible text cells, with a placeholder for custom glyphs.
fn write_screen(mut output: impl Write, video: &Video) -> io::Result<()> {
    let timing = video.timing();
    let mut lines = Vec::with_capacity(usize::from(timing.rows));
    for row in 0..timing.rows {
        let mut line = String::with_capacity(usize::from(timing.columns));
        for column in 0..timing.columns {
            let byte = video.display_character(row, column).unwrap_or(b' ');
            line.push(if (b' '..=b'~').contains(&byte) {
                char::from(byte)
            } else {
                '.'
            });
        }
        line.truncate(line.trim_end_matches(' ').len());
        lines.push(line);
    }
    if let Some(last) = lines.iter().rposition(|line| !line.is_empty()) {
        for line in &lines[..=last] {
            writeln!(output, "{line}")?;
        }
    }
    Ok(())
}

/// Trace the boot until firmware first needs a peripheral read or time expires.
fn trace_boot(
    machine: &mut Kaypro10,
    edge_budget: u64,
    input: &mut BootInput<'_>,
    mut output: impl Write,
) -> io::Result<()> {
    let board = if machine.uses_universal_board() {
        "Universal"
    } else {
        "81-180"
    };
    writeln!(output, "# Kaypro 10 {board}, 4 MHz, clock edges from reset")?;
    writeln!(
        output,
        "# first {TRACED_MEMORY_TRANSFERS} memory and {TRACED_VIDEO_TRANSFERS} video transfers plus other I/O, with repeated floppy status polls collapsed"
    )?;
    writeln!(
        output,
        "edge,operation,address,data,device,last_m1,bank,wait_t"
    )?;
    writeln!(output, "0,reset-assert,,,,,rom,0")?;
    let mut memory_transfers = 0;
    let mut video_transfers = 0;
    let mut video_wait_states = 0;
    let mut drq_nmis = 0;
    let mut intrq_nmis = 0;
    let mut previous_poll = None;
    let mut repeated_polls = 0;
    let mut winchester = WinchesterTrace::default();
    let mut nmi_asserted = false;
    let mut keyboard_received = 0;
    let mut keyboard_transmitted = 0;
    let mut last_fetch = None;
    let mut stop = "time budget";

    for _ in 0..edge_budget {
        let in_reset = machine.reset_active();
        let transfer = input.tick_headless(machine)?;
        if in_reset && !machine.reset_active() {
            writeln!(
                output,
                "{},reset-release,,,,,rom,0",
                machine.elapsed_edges()
            )?;
        }
        let nmi = machine.floppy_nmi_asserted();
        if nmi && !nmi_asserted {
            previous_poll = None;
            let drq = machine.floppy().drq();
            let intrq = machine.floppy().intrq();
            drq_nmis += u64::from(drq);
            intrq_nmis += u64::from(intrq);
            let operation = match (drq, intrq) {
                (true, true) => "nmi-drq-intrq",
                (true, false) => "nmi-drq",
                (false, true) => "nmi-intrq",
                (false, false) => unreachable!("floppy NMI requires a request"),
            };
            write!(output, "{},{operation},,,floppy,", machine.elapsed_edges())?;
            write_context(&mut output, last_fetch, machine.monitor_rom_selected(), 0)?;
        }
        nmi_asserted = nmi;
        for (event, count, previous) in [
            (
                "keyboard-rx",
                machine.serial().received(SerialPort::Keyboard),
                &mut keyboard_received,
            ),
            (
                "keyboard-tx",
                machine.serial().transmitted(SerialPort::Keyboard),
                &mut keyboard_transmitted,
            ),
        ] {
            if count != *previous {
                *previous = count;
                write!(output, "{},{event},,,sio1,", machine.elapsed_edges())?;
                write_context(&mut output, last_fetch, machine.monitor_rom_selected(), 0)?;
            }
        }
        let Some(transfer) = transfer else { continue };
        match transfer.operation {
            BusOperation::IoRead | BusOperation::IoWrite => {
                if transfer.device == BusDevice::Winchester && winchester.record(transfer) {
                    previous_poll = None;
                    continue;
                }
                let status_port = match transfer.device {
                    BusDevice::Floppy => transfer.address & 3 == 0,
                    BusDevice::Winchester => transfer.address & 7 == 7,
                    _ => false,
                };
                // The Winchester READY loop alternates between two polling
                // instructions. Keep only status changes within the loop.
                let poll_pc = if transfer.device == BusDevice::Floppy {
                    last_fetch
                } else {
                    None
                };
                let poll = (transfer.operation == BusOperation::IoRead && status_port).then_some((
                    poll_pc,
                    transfer.address as u8,
                    transfer.data,
                ));
                if poll.is_some() && poll == previous_poll {
                    if transfer.device == BusDevice::Winchester {
                        winchester.repeated_polls += 1;
                    } else {
                        repeated_polls += 1;
                    }
                    continue;
                }
                previous_poll = poll;
                if matches!(transfer.device, BusDevice::Crtc | BusDevice::VideoRam) {
                    video_transfers += 1;
                    video_wait_states += u64::from(transfer.wait_states);
                    if video_transfers > TRACED_VIDEO_TRANSFERS {
                        continue;
                    }
                }
            }
            operation => {
                memory_transfers += 1;
                if operation == BusOperation::OpcodeFetch {
                    last_fetch = Some(transfer.address);
                }
                if memory_transfers > TRACED_MEMORY_TRANSFERS {
                    continue;
                }
            }
        }
        write_transfer(
            &mut output,
            transfer,
            last_fetch,
            machine.monitor_rom_selected(),
        )?;
        if transfer.operation == BusOperation::IoRead && transfer.device == BusDevice::UnmodeledIo {
            stop = "first unmodeled I/O read";
            break;
        }
    }
    writeln!(
        output,
        "# stopped at edge {}: {stop}, {memory_transfers} memory transfers",
        machine.elapsed_edges()
    )?;
    writeln!(
        output,
        "# video I/O: {video_transfers} transfers, {video_wait_states} external T-states"
    )?;
    writeln!(
        output,
        "# floppy NMI assertions: DRQ={drq_nmis}, INTRQ={intrq_nmis}, final status={:02x}",
        machine.floppy().status()
    )?;
    writeln!(output, "# repeated floppy status polls: {repeated_polls}")?;
    if winchester.seen {
        writeln!(
            output,
            "# Winchester data port: {} bytes read, {} bytes written, {} repeated status polls, final status={:02x}",
            winchester.read_bytes,
            winchester.written_bytes,
            winchester.repeated_polls,
            machine.winchester().status(),
        )?;
    }
    write_serial_summary(&mut output, machine)?;
    write_video_summary(output, machine)
}

/// Display the keyboard, printer and any clocked expansion SIO settings.
fn write_serial_summary(mut output: impl Write, machine: &Kaypro10) -> io::Result<()> {
    let serial = machine.serial();
    for (port, name) in [
        (SerialPort::Keyboard, "keyboard"),
        (SerialPort::Printer, "printer"),
        (SerialPort::Expansion, "expansion"),
    ] {
        let baud = serial.baud(port);
        if port == SerialPort::Expansion && baud.is_none() {
            continue;
        }
        let [wr1, wr3, wr4, wr5] =
            [1, 3, 4, 5].map(|r| serial.write_register_value(port, r).unwrap());
        write!(
            output,
            "# SIO {name}: WR1={wr1:02x} WR3={wr3:02x} WR4={wr4:02x} WR5={wr5:02x}, "
        )?;
        if let Some(baud) = baud {
            writeln!(
                output,
                "{baud:.3} baud, RX frames={}, TX frames={}",
                serial.received(port),
                serial.transmitted(port),
            )?;
        } else {
            writeln!(output, "baud latch unset")?;
        }
    }
    Ok(())
}

/// Summarize buffered data transfers without logging any disk payload bytes.
#[derive(Default)]
struct WinchesterTrace {
    seen: bool,
    read_bytes: u64,
    written_bytes: u64,
    repeated_polls: u64,
}

impl WinchesterTrace {
    /// Return true for the data port. It is counted in the footer only.
    fn record(&mut self, transfer: BusTransfer) -> bool {
        self.seen = true;
        if transfer.address & 7 != 0 {
            return false;
        }
        self.read_bytes += u64::from(transfer.operation == BusOperation::IoRead);
        self.written_bytes += u64::from(transfer.operation == BusOperation::IoWrite);
        true
    }
}

/// Summarize the programmed geometry, completed SRAM writes, and ROM glyphs.
fn write_video_summary(mut output: impl Write, machine: &Kaypro10) -> io::Result<()> {
    let video = machine.video();
    let timing = video.timing();
    let [character_writes, attribute_writes] = video.ram_writes();
    let spaces = video
        .characters()
        .iter()
        .filter(|&&byte| byte == b' ')
        .count();
    let nonzero_attributes = video.attributes().iter().filter(|&&byte| byte != 0).count();
    let space_dots: u32 = (0..16)
        .map(|row| video.glyph_row(b' ', row).count_ones())
        .sum();
    let letter_dots: u32 = (0..16)
        .map(|row| video.glyph_row(b'A', row).count_ones())
        .sum();
    writeln!(
        output,
        "# video timing: {} columns, {} rows, {} lines per character, {} CCLKs per line, {} lines per frame",
        timing.columns,
        timing.rows,
        timing.character_height,
        timing.line_clocks,
        timing.frame_lines,
    )?;
    writeln!(
        output,
        "# video RAM: {character_writes} character writes, {attribute_writes} attribute writes, {spaces} spaces, {nonzero_attributes} nonzero attributes"
    )?;
    writeln!(
        output,
        "# character ROM lit dots: space={space_dots}, A={letter_dots}"
    )
}

/// Write a CSV row without copying firmware or video RAM contents.
fn write_transfer(
    mut output: impl Write,
    transfer: BusTransfer,
    last_fetch: Option<u16>,
    rom_selected: bool,
) -> io::Result<()> {
    let operation = match transfer.operation {
        BusOperation::OpcodeFetch => "fetch",
        BusOperation::MemoryRead => "mem-read",
        BusOperation::MemoryWrite => "mem-write",
        BusOperation::IoRead => "io-read",
        BusOperation::IoWrite => "io-write",
    };
    let device = match transfer.device {
        BusDevice::MonitorRom => "monitor",
        BusDevice::Ram => "ram",
        BusDevice::SystemPort => "system-port",
        BusDevice::Crtc => "crtc",
        BusDevice::VideoRam => "video-ram",
        BusDevice::Floppy => "floppy",
        BusDevice::Winchester => "winchester",
        BusDevice::Serial if transfer.address & 8 == 0 => "sio1",
        BusDevice::Serial => "sio2",
        BusDevice::SerialBaud => "serial-baud",
        BusDevice::ParallelPrinter => "parallel-printer",
        BusDevice::UnmodeledIo => "unmodeled-io",
    };
    let floppy_data = transfer.device == BusDevice::Floppy && transfer.address & 3 == 3;
    let serial_data = transfer.device == BusDevice::Serial && transfer.address & 2 == 0;
    let address = if floppy_data || serial_data || transfer.device == BusDevice::ParallelPrinter {
        // OUT (n),A also places the payload on the upper address lines.
        transfer.address & 0xff
    } else {
        transfer.address
    };
    write!(output, "{},{operation},{:04x},", transfer.edge, address)?;
    // Some devices receive ROM tables verbatim during initialization.
    let show_data = match transfer.device {
        BusDevice::SystemPort => true,
        // Sector and format-stream bytes can contain user data.
        BusDevice::Floppy => !floppy_data,
        BusDevice::Winchester => true,
        BusDevice::Serial => !serial_data,
        BusDevice::SerialBaud => true,
        BusDevice::VideoRam => false,
        _ => transfer.operation == BusOperation::IoRead,
    };
    if show_data {
        write!(output, "{:02x}", transfer.data)?;
    }
    write!(output, ",{device},")?;
    write_context(output, last_fetch, rom_selected, transfer.wait_states)
}

/// Append the current instruction, memory bank, and wait states to a CSV row.
fn write_context(
    mut output: impl Write,
    last_fetch: Option<u16>,
    rom_selected: bool,
    wait_states: u8,
) -> io::Result<()> {
    let bank = if rom_selected { "rom" } else { "ram" };
    if let Some(address) = last_fetch {
        write!(output, "{address:04x}")?;
    }
    writeln!(output, ",{bank},{wait_states}")
}

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1).peekable();
    if arguments
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    #[cfg(all(feature = "gui", target_os = "macos"))]
    let arguments = (arguments.peek().is_none()
        && env::current_exe().is_ok_and(|path| inside_app_bundle(&path)))
    .then(|| OsString::from("--gui"))
    .into_iter()
    .chain(arguments);

    match run(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Finder and Dock launches supply no arguments to the bundled executable.
#[cfg(all(feature = "gui", target_os = "macos"))]
fn inside_app_bundle(executable: &Path) -> bool {
    executable.parent().is_some_and(|macos| {
        macos.ends_with("Contents/MacOS")
            && macos
                .ancestors()
                .nth(2)
                .and_then(Path::extension)
                .is_some_and(|extension| extension == "app")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaypro_10_emulator::floppy::IMAGE_BYTES;
    use kaypro_10_emulator::rom::ROM_SIZE;

    #[cfg(all(feature = "gui", target_os = "macos"))]
    #[test]
    fn only_an_executable_inside_an_app_bundle_defaults_to_the_gui() {
        assert!(inside_app_bundle(Path::new(
            "/Applications/Kaypro 10.app/Contents/MacOS/kaypro-10-emulator"
        )));
        assert!(!inside_app_bundle(Path::new(
            "target/release/kaypro-10-emulator"
        )));
        assert!(!inside_app_bundle(Path::new(
            "/tmp/Kaypro 10/Contents/MacOS/kaypro-10-emulator"
        )));
    }

    #[test]
    fn headless_discards_endpoint_output_without_changing_bus_or_counts() {
        let program = [
            0x3e, 0x0e, 0xd3, 0x00, 0xd3, 0x08, 0x3e, 0x04, 0xd3, 0x06, 0xd3, 0x0e, 0x3e, 0x44,
            0xd3, 0x06, 0xd3, 0x0e, 0x3e, 0x05, 0xd3, 0x06, 0xd3, 0x0e, 0x3e, 0x68, 0xd3, 0x06,
            0xd3, 0x0e, 0x3e, b'M', 0xd3, 0x04, 0x3e, b'S', 0xd3, 0x0c, 0x3e, b'P', 0xd3, 0x18,
            0x3e, 0x87, 0xd3, 0x14, 0x76,
        ];
        let mut rom = [0; ROM_SIZE];
        rom[..program.len()].copy_from_slice(&program);
        let make_machine = || Kaypro10::new(RomImages::new(rom, [0; ROM_SIZE]));
        let mut normal = make_machine();
        let mut headless = make_machine();
        discard_headless_output(&mut headless);
        for machine in [&mut normal, &mut headless] {
            machine
                .serial_mut()
                .set_modem_inputs(SerialPort::Modem, true, true);
            machine
                .serial_mut()
                .set_modem_inputs(SerialPort::Printer, true, true);
        }
        for _ in 0..500_000 {
            assert_eq!(normal.tick(), headless.tick());
        }
        for port in [SerialPort::Modem, SerialPort::Printer] {
            assert_eq!(normal.serial().transmitted(port), 1);
            assert_eq!(headless.serial().transmitted(port), 1);
            assert!(normal.serial_mut().take_transmitted(port).is_some());
        }
        for port in [
            SerialPort::Modem,
            SerialPort::Keyboard,
            SerialPort::Printer,
            SerialPort::Expansion,
        ] {
            assert!(headless.serial_mut().take_transmitted(port).is_none());
        }
        assert_eq!(normal.drain_parallel_output().collect::<Vec<_>>(), [b'P']);
        assert_eq!(headless.drain_parallel_output().next(), None);
    }

    #[test]
    fn launch_can_supply_or_disconnect_the_expansion_clock() {
        use kaypro_10_emulator::rom::UNIVERSAL_ROM_SIZE;

        for (option, roms, expected) in [
            (
                "19200",
                RomImages::new([0; ROM_SIZE], [0; ROM_SIZE]),
                Some(19_200.0),
            ),
            (
                "0",
                RomImages::universal([0; UNIVERSAL_ROM_SIZE], [0; ROM_SIZE]),
                None,
            ),
        ] {
            let options = Options::parse(
                [
                    "--boot-rom",
                    "boot",
                    "--character-rom",
                    "char",
                    "--expansion-clock",
                    option,
                ]
                .into_iter()
                .map(OsString::from),
            )
            .unwrap();
            let machine = options.boot_input().unwrap().new_machine(roms);
            assert_eq!(machine.serial().baud(SerialPort::Expansion), expected);
            let mut trace = Vec::new();
            write_serial_summary(&mut trace, &machine).unwrap();
            let trace = String::from_utf8(trace).unwrap();
            assert_eq!(trace.contains("# SIO expansion:"), expected.is_some());
        }
    }

    #[test]
    fn winchester_export_publishes_only_complete_new_images() {
        let directory = tempfile::tempdir().unwrap();
        let failed = directory.path().join("failed.img");
        let error = image_files::write_new_image(&failed, |file| {
            file.write_all(&[0x42; 1024])?;
            Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "simulated disk full",
            ))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WriteZero);
        assert!(!failed.exists());
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);

        let output = directory.path().join("disk.img");
        let error = export_winchester(&output, None).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!output.exists());

        let disk =
            WinchesterDisk::from_bytes(vec![0x4d; kaypro_10_emulator::winchester::IMAGE_BYTES])
                .unwrap();
        export_winchester(&output, Some(&disk)).unwrap();
        let original = std::fs::read(&output).unwrap();
        assert_eq!(original, disk.as_bytes());
        assert!(export_winchester(&output, Some(&disk)).is_err());
        assert_eq!(std::fs::read(output).unwrap(), original);
    }

    #[test]
    fn creates_blank_media_without_roms_and_preserves_existing_files() {
        let directory = tempfile::tempdir().unwrap();
        let floppy = directory.path().join("blank disk.img");
        let winchester = directory.path().join("blank disk.hd");

        run(["create-floppy".into(), floppy.clone().into_os_string()].into_iter()).unwrap();
        run([
            "create-hard-disk".into(),
            winchester.clone().into_os_string(),
        ]
        .into_iter())
        .unwrap();
        let floppy_data = FloppyDisk::load(&floppy).unwrap();
        let winchester_data = WinchesterDisk::load(&winchester).unwrap();
        assert_eq!(floppy_data.as_bytes().len(), 409_600);
        assert_eq!(winchester_data.as_bytes().len(), 10_653_696);
        assert!(floppy_data.as_bytes().iter().all(|&byte| byte == 0xe5));
        assert!(winchester_data.as_bytes().iter().all(|&byte| byte == 0xe5));

        let error = run(["create-hard-disk".into(), floppy.clone().into_os_string()].into_iter())
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(floppy).unwrap(), floppy_data.as_bytes());

        let wrong_format = directory.path().join("blank.imd");
        let error = run([
            "create-floppy".into(),
            wrong_format.clone().into_os_string(),
        ]
        .into_iter())
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!wrong_format.exists());
    }

    #[test]
    fn schedules_floppy_insertion_in_t_states() {
        let options = Options::parse(
            [
                "--boot-rom",
                "monitor",
                "--character-rom",
                "glyphs",
                "--floppy",
                "disk",
                "--floppy-at",
                "4",
            ]
            .into_iter()
            .map(OsString::from),
        )
        .unwrap();
        let mut machine = Kaypro10::new(RomImages::new([0; ROM_SIZE], [0; ROM_SIZE]));
        let mut input = BootInput {
            floppy: Some(FloppyDisk::from_bytes(vec![0; IMAGE_BYTES]).unwrap()),
            floppy_edge: options.floppy_edge,
            keyboard: &[],
            expansion_clock_hz: None,
        };
        for _ in 0..8 {
            input.tick(&mut machine);
            assert!(machine.floppy().disk().is_none());
        }
        input.tick(&mut machine);
        assert!(machine.floppy().disk().is_some());
        assert!(input.floppy.is_none());
    }
}
