//! CPU bus and devices of the Kaypro 10 81-180 board.

use crate::cpu::{CpuInputs, CpuOutputs, Z80a};
use crate::floppy::{FloppyDisk, Wd1793};
use crate::rom::{ROM_SIZE, RomImages};
use crate::serial::SerialPorts;
use crate::video::Video;
use crate::winchester::{Wd1002, WinchesterDisk};

const RAM_SIZE: usize = 65_536;
const HIGH_RAM_START: u16 = 0x8000;
const BANK_BIT: u8 = 0x80;
const WINCHESTER_RESET_BIT: u8 = 0x02;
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
    /// The 2732 at U42. Writes in its aperture are discarded.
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

/// A Kaypro 10 with memory, video, serial I/O, and disk controllers.
pub struct Kaypro10 {
    cpu: Z80a,
    monitor_rom: [u8; ROM_SIZE],
    video: Video,
    video_cycle: Option<VideoCycle>,
    floppy: Wd1793,
    winchester: Wd1002,
    serial: SerialPorts,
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
        Self {
            cpu: Z80a::new(),
            monitor_rom: roms.monitor,
            video: Video::new(roms.character),
            video_cycle: None,
            floppy: Wd1793::new(),
            winchester: Wd1002::new(),
            serial: SerialPorts::new(),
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

    /// Inspect a byte using the current CPU memory map.
    #[must_use]
    pub fn read_memory(&self, address: u16) -> u8 {
        let index = usize::from(address);
        if self.rom_at(address) {
            // U42 sees A0–A11. U50 selects it using only A15 and BANK.
            self.monitor_rom[index & (ROM_SIZE - 1)]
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

    /// Inspect the controller's registers, request lines, and mounted disk.
    #[must_use]
    pub fn floppy(&self) -> &Wd1793 {
        &self.floppy
    }

    /// Mount a Winchester image and return the previous image with its writes.
    pub fn insert_hard_disk(&mut self, disk: WinchesterDisk) -> Option<WinchesterDisk> {
        self.winchester.insert_disk(disk)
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
            Some(BusOperation::IoRead) if is_system_port(before.address) => {
                // U5 reports the printer status pin in place of latch bit 6.
                // An unconnected printer input is high in this board model.
                self.system_latch | PRINTER_STATUS_BIT
            }
            Some(BusOperation::IoRead)
                if is_floppy_port(before.address)
                    || is_winchester_port(before.address)
                    || is_serial_port(before.address) =>
            {
                self.peripheral_read_data
            }
            Some(BusOperation::IoRead) => video_data,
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
        if matches!(current, Some(BusOperation::IoRead | BusOperation::IoWrite))
            && is_video_port(after.address)
        {
            self.video_cycle = Some(VideoCycle {
                started: self.edges,
                read_data: OPEN_BUS,
            });
        } else if current == Some(BusOperation::IoWrite) && is_system_port(after.address) {
            // U6 enables U11 when the first system-port write opens the latch.
            self.system_latch = after.data;
            self.floppy.set_latch(after.data);
            // Adapter U1 inverts U11 D1 to the WD1002-HDO's active-low MR.
            self.winchester
                .set_reset(after.data & WINCHESTER_RESET_BIT != 0, self.edges);
        } else if current == Some(BusOperation::IoRead) {
            // Sample peripheral registers once and hold the byte through the strobe.
            if is_floppy_port(after.address) {
                self.peripheral_read_data = self.floppy.read_register(after.address);
            } else if is_winchester_port(after.address) {
                self.peripheral_read_data =
                    self.winchester.read_register(after.address, self.edges);
            } else if is_serial_port(after.address) {
                self.peripheral_read_data = self.serial.read(after.address);
            }
        }

        let operation = previous?;
        let device = self.bus_device(operation, before.address);
        if operation == BusOperation::MemoryWrite && device == BusDevice::Ram {
            self.ram[usize::from(before.address)] = before.data;
        } else if operation == BusOperation::IoWrite && device == BusDevice::Floppy {
            self.floppy.write_register(before.address, before.data);
        } else if operation == BusOperation::IoWrite && device == BusDevice::Winchester {
            self.winchester
                .write_register(before.address, before.data, self.edges);
        } else if operation == BusOperation::IoWrite && device == BusDevice::Serial {
            self.serial.write(before.address, before.data);
        } else if operation == BusOperation::IoWrite && device == BusDevice::SerialBaud {
            self.serial.write_baud(before.address, before.data);
        } else if operation == BusOperation::OpcodeFetch {
            // The SIOs see RETI as two consecutive M1 opcode reads.
            if self.reti_prefix && read_data == 0x4d {
                self.serial.reti();
            }
            self.reti_prefix = read_data == 0xed;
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
            BusOperation::IoRead | BusOperation::IoWrite if is_system_port(address) => {
                BusDevice::SystemPort
            }
            BusOperation::IoRead | BusOperation::IoWrite if is_floppy_port(address) => {
                BusDevice::Floppy
            }
            BusOperation::IoRead | BusOperation::IoWrite if is_winchester_port(address) => {
                BusDevice::Winchester
            }
            BusOperation::IoRead | BusOperation::IoWrite if is_serial_port(address) => {
                BusDevice::Serial
            }
            BusOperation::IoWrite if is_baud_port(address) => BusDevice::SerialBaud,
            BusOperation::IoRead | BusOperation::IoWrite if is_video_port(address) => {
                if address & 2 != 0 {
                    BusDevice::VideoRam
                } else {
                    BusDevice::Crtc
                }
            }
            BusOperation::IoRead | BusOperation::IoWrite => BusDevice::UnmodeledIo,
            _ if self.rom_at(address) => BusDevice::MonitorRom,
            _ => BusDevice::Ram,
        }
    }
}

/// U19's system-port output decodes A7 and A4–A2; the other lines are aliases.
fn is_system_port(address: u16) -> bool {
    address & 0x009c == 0x0014
}

/// U12 selects U74 with A7 low and A4–A2 equal to 100.
fn is_floppy_port(address: u16) -> bool {
    address & 0x009c == 0x0010
}

/// The adapter's Y0 output selects the task file for A7 high and A6–A3 low.
fn is_winchester_port(address: u16) -> bool {
    address & 0x00f8 == 0x0080
}

/// U19 selects SIO1 at $04–$07 and SIO2 at $0C–$0F.
fn is_serial_port(address: u16) -> bool {
    address & 0x0094 == 0x0004
}

/// U19 and U3 drive the baud strobes at $00–$03 and $08–$0B.
fn is_baud_port(address: u16) -> bool {
    address & 0x0094 == 0
}

/// U19 drives VIDCS for A7 low and A4–A2 high.
fn is_video_port(address: u16) -> bool {
    address & 0x009c == 0x001c
}
