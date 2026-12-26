//! Z80A interface for a machine that advances the CPU one clock edge at a time.

use emu198x_zilog_z80::Z80;
use emu198x_zilog_z80::walker::Prefix;

/// Kaypro 10 CPU clock frequency in hertz.
pub const CPU_CLOCK_HZ: u32 = 4_000_000;

/// CPU clock edges per second. A Z80 T-state spans two edges.
pub const CPU_EDGES_PER_SECOND: u32 = 2 * CPU_CLOCK_HZ;

/// Inputs driven by the machine immediately before a CPU clock edge.
///
/// A true control signal means the corresponding active-low pin is asserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuInputs {
    /// Byte driven by memory, an I/O device, or the interrupt vector source.
    pub data: u8,
    /// Active-low `/WAIT` level, sampled by the CPU at the appropriate edge.
    pub wait: bool,
    /// Active-low `/INT` level for a maskable interrupt request.
    pub irq: bool,
    /// Active-low `/NMI` level. A transition to asserted requests an NMI.
    pub nmi: bool,
}

impl Default for CpuInputs {
    /// Idle control levels and a default undriven data bus value of `0xff`.
    fn default() -> Self {
        Self {
            data: 0xff,
            wait: false,
            irq: false,
            nmi: false,
        }
    }
}

/// CPU outputs visible to the machine between clock edges.
///
/// A true control signal means the corresponding active-low pin is asserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuOutputs {
    /// All 16 address lines, including during I/O cycles.
    pub address: u16,
    /// CPU data output, valid for a bus write while `write` is asserted.
    pub data: u8,
    /// Opcode-fetch or interrupt-acknowledge machine cycle (`/M1`).
    pub m1: bool,
    /// Memory request (`/MREQ`), including refresh.
    pub mreq: bool,
    /// I/O request (`/IORQ`). Together with `m1`, it acknowledges an interrupt.
    pub iorq: bool,
    /// Read strobe (`/RD`).
    pub read: bool,
    /// Write strobe (`/WR`).
    pub write: bool,
    /// Refresh address is on the bus (`/RFSH`).
    pub refresh: bool,
    /// CPU is halted and continues issuing refresh cycles (`/HALT`).
    pub halt: bool,
}

/// Z80A CPU state and its connection to the machine's clock and bus.
#[derive(Default)]
pub struct Z80a {
    core: Z80,
}

impl Z80a {
    /// Create a CPU ready for its first clock edge after reset.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the CPU to its post-reset state, ready to fetch at address zero.
    ///
    /// Call this after the machine has accounted for the reset pulse.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Read the current bus outputs without advancing the clock.
    #[must_use]
    pub fn outputs(&self) -> CpuOutputs {
        CpuOutputs {
            address: self.core.addr,
            data: self.core.data,
            m1: self.core.m1,
            mreq: self.core.mreq,
            iorq: self.core.iorq,
            read: self.core.rd,
            write: self.core.wr,
            refresh: self.core.rfsh,
            halt: self.core.halt,
        }
    }

    /// Drive the input levels, clock the CPU once, and return its new outputs.
    ///
    /// The machine uses the previous outputs to drive read data and any
    /// backpressure for this edge. Held strobes span several edges, so each
    /// peripheral must use its strobe transitions to apply side effects once.
    pub fn tick(&mut self, inputs: CpuInputs) -> CpuOutputs {
        self.core.data_in = inputs.data;
        self.core.wait = inputs.wait;
        self.core.irq = inputs.irq;
        self.core.nmi = inputs.nmi;

        let prefix = self.core.walker.prefix;
        self.core.tick();
        let next_prefix = self.core.walker.prefix;
        if prefix != next_prefix
            && matches!(
                next_prefix,
                Prefix::DD | Prefix::FD | Prefix::InjectedDD | Prefix::InjectedFD
            )
        {
            // In 0.9.4 the preceding instruction's flag latch survives DD/FD.
            // On a Zilog NMOS Z80 the prefix clears it, so SCF/CCF take F3/F5
            // from A | F. Clear both fields for the IM 0 injected path too.
            self.core.regs.q = 0;
            self.core.regs.prev_q = 0;
        }
        self.outputs()
    }
}
