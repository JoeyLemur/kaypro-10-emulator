//! WD1002-HDO task file and sector buffer for the Kaypro 10 81-180.

mod disk;
mod ecc;

pub use disk::{IMAGE_BYTES, WinchesterDisk};

use disk::{CYLINDERS, SECTOR_BYTES, SectorAddress, SectorSize};
use ecc::ECC_BYTES;

const EDGES_PER_MS: u64 = 8_000;
const DIAGNOSTIC_EDGES: u64 = 1_000 * EDGES_PER_MS;
const SECTOR_EDGES: u64 = EDGES_PER_MS;
const REVOLUTION_EDGES: u64 = 8_000_000 / 60;
const LONG_SECTOR_BYTES: usize = SECTOR_BYTES + ECC_BYTES;

const STATUS_BUSY: u8 = 0x80;
const STATUS_READY: u8 = 0x40;
const STATUS_SEEK_COMPLETE: u8 = 0x10;
const STATUS_DRQ: u8 = 0x08;
const STATUS_CORRECTED: u8 = 0x04;
const STATUS_ERROR: u8 = 0x01;

const ERROR_BAD_BLOCK: u8 = 0x80;
const ERROR_UNCORRECTABLE: u8 = 0x40;
const ERROR_ID_NOT_FOUND: u8 = 0x10;
const ERROR_ABORTED: u8 = 0x04;

/// The WD1010 task registers. Drive select and sector size occupy SDH bits 6–3.
#[derive(Default)]
struct TaskFile {
    precomp: u8,
    count: u8,
    sector: u8,
    cylinder: u16,
    sdh: u8,
}

impl TaskFile {
    fn select(&self) -> u8 {
        (self.sdh >> 3) & 3
    }

    fn head(&self) -> u8 {
        self.sdh & 7
    }

    fn sector_size(&self) -> Result<SectorSize, u8> {
        match self.sdh & 0x60 {
            0x00 => Ok(SectorSize::Narrow),
            0x20 => Ok(SectorSize::Wide),
            _ => Err(ERROR_ID_NOT_FOUND),
        }
    }

    fn ecc_enabled(&self) -> bool {
        self.sdh & 0x80 != 0
    }
}

#[derive(Clone, Copy)]
struct ReadMode {
    multiple: bool,
    interrupt_after_drain: bool,
    long: bool,
}

#[derive(Clone, Copy)]
enum Output {
    Sector { multiple: bool, long: bool },
    Format,
}

/// Actions executed after the command's BUSY interval.
#[derive(Clone, Copy)]
enum Operation {
    Diagnose,
    Position { cylinder: u16 },
    Read(ReadMode),
    Write(Output),
    Reject(u8),
}

#[derive(Clone, Copy)]
enum Phase {
    Reset,
    Idle,
    Busy {
        until: u64,
        operation: Operation,
    },
    Drain {
        mode: ReadMode,
        cursor: usize,
        length: usize,
    },
    Fill {
        output: Output,
        cursor: usize,
        length: usize,
    },
}

/// Winchester controller with the buffered host interface of the WD1002-HDO.
///
/// The controller exposes DRQ in status and tracks its INTRQ output. The
/// Kaypro adapter leaves these pins disconnected from the Z80.
pub struct Wd1002 {
    disk: Option<WinchesterDisk>,
    task: TaskFile,
    phase: Phase,
    buffer: [u8; LONG_SECTOR_BYTES],
    cylinder: u16,
    step_edges: u64,
    error: u8,
    diagnostic_passed: bool,
    corrected: bool,
    intrq: bool,
}

impl Wd1002 {
    pub(crate) fn new() -> Self {
        Self {
            disk: None,
            task: TaskFile::default(),
            phase: Phase::Reset,
            buffer: [0; LONG_SECTOR_BYTES],
            cylinder: 0,
            step_edges: Self::step_rate(0),
            error: 0,
            diagnostic_passed: false,
            corrected: false,
            intrq: false,
        }
    }

    /// Drive the adapter's inverted reset input from the board's system latch.
    pub(crate) fn set_reset(&mut self, asserted: bool, now: u64) {
        if asserted {
            self.phase = Phase::Reset;
            self.task = TaskFile::default();
            self.step_edges = Self::step_rate(0);
            self.error = 0;
            self.diagnostic_passed = false;
            self.corrected = false;
            self.intrq = false;
        } else if matches!(self.phase, Phase::Reset) {
            self.schedule(now, DIAGNOSTIC_EDGES, Operation::Diagnose);
        }
    }

    /// Install a fixed drive image, aborting any transaction against the old media.
    pub(crate) fn insert_disk(&mut self, disk: WinchesterDisk) -> Option<WinchesterDisk> {
        match self.phase {
            Phase::Reset
            | Phase::Idle
            | Phase::Busy {
                operation: Operation::Diagnose,
                ..
            } => {}
            _ => self.complete(ERROR_ABORTED),
        }
        self.cylinder = 0;
        self.disk.replace(disk)
    }

    /// Inspect the mounted disk, including guest writes.
    #[must_use]
    pub fn disk(&self) -> Option<&WinchesterDisk> {
        self.disk.as_ref()
    }

    pub(crate) fn disk_mut(&mut self) -> Option<&mut WinchesterDisk> {
        self.disk.as_mut()
    }

    /// Acknowledge a host save without disturbing a guest disk command.
    pub(crate) fn mark_disk_saved(&mut self) {
        if let Some(disk) = &mut self.disk {
            disk.mark_saved();
        }
    }

    /// Inspect the controller's INTRQ output without acknowledging it.
    #[must_use]
    pub fn intrq(&self) -> bool {
        self.intrq
    }

    /// Inspect the controller status without a CPU status strobe.
    #[must_use]
    pub fn status(&self) -> u8 {
        if matches!(self.phase, Phase::Busy { .. } | Phase::Reset) {
            // The task file is unavailable while the buffer manager owns it.
            return STATUS_BUSY;
        }
        let drive = if self.ready() {
            STATUS_READY | STATUS_SEEK_COMPLETE
        } else {
            0
        };
        let drq = matches!(self.phase, Phase::Fill { .. } | Phase::Drain { .. });
        drive
            | (u8::from(drq) * STATUS_DRQ)
            | (u8::from(self.corrected) * STATUS_CORRECTED)
            | (u8::from(self.error != 0) * STATUS_ERROR)
    }

    fn ready(&self) -> bool {
        // The stock unit is on the select encoded as 01 in SDH. V1.9E
        // selects it with $A8–$AB and deselects it with $A0 when parking.
        self.task.select() == 1 && self.disk.is_some()
    }

    /// Clock a due command from the board's running CPU-edge counter.
    pub(crate) fn tick(&mut self, now: u64) {
        let Phase::Busy { until, operation } = self.phase else {
            return;
        };
        if now < until {
            return;
        }
        // The implied seek precedes the ID search, including searches that fail.
        if matches!(operation, Operation::Read(_) | Operation::Write(_))
            && self.task.cylinder < CYLINDERS
        {
            self.cylinder = self.task.cylinder;
        }
        match operation {
            Operation::Diagnose => {
                // Self-test reports code 1 in the error register with ERR clear.
                self.diagnostic_passed = true;
                self.complete(0);
            }
            Operation::Position { cylinder } => {
                self.cylinder = cylinder;
                self.complete(0);
            }
            Operation::Read(mode) => self.load_read_buffer(mode),
            Operation::Write(output) => self.commit_write(now, output),
            Operation::Reject(error) => self.complete(error),
        }
    }

    /// Sample a selected register once per CPU read strobe.
    pub(crate) fn read_register(&mut self, address: u16, now: u64) -> u8 {
        if address & 7 == 7 {
            self.intrq = false;
            return self.status();
        }
        if matches!(self.phase, Phase::Reset | Phase::Busy { .. }) {
            return 0xff;
        }
        match address & 7 {
            0 => self.read_data(now),
            1 if self.diagnostic_passed => 1,
            1 => self.error,
            2 => self.task.count,
            3 => self.task.sector,
            4 => self.task.cylinder as u8,
            5 => (self.task.cylinder >> 8) as u8,
            6 => self.task.sdh,
            _ => unreachable!("status has already been handled"),
        }
    }

    /// Latch each CPU write once. Only data writes are meaningful while filling.
    pub(crate) fn write_register(&mut self, address: u16, data: u8, now: u64) {
        if address & 7 == 0 {
            self.write_data(now, data);
            return;
        }
        if !matches!(
            self.phase,
            Phase::Idle
                | Phase::Drain {
                    mode: ReadMode {
                        multiple: false,
                        ..
                    },
                    ..
                }
        ) {
            return;
        }
        match address & 7 {
            1 => self.task.precomp = data,
            2 => self.task.count = data,
            3 => self.task.sector = data,
            4 => self.task.cylinder = (self.task.cylinder & 0x300) | u16::from(data),
            5 => self.task.cylinder = (self.task.cylinder & 0xff) | (u16::from(data & 3) << 8),
            6 => self.task.sdh = data,
            7 => self.start_command(now, data),
            _ => unreachable!("the data port has already been handled"),
        }
    }

    /// Dispatch commands after host task-file setup.
    fn start_command(&mut self, now: u64, command: u8) {
        self.intrq = false;
        self.error = 0;
        self.diagnostic_passed = false;
        self.corrected = false;
        if command == 0x90 {
            self.schedule(now, DIAGNOSTIC_EDGES, Operation::Diagnose);
            return;
        }
        if command & 0xf0 == 0x10 {
            self.task.cylinder = 0;
        }
        if !self.ready() {
            self.reject(now, ERROR_ABORTED);
            return;
        }
        match command {
            0x10..=0x1f | 0x70..=0x7f => {
                self.step_edges = Self::step_rate(command & 0x0f);
                let cylinder = self.task.cylinder;
                if cylinder < CYLINDERS {
                    self.schedule(
                        now,
                        self.seek_edges() + SECTOR_EDGES,
                        Operation::Position { cylinder },
                    );
                } else {
                    self.reject(now, ERROR_ID_NOT_FOUND);
                }
            }
            // The WD1002 requires DMA mode for multiple-sector reads.
            // HDLOC also uses the odd encodings of the sector commands.
            0x20..=0x23 | 0x28..=0x2f => self.start_read(
                now,
                ReadMode {
                    multiple: command & 4 != 0,
                    interrupt_after_drain: command & 8 != 0,
                    long: command & 2 != 0,
                },
            ),
            0x30..=0x37 => self.start_write(
                now,
                Output::Sector {
                    multiple: command & 4 != 0,
                    long: command & 2 != 0,
                },
            ),
            0x50 => self.start_write(now, Output::Format),
            _ => self.reject(now, ERROR_ABORTED),
        }
    }

    fn step_rate(code: u8) -> u64 {
        if code == 0 {
            280
        } else {
            u64::from(code) * (EDGES_PER_MS / 2)
        }
    }

    fn seek_edges(&self) -> u64 {
        u64::from(self.cylinder.abs_diff(self.task.cylinder)) * self.step_edges
    }

    fn schedule(&mut self, now: u64, delay: u64, operation: Operation) {
        self.phase = Phase::Busy {
            until: now + delay,
            operation,
        };
    }

    fn reject(&mut self, now: u64, error: u8) {
        self.schedule(now, SECTOR_EDGES, Operation::Reject(error));
    }

    fn complete(&mut self, error: u8) {
        self.phase = Phase::Idle;
        self.error = error;
        self.intrq = true;
    }

    fn track_index(&self) -> Result<usize, u8> {
        WinchesterDisk::track_index(self.task.cylinder, self.task.head()).ok_or(ERROR_ID_NOT_FOUND)
    }

    /// Resolve the task-file CHS and return the error a missing or marked ID raises.
    fn checked_sector(&self, size: SectorSize) -> Result<SectorAddress, u8> {
        let disk = self.disk.as_ref().unwrap();
        let address = disk
            .address(self.track_index()?, self.task.sector, size)
            .ok_or(ERROR_ID_NOT_FOUND)?;
        if disk.bad_block(address) {
            Err(ERROR_BAD_BLOCK)
        } else {
            Ok(address)
        }
    }

    fn start_read(&mut self, now: u64, mode: ReadMode) {
        if mode.long && !self.task.ecc_enabled() {
            self.reject(now, ERROR_ABORTED);
        } else {
            self.schedule(now, self.seek_edges() + SECTOR_EDGES, Operation::Read(mode));
        }
    }

    /// A successful read releases BUSY and holds DRQ until the sector is drained.
    fn load_read_buffer(&mut self, mut mode: ReadMode) {
        let result = self
            .task
            .sector_size()
            .and_then(|size| Ok((size, self.checked_sector(size)?)));
        match result {
            Ok((size, address)) => {
                let disk = self.disk.as_ref().unwrap();
                let (payload, extra) = self.buffer.split_at_mut(size.bytes());
                payload.copy_from_slice(disk.sector(address));
                let recorded = disk.explicit_ecc(address);
                if mode.long {
                    extra[..ECC_BYTES]
                        .copy_from_slice(&recorded.unwrap_or_else(|| ecc::check_bytes(payload)));
                } else if let Some(recorded) = recorded {
                    let syndrome = u32::from_be_bytes(recorded)
                        ^ u32::from_be_bytes(ecc::check_bytes(payload));
                    if syndrome != 0 {
                        if self.task.ecc_enabled() && ecc::correct_burst(payload, syndrome) {
                            self.corrected = true;
                        } else {
                            // Terminate with the uncorrected sector in the buffer.
                            self.error = ERROR_UNCORRECTABLE;
                            mode.multiple = false;
                        }
                    }
                }
                let length = size.bytes() + usize::from(mode.long) * ECC_BYTES;
                self.phase = Phase::Drain {
                    mode,
                    cursor: 0,
                    length,
                };
                self.intrq = !mode.interrupt_after_drain;
            }
            Err(error) => self.complete(error),
        }
    }

    fn read_data(&mut self, now: u64) -> u8 {
        let Phase::Drain {
            mode,
            cursor,
            length,
        } = self.phase
        else {
            return 0xff;
        };
        let data = self.buffer[cursor];
        if cursor + 1 < length {
            self.phase = Phase::Drain {
                mode,
                cursor: cursor + 1,
                length,
            };
        } else if mode.multiple && self.next_sector() {
            self.start_read(now, mode);
        } else {
            self.phase = Phase::Idle;
            self.intrq |= mode.interrupt_after_drain;
        }
        data
    }

    /// Assert DRQ immediately for a write/format and wait for the full buffer.
    fn start_write(&mut self, now: u64, output: Output) {
        let length = self.task.sector_size().and_then(|size| match output {
            Output::Sector { long: true, .. } if !self.task.ecc_enabled() => Err(ERROR_ABORTED),
            Output::Sector { long, .. } => Ok(size.bytes() + usize::from(long) * ECC_BYTES),
            Output::Format if self.task.count == size.sectors() => {
                self.track_index().map(|_| size.bytes())
            }
            Output::Format => Err(ERROR_ABORTED),
        });
        match length {
            Ok(length) => {
                self.phase = Phase::Fill {
                    output,
                    cursor: 0,
                    length,
                }
            }
            Err(error) => self.reject(now, error),
        }
    }

    fn write_data(&mut self, now: u64, data: u8) {
        let Phase::Fill {
            output,
            cursor,
            length,
        } = self.phase
        else {
            return;
        };
        self.buffer[cursor] = data;
        if cursor + 1 == length {
            let media_edges = match output {
                Output::Sector { .. } => SECTOR_EDGES,
                Output::Format => REVOLUTION_EDGES,
            };
            self.schedule(
                now,
                self.seek_edges() + media_edges,
                Operation::Write(output),
            );
        } else {
            self.phase = Phase::Fill {
                output,
                cursor: cursor + 1,
                length,
            };
        }
    }

    fn commit_write(&mut self, now: u64, output: Output) {
        let size = self
            .task
            .sector_size()
            .expect("write accepted for a supported sector size");
        let (payload, check_bytes) = self.buffer.split_at(size.bytes());
        match output {
            Output::Sector { multiple, long } => {
                let address = match self.checked_sector(size) {
                    Ok(address) => address,
                    Err(error) => {
                        self.complete(error);
                        return;
                    }
                };
                let ecc = long.then(|| check_bytes[..ECC_BYTES].try_into().unwrap());
                self.disk
                    .as_mut()
                    .unwrap()
                    .write_sector(address, payload, ecc);
                if multiple && self.next_sector() {
                    self.start_write(now, output);
                } else {
                    self.complete(0);
                }
            }
            Output::Format => {
                let track = self
                    .track_index()
                    .expect("format accepted for a valid track");
                if self
                    .disk
                    .as_mut()
                    .unwrap()
                    .format_track(track, size, payload)
                {
                    self.task.count = 0;
                    self.complete(0);
                } else {
                    self.complete(ERROR_ABORTED);
                }
            }
        }
    }

    /// Multiple-sector commands increment only the sector number and stop at
    /// the first missing ID. Wrapping the 8-bit count implements zero = 256.
    fn next_sector(&mut self) -> bool {
        self.task.count = self.task.count.wrapping_sub(1);
        self.task.sector = self.task.sector.wrapping_add(1);
        self.task.count != 0
    }
}

#[cfg(test)]
mod tests;
