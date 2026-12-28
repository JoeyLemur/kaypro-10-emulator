//! CPU bus and devices of the original and Universal Kaypro 10 boards.

use std::collections::VecDeque;
use std::io;
use std::path::Path;

use crate::cpu::{CpuInputs, CpuOutputs, Z80a};
use crate::floppy::{FloppyDisk, Wd1793};
use crate::rom::{MonitorRom, ROM_SIZE, RomImages};
use crate::serial::SerialPorts;
use crate::video::Video;
use crate::winchester::{Wd1002, WinchesterDisk};

const RAM_SIZE: usize = 65_536;
const HIGH_RAM_START: u16 = 0x8000;
const BANK_BIT: u8 = 0x80;
const WINCHESTER_RESET_BIT: u8 = 0x02;
const PRINTER_STROBE_BIT: u8 = 0x08;
const PRINTER_STATUS_BIT: u8 = 0x40;
const OPEN_BUS: u8 = 0xff;
const RESET_EDGES: u8 = 6; // The Z80 requires at least three full clocks.

/// Type of transfer on the CPU bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusOperation {
    /// Memory read with `/M1` asserted.
    OpcodeFetch,
    /// Operand or data read from memory.
    MemoryRead,
    /// CPU write to the memory address space.
    MemoryWrite,
    /// Read from the I/O address space.
    IoRead,
    /// Write to the I/O address space.
    IoWrite,
}

impl BusOperation {
    /// Decode the active read or write strobe and ignore refresh and INT ACK.
    fn from_pins(pins: CpuOutputs) -> Option<Self> {
        if pins.mreq && !pins.refresh {
            if pins.read {
                return Some(if pins.m1 {
                    Self::OpcodeFetch
                } else {
                    Self::MemoryRead
                });
            }
            if pins.write {
                return Some(Self::MemoryWrite);
            }
        }
        if pins.iorq && !pins.m1 {
            if pins.read {
                return Some(Self::IoRead);
            }
            if pins.write {
                return Some(Self::IoWrite);
            }
        }
        None
    }
}

/// Device selected by a bus transfer on the current board.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusDevice {
    /// The original 2732 or Universal 2764 monitor EPROM.
    MonitorRom,
    /// Main DRAM.
    Ram,
    /// The system output latch and input buffer at U11 and U5.
    SystemPort,
    /// The 6545 address, status, or data port.
    Crtc,
    /// Video access with A1 enabling the external SRAM latches.
    VideoRam,
    /// The four WD1793 registers at U74.
    Floppy,
    /// The WD1002-HDO task file and data port on the J9 adapter.
    Winchester,
    /// The U23 or U27 Z80 SIO control or data port.
    Serial,
    /// The U16 baud-rate generator's write-only latches.
    SerialBaud,
    /// The parallel printer's write-only data latch.
    ParallelPrinter,
    /// A port without a device model. Reads return `0xff`.
    UnmodeledIo,
}

/// One transfer observed at the end of a CPU read or write strobe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusTransfer {
    /// Clock edge at which the strobe ended, including time spent in reset.
    pub edge: u64,
    /// CPU bus operation.
    pub operation: BusOperation,
    /// Device selected for the transfer.
    pub device: BusDevice,
    /// All 16 address lines. The board decodes only the relevant port bits.
    pub address: u16,
    /// Data on the bus immediately before the strobe ended.
    pub data: u8,
    /// External T-states inserted by the board during this transfer.
    pub wait_states: u8,
}

/// The system-clock synchronizer for one selected video-port transfer.
struct VideoCycle {
    started: u64,
    read_data: u8,
}

/// A Kaypro 10 with memory, video, printer and serial I/O, and disk controllers.
pub struct Kaypro10 {
    cpu: Z80a,
    monitor_rom: MonitorRom,
    video: Video,
    video_cycle: Option<VideoCycle>,
    floppy: Wd1793,
    winchester: Wd1002,
    serial: SerialPorts,
    printer_data: Option<u8>,
    printer_output: VecDeque<u8>,
    retain_printer_output: bool,
    printer_status: u8,
    peripheral_read_data: u8,
    interrupt_vector: u8,
    reti_prefix: bool,
    ram: Box<[u8]>,
    system_latch: u8,
    reset_edges: u8,
    edges: u64,
}

impl Kaypro10 {
    /// Power on with zeroed emulated RAM and the digital reset pulse asserted.
    #[must_use]
    pub fn new(roms: RomImages) -> Self {
        let mut serial = SerialPorts::new();
        serial.set_universal_board(roms.monitor.is_universal());
        Self {
            cpu: Z80a::new(),
            monitor_rom: roms.monitor,
            video: Video::new(roms.character),
            video_cycle: None,
            floppy: Wd1793::new(),
            winchester: Wd1002::new(),
            serial,
            printer_data: None,
            printer_output: VecDeque::new(),
            retain_printer_output: true,
            printer_status: PRINTER_STATUS_BIT,
            peripheral_read_data: OPEN_BUS,
            interrupt_vector: OPEN_BUS,
            reti_prefix: false,
            ram: vec![0; RAM_SIZE].into_boxed_slice(),
            system_latch: OPEN_BUS,
            reset_edges: RESET_EDGES,
            edges: 0,
        }
    }

    /// Assert a new reset pulse and restore the monitor ROM aperture.
    ///
    /// RAM and the elapsed-edge counter survive this warm reset. The board
    /// uses a fixed digital pulse and abstracts the RC charging interval.
    pub fn reset(&mut self) {
        self.cpu.reset();
        self.video.reset();
        self.video_cycle = None;
        self.floppy.reset();
        self.winchester.set_reset(true, self.edges);
        self.serial.reset();
        self.peripheral_read_data = OPEN_BUS;
        self.interrupt_vector = OPEN_BUS;
        self.reti_prefix = false;
        // /RST clears U6, disabling the U11 outputs. R17 pulls BANK high
        // until the first system-port write enables U11 again.
        self.system_latch = OPEN_BUS;
        self.reset_edges = RESET_EDGES;
    }

    /// Install a ROM pair and boot it with cleared main and video RAM.
    ///
    /// Keep the mounted disks and the elapsed clock used by host input.
    pub fn replace_roms_and_reset(&mut self, roms: RomImages) {
        self.serial.set_universal_board(roms.monitor.is_universal());
        self.monitor_rom = roms.monitor;
        self.video = Video::new(roms.character);
        self.ram.fill(0);
        self.reset();
    }

    /// Return whether the digital reset pulse is still active.
    #[must_use]
    pub fn reset_active(&self) -> bool {
        self.reset_edges != 0
    }

    /// Return the number of 4 MHz CPU clock edges elapsed since power-on.
    #[must_use]
    pub fn elapsed_edges(&self) -> u64 {
        self.edges
    }

    /// Return whether the monitor ROM occupies the lower 32 KiB.
    #[must_use]
    pub fn monitor_rom_selected(&self) -> bool {
        self.system_latch & BANK_BIT != 0
    }

    /// Identify the Universal board selected by an 8 KiB monitor image.
    #[must_use]
    pub fn uses_universal_board(&self) -> bool {
        self.monitor_rom.is_universal()
    }

    /// Inspect a byte using the current CPU memory map.
    #[must_use]
    pub fn read_memory(&self, address: u16) -> u8 {
        let index = usize::from(address);
        if self.rom_at(address) {
            // The 2732 sees A0–A11. The Universal 2764 also sees A12.
            self.monitor_rom.read(index)
        } else {
            self.ram[index]
        }
    }

    /// Borrow the character-generator EPROM for the video subsystem.
    #[must_use]
    pub fn character_rom(&self) -> &[u8; ROM_SIZE] {
        self.video.character_rom()
    }

    /// Inspect the video controller, SRAM, and current raster output.
    #[must_use]
    pub fn video(&self) -> &Video {
        &self.video
    }

    /// Mount a floppy image and return the previous image with its writes.
    pub fn insert_floppy(&mut self, disk: FloppyDisk) -> Option<FloppyDisk> {
        self.floppy.insert_disk(disk)
    }

    /// Eject the floppy and return the in-memory media, including guest writes.
    pub fn eject_floppy(&mut self) -> Option<FloppyDisk> {
        self.floppy.eject_disk()
    }

    /// Acknowledge a successful host save of the mounted floppy.
    pub fn mark_floppy_saved(&mut self) {
        self.floppy.mark_disk_saved();
    }

    /// Switch the mounted floppy's write-back destination to an exported copy.
    pub fn use_saved_floppy(&mut self, path: &Path, raw: bool) -> io::Result<()> {
        self.floppy
            .disk_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No mounted floppy"))?
            .use_saved_image(path, raw)
    }

    /// Flush completed floppy writes to the mounted host file.
    pub fn flush_floppy_image(&mut self) -> io::Result<()> {
        self.floppy
            .disk_mut()
            .map_or(Ok(()), FloppyDisk::flush_image)
    }

    /// Inspect the controller's registers, request lines, and mounted disk.
    #[must_use]
    pub fn floppy(&self) -> &Wd1793 {
        &self.floppy
    }

    /// Mount a Winchester image and return the previous image with its writes.
    pub fn insert_hard_disk(&mut self, disk: WinchesterDisk) -> Option<WinchesterDisk> {
        self.winchester.insert_disk(disk)
    }

    /// Acknowledge a successful host save of the mounted Winchester.
    pub fn mark_hard_disk_saved(&mut self) {
        self.winchester.mark_disk_saved();
    }

    /// Switch the mounted Winchester's write-back destination to an exported copy.
    pub fn use_saved_hard_disk(&mut self, path: &Path) -> io::Result<()> {
        self.winchester
            .disk_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No mounted Winchester"))?
            .use_saved_image(path)
    }

    /// Flush completed Winchester writes to the mounted host file.
    pub fn flush_hard_disk_image(&mut self) -> io::Result<()> {
        self.winchester
            .disk_mut()
            .map_or(Ok(()), WinchesterDisk::flush_image)
    }

    /// Flush both drives, attempting each even if the other fails.
    pub fn flush_disk_images(&mut self) -> io::Result<()> {
        self.flush_floppy_image().and(self.flush_hard_disk_image())
    }

    /// Inspect the Winchester controller and mounted disk.
    #[must_use]
    pub fn winchester(&self) -> &Wd1002 {
        &self.winchester
    }

    /// Inspect the serial controllers and their endpoints.
    #[must_use]
    pub fn serial(&self) -> &SerialPorts {
        &self.serial
    }

    /// Drive the keyboard and other serial endpoints from a host frontend.
    pub fn serial_mut(&mut self) -> &mut SerialPorts {
        &mut self.serial
    }

    /// Drive the parallel connector's active-high BUSY input.
    pub fn set_parallel_printer_ready(&mut self, ready: bool) {
        self.printer_status = if ready { 0 } else { PRINTER_STATUS_BIT };
    }

    /// Enable or disable retention of parallel printer output for the host.
    /// Disabling retention also drops any previously queued output.
    pub fn set_parallel_output_retention(&mut self, retain: bool) {
        self.retain_printer_output = retain;
        if !retain {
            self.printer_output.clear();
        }
    }

    /// Take all bytes strobed to the parallel printer since the last drain.
    pub fn drain_parallel_output(&mut self) -> impl Iterator<Item = u8> + '_ {
        self.printer_output.drain(..)
    }

    /// Return the asserted state of the Z80's active-low floppy NMI input.
    #[must_use]
    pub fn floppy_nmi_asserted(&self) -> bool {
        // U43 NORs the two requests. U40 ORs the result with active-low HALT.
        self.cpu.outputs().halt && (self.floppy.drq() || self.floppy.intrq())
    }

    /// Advance one board clock edge and report a completed data transfer.
    ///
    /// The clock runs during reset with the CPU held idle. Between other
    /// edges the board drives read data; memory writes commit once per bus
    /// cycle. The system latch responds as soon as its write strobe asserts.
    pub fn tick(&mut self) -> Option<BusTransfer> {
        self.edges += 1;
        let in_reset = self.reset_active();
        self.video.tick(in_reset);
        if in_reset {
            self.reset_edges -= 1;
            if self.reset_edges == 0 {
                self.floppy.release_reset();
            }
            return None;
        }

        // U74's 1 MHz clock advances once per four 4 MHz CPU T-states.
        if self.edges.is_multiple_of(8) {
            self.floppy.tick();
        }
        self.winchester.tick(self.edges);
        self.serial.tick(self.edges);
        let before = self.cpu.outputs();
        let previous = BusOperation::from_pins(before);
        let (video_data, wait) = self.clock_video_bus(before);
        let read_data = match previous {
            Some(BusOperation::OpcodeFetch | BusOperation::MemoryRead) => {
                self.read_memory(before.address)
            }
            Some(BusOperation::IoRead) => {
                match self.io_device(BusOperation::IoRead, before.address) {
                    // The printer connector supplies bit 6 instead of the system latch.
                    BusDevice::SystemPort => {
                        (self.system_latch & !PRINTER_STATUS_BIT) | self.printer_status
                    }
                    BusDevice::Floppy | BusDevice::Winchester | BusDevice::Serial => {
                        self.peripheral_read_data
                    }
                    _ => video_data,
                }
            }
            _ if before.m1 && before.iorq => self.interrupt_vector,
            _ => OPEN_BUS,
        };
        let after = self.cpu.tick(CpuInputs {
            data: read_data,
            wait,
            irq: self.serial.irq(),
            nmi: self.floppy_nmi_asserted(),
        });
        let current = BusOperation::from_pins(after);

        if after.m1 && after.iorq && !(before.m1 && before.iorq) {
            // Only the first edge of M1/IORQ acknowledges the daisy chain.
            self.interrupt_vector = self.serial.acknowledge();
        }
        if current == previous {
            return None;
        }
        let completed_video_cycle = self.video_cycle.take().is_some();
        if let Some(operation @ (BusOperation::IoRead | BusOperation::IoWrite)) = current {
            self.start_io(operation, after);
        }

        let operation = previous?;
        let device = self.bus_device(operation, before.address);
        match (operation, device) {
            (BusOperation::MemoryWrite, BusDevice::Ram) => {
                self.ram[usize::from(before.address)] = before.data;
            }
            (BusOperation::IoWrite, BusDevice::Floppy) => {
                self.floppy.write_register(before.address, before.data);
            }
            (BusOperation::IoWrite, BusDevice::Winchester) => {
                self.winchester
                    .write_register(before.address, before.data, self.edges);
            }
            (BusOperation::IoWrite, BusDevice::Serial) => {
                self.serial.write(before.address, before.data);
            }
            (BusOperation::IoWrite, BusDevice::SerialBaud) => {
                self.serial.write_baud(before.address, before.data);
            }
            (BusOperation::IoWrite, BusDevice::ParallelPrinter) => {
                self.printer_data = Some(before.data);
            }
            (BusOperation::OpcodeFetch, _) => {
                // The SIOs see RETI as two consecutive M1 opcode reads.
                if self.reti_prefix && read_data == 0x4d {
                    self.serial.reti();
                }
                self.reti_prefix = read_data == 0xed;
            }
            _ => {}
        }
        let data = match operation {
            BusOperation::MemoryWrite | BusOperation::IoWrite => before.data,
            _ => read_data,
        };
        Some(BusTransfer {
            edge: self.edges,
            operation,
            device,
            address: before.address,
            data,
            wait_states: u8::from(completed_video_cycle),
        })
    }

    /// Start a selected I/O strobe and hold any sampled data through the read.
    fn start_io(&mut self, operation: BusOperation, pins: CpuOutputs) {
        let device = self.io_device(operation, pins.address);
        if matches!(device, BusDevice::Crtc | BusDevice::VideoRam) {
            self.video_cycle = Some(VideoCycle {
                started: self.edges,
                read_data: OPEN_BUS,
            });
        } else if operation == BusOperation::IoWrite && device == BusDevice::SystemPort {
            // The printer samples its latched byte on the falling edge of /PSTROB.
            if self.system_latch & PRINTER_STROBE_BIT != 0
                && pins.data & PRINTER_STROBE_BIT == 0
                && self.retain_printer_output
                && let Some(byte) = self.printer_data
            {
                self.printer_output.push_back(byte);
            }
            self.system_latch = pins.data;
            self.floppy.set_latch(pins.data);
            // The adapter inverts system-latch D1 to the WD1002-HDO's active-low reset.
            self.winchester
                .set_reset(pins.data & WINCHESTER_RESET_BIT != 0, self.edges);
        } else if operation == BusOperation::IoRead {
            self.peripheral_read_data = match device {
                BusDevice::Floppy => self.floppy.read_register(pins.address),
                BusDevice::Winchester => self.winchester.read_register(pins.address, self.edges),
                BusDevice::Serial => self.serial.read(pins.address),
                _ => OPEN_BUS,
            };
        }
    }

    /// Clock U33/U30's shared phi2 and WAIT pulse for the selected access.
    fn clock_video_bus(&mut self, pins: CpuOutputs) -> (u8, bool) {
        let Some(cycle) = &mut self.video_cycle else {
            return (OPEN_BUS, false);
        };
        // VIDCS first asserts on T2 rise. U33 sees it on the following
        // rising edge and holds phi2 (and WAIT) for one CPU clock.
        let elapsed = self.edges - cycle.started;
        if elapsed == 4 {
            if pins.read {
                cycle.read_data = self.video.read_port(pins.address as u8);
            } else {
                self.video.write_port(pins.address as u8, pins.data);
            }
        }
        (cycle.read_data, (2..4).contains(&elapsed))
    }

    /// Bank 1 disables normal DRAM access in the monitor aperture.
    fn rom_at(&self, address: u16) -> bool {
        self.monitor_rom_selected() && address < HIGH_RAM_START
    }

    /// Resolve the board device for a memory or I/O cycle.
    fn bus_device(&self, operation: BusOperation, address: u16) -> BusDevice {
        match operation {
            BusOperation::IoRead | BusOperation::IoWrite => self.io_device(operation, address),
            _ if self.rom_at(address) => BusDevice::MonitorRom,
            _ => BusDevice::Ram,
        }
    }

    /// Decode the normal port bank and the independent Winchester adapter.
    fn io_device(&self, operation: BusOperation, address: u16) -> BusDevice {
        if is_winchester_port(address) {
            return BusDevice::Winchester;
        }
        // On the Universal board, A5 enables U27 for the PIO and optional RTC.
        // It disables U26, so those addresses do not mirror the base ports.
        if self.uses_universal_board() && address & 0x20 != 0 {
            return BusDevice::UnmodeledIo;
        }
        match address & 0x009c {
            0x0014 => BusDevice::SystemPort,
            0x0010 => BusDevice::Floppy,
            0x0004 | 0x000c => BusDevice::Serial,
            0x0000 | 0x0008 if operation == BusOperation::IoWrite => BusDevice::SerialBaud,
            0x0018 if operation == BusOperation::IoWrite => BusDevice::ParallelPrinter,
            0x001c if address & 2 != 0 => BusDevice::VideoRam,
            0x001c => BusDevice::Crtc,
            _ => BusDevice::UnmodeledIo,
        }
    }
}

/// The adapter's Y0 output selects the task file for A7 high and A6–A3 low.
fn is_winchester_port(address: u16) -> bool {
    address & 0x00f8 == 0x0080
}
