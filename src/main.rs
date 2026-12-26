//! Headless monitor boot trace for the Kaypro 10.

use std::env;
use std::ffi::OsString;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use kayproemu::machine::{BusDevice, BusOperation, BusTransfer, Kaypro10};
use kayproemu::rom::RomImages;

const USAGE: &str = "Usage: kayproemu --boot-rom FILE --character-rom FILE [--t-states COUNT]\n\
Run a headless monitor boot trace. COUNT defaults to 2500000.\n\
Trace reset, initial memory transfers, and I/O through the first unmodeled I/O read.";
const DEFAULT_T_STATES: u64 = 2_500_000;
const TRACED_MEMORY_TRANSFERS: u64 = 16;
const TRACED_VIDEO_TRANSFERS: u64 = 96;

/// Paths to firmware selected for this run and the trace time limit.
struct Options {
    boot_rom: PathBuf,
    character_rom: PathBuf,
    edge_budget: u64,
}

impl Options {
    /// Accept OS-native paths and validate that the T-state budget fits in edges.
    fn parse(mut arguments: impl Iterator<Item = OsString>) -> io::Result<Self> {
        let mut boot_rom = None;
        let mut character_rom = None;
        let mut t_states = None;
        while let Some(option) = arguments.next() {
            let flag = option.to_string_lossy();
            match flag.as_ref() {
                "--boot-rom" if boot_rom.is_none() => {
                    boot_rom = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
                }
                "--character-rom" if character_rom.is_none() => {
                    character_rom = Some(PathBuf::from(option_value(&mut arguments, &flag)?));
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
                _ => return Err(argument_error(format!("unexpected option '{flag}'"))),
            }
        }
        let edge_budget = t_states
            .unwrap_or(DEFAULT_T_STATES)
            .checked_mul(2)
            .ok_or_else(|| argument_error("--t-states is too large"))?;
        Ok(Self {
            boot_rom: boot_rom.ok_or_else(|| argument_error("--boot-rom is required"))?,
            character_rom: character_rom
                .ok_or_else(|| argument_error("--character-rom is required"))?,
            edge_budget,
        })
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

/// Include the command syntax with errors in its arguments.
fn argument_error(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{message}\n{USAGE}"))
}

/// Run the trace with ROMs selected at launch.
fn run(arguments: impl Iterator<Item = OsString>) -> io::Result<()> {
    let options = Options::parse(arguments)?;
    let roms = RomImages::load(options.boot_rom, options.character_rom)?;
    let mut machine = Kaypro10::new(roms);
    let mut output = BufWriter::new(io::stdout().lock());
    trace_boot(&mut machine, options.edge_budget, &mut output)?;
    output.flush()
}

/// Trace the boot until firmware first needs a peripheral read or time expires.
fn trace_boot(machine: &mut Kaypro10, edge_budget: u64, mut output: impl Write) -> io::Result<()> {
    writeln!(output, "# Kaypro 10 81-180, 4 MHz, clock edges from reset")?;
    writeln!(
        output,
        "# first {TRACED_MEMORY_TRANSFERS} memory and {TRACED_VIDEO_TRANSFERS} video transfers plus other I/O"
    )?;
    writeln!(
        output,
        "edge,operation,address,data,device,last_m1,bank,wait_t"
    )?;
    writeln!(output, "0,reset-assert,,,,,rom,0")?;
    let mut memory_transfers = 0;
    let mut video_transfers = 0;
    let mut video_wait_states = 0;
    let mut last_fetch = None;
    let mut stop = "time budget";

    for _ in 0..edge_budget {
        let in_reset = machine.reset_active();
        let transfer = machine.tick();
        if in_reset && !machine.reset_active() {
            writeln!(
                output,
                "{},reset-release,,,,,rom,0",
                machine.elapsed_edges()
            )?;
        }
        let Some(transfer) = transfer else { continue };
        match transfer.operation {
            BusOperation::IoRead | BusOperation::IoWrite => {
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
    write_video_summary(output, machine)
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
        BusDevice::UnmodeledIo => "unmodeled-io",
    };
    let bank = if rom_selected { "rom" } else { "ram" };
    write!(
        output,
        "{},{operation},{:04x},",
        transfer.edge, transfer.address
    )?;
    // Some devices receive ROM tables verbatim during initialization.
    if transfer.device == BusDevice::SystemPort
        || (transfer.operation == BusOperation::IoRead && transfer.device != BusDevice::VideoRam)
    {
        write!(output, "{:02x}", transfer.data)?;
    }
    write!(output, ",{device},")?;
    if let Some(address) = last_fetch {
        write!(output, "{address:04x}")?;
    }
    writeln!(output, ",{bank},{}", transfer.wait_states)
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
    match run(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
