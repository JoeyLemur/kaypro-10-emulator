//! Digital reset, main memory, and system port of the Kaypro 10 81-180 board.

use crate::cpu::{CpuInputs, CpuOutputs, Z80a};
use crate::rom::{ROM_SIZE, RomImages};

const RAM_SIZE: usize = 65_536;
const HIGH_RAM_START: u16 = 0x8000;
const BANK_BIT: u8 = 0x80;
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
}

/// A Kaypro 10 with its monitor ROM, main RAM, and system port wired to the CPU.
pub struct Kaypro10 {
    cpu: Z80a,
    roms: RomImages,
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
            roms,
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
            self.roms.monitor[index & (ROM_SIZE - 1)]
        } else {
            self.ram[index]
        }
    }

    /// Borrow the character-generator EPROM for the video subsystem.
    #[must_use]
    pub fn character_rom(&self) -> &[u8; ROM_SIZE] {
        &self.roms.character
    }

    /// Advance one board clock edge and report a completed data transfer.
    ///
    /// The clock runs during reset with the CPU held idle. Between other
    /// edges the board drives read data; memory writes commit once per bus
    /// cycle. The system latch responds as soon as its write strobe asserts.
    pub fn tick(&mut self) -> Option<BusTransfer> {
        self.edges += 1;
        if self.reset_active() {
            self.reset_edges -= 1;
            return None;
        }

        let before = self.cpu.outputs();
        let previous = BusOperation::from_pins(before);
        let read_data = match previous {
            Some(BusOperation::OpcodeFetch | BusOperation::MemoryRead) => {
                self.read_memory(before.address)
            }
            Some(BusOperation::IoRead) if is_system_port(before.address) => {
                // U5 reports the printer status pin in place of latch bit 6.
                // An unconnected printer input is high in this board model.
                self.system_latch | PRINTER_STATUS_BIT
            }
            _ => OPEN_BUS,
        };
        let after = self.cpu.tick(CpuInputs {
            data: read_data,
            ..CpuInputs::default()
        });
        let current = BusOperation::from_pins(after);

        if current == previous {
            return None;
        }
        if current == Some(BusOperation::IoWrite) && is_system_port(after.address) {
            // U6 enables U11 when the first system-port write opens the latch.
            self.system_latch = after.data;
        }

        let operation = previous?;
        let device = self.bus_device(operation, before.address);
        if operation == BusOperation::MemoryWrite && device == BusDevice::Ram {
            self.ram[usize::from(before.address)] = before.data;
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
        })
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
