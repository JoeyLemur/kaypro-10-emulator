//! WD1793 floppy controller on the Kaypro 10 81-180 board.

mod disk;
mod imd;
mod td0;

pub use disk::{FloppyDisk, IMAGE_BYTES};

use disk::{Encoding, REVOLUTION, SectorData, TrackFormat};

const INDEX_CLOCKS: u64 = 2_000;
const SETTLE_CLOCKS: u64 = 30_000;
const STEP_CLOCKS: [u64; 4] = [6_000, 12_000, 20_000, 30_000];

const LOST_DATA: u8 = 0x04;
const CRC_ERROR: u8 = 0x08;
const RECORD_NOT_FOUND: u8 = 0x10; // Seek error for Type I.
const DELETED_OR_WRITE_FAULT: u8 = 0x20;
const WRITE_PROTECT: u8 = 0x40;

/// Type I positioning, independent of the mounted image.
#[derive(Clone, Copy)]
enum Motion {
    Restore { pulses: u8 },
    Seek { target: u8 },
    Step,
}

/// An operation waiting for head settling or a mark on the rotating disk.
#[derive(Clone, Copy)]
enum Search {
    Verify,
    Sector { write: bool },
    Address,
    Track { write: bool },
}

/// Disk location captured at the beginning of a write.
#[derive(Clone, Copy)]
struct Location {
    cylinder: u8,
    head: u8,
    ordinal: usize,
}

/// Continuation after the last byte of a read stream.
enum ReadEnd {
    Command,
    Sector { deleted: bool, bad_crc: bool },
}

enum State {
    Idle,
    Position(Motion),
    PositionDone,
    Settle(Search),
    Search {
        operation: Search,
        indexes: u8,
    },
    Read {
        bytes: Vec<u8>,
        cursor: usize,
        end: ReadEnd,
    },
    MissingDataMark,
    ReadSectorCrc {
        deleted: bool,
        bad_crc: bool,
    },
    WriteSector {
        location: Location,
        length: usize,
        bytes: Vec<u8>,
    },
    WritePreamble {
        location: Location,
        length: usize,
    },
    WriteTrack {
        location: Location,
        track: TrackFormat,
    },
}

/// A clocked WD1793 with the signal connections and drive geometry of the 81-180.
///
/// The board clocks this controller at 1 MHz. DRQ and INTRQ are active-high outputs.
/// The board combines their levels with the CPU's HALT output.
pub struct Wd1793 {
    disk: Option<FloppyDisk>,
    time: u64,
    phase: u64,
    cylinder: u8,
    latch: u8,
    command: u8,
    track: u8,
    sector: u8,
    data: u8,
    type_one: bool,
    errors: u8,
    direction_in: bool,
    head_loaded: bool,
    head_idle_indexes: u8,
    drq: bool,
    intrq: bool,
    force_immediate: bool,
    force_index: bool,
    next: u64,
    state: State,
}

impl Wd1793 {
    /// Create a controller held in reset, with no disk mounted.
    pub(crate) fn new() -> Self {
        Self {
            disk: None,
            time: 0,
            phase: 0,
            cylinder: 0,
            latch: 0xff,
            command: 3,
            track: 0,
            sector: 1,
            data: 0,
            type_one: true,
            errors: 0,
            direction_in: false,
            head_loaded: false,
            head_idle_indexes: 0,
            drq: false,
            intrq: false,
            force_immediate: false,
            force_index: false,
            next: 0,
            state: State::Idle,
        }
    }

    /// Assert master reset while preserving the mounted disk and head position.
    pub(crate) fn reset(&mut self) {
        let disk = self.disk.take();
        let cylinder = self.cylinder;
        *self = Self::new();
        self.disk = disk;
        self.cylinder = cylinder;
    }

    /// Master reset release starts Restore at the slowest stepping rate.
    pub(crate) fn release_reset(&mut self) {
        self.start_command(3);
    }

    /// Mount a disk and return the previously mounted disk, if any.
    pub(crate) fn insert_disk(&mut self, disk: FloppyDisk) -> Option<FloppyDisk> {
        self.replace_disk(Some(disk))
    }

    /// Eject a disk and return its current contents.
    pub(crate) fn eject_disk(&mut self) -> Option<FloppyDisk> {
        self.replace_disk(None)
    }

    /// End any command using the outgoing disk before exchanging media.
    fn replace_disk(&mut self, disk: Option<FloppyDisk>) -> Option<FloppyDisk> {
        if self.disk.is_some()
            && (self.streaming() || matches!(self.state, State::Search { .. } | State::Settle(_)))
        {
            self.fail(RECORD_NOT_FOUND);
        }
        std::mem::replace(&mut self.disk, disk)
    }

    /// Borrow the mounted image without acknowledging any controller signal.
    #[must_use]
    pub fn disk(&self) -> Option<&FloppyDisk> {
        self.disk.as_ref()
    }

    pub(crate) fn disk_mut(&mut self) -> Option<&mut FloppyDisk> {
        self.disk.as_mut()
    }

    /// Acknowledge a host save without interrupting a floppy command.
    pub(crate) fn mark_disk_saved(&mut self) {
        if let Some(disk) = &mut self.disk {
            disk.mark_saved();
        }
    }

    /// Return the current DRQ output.
    #[must_use]
    pub fn drq(&self) -> bool {
        self.drq
    }

    /// Return the current INTRQ output.
    #[must_use]
    pub fn intrq(&self) -> bool {
        self.intrq || self.force_immediate
    }

    /// Inspect the status register without acknowledging INTRQ.
    #[must_use]
    pub fn status(&self) -> u8 {
        // U74 READY is tied high. Index and track-zero still come from J8.
        let busy = u8::from(!matches!(self.state, State::Idle));
        if self.type_one {
            (u8::from(self.protected()) << 6)
                | (u8::from(self.head_loaded) << 5)
                | (u8::from(self.at_track_zero()) << 2)
                | (u8::from(self.rotating() && self.phase < INDEX_CLOCKS) << 1)
                | self.errors
                | busy
        } else {
            self.errors | (u8::from(self.drq) << 1) | busy
        }
    }

    /// Drive the controller and drive lines from board system latch U11.
    pub(crate) fn set_latch(&mut self, data: u8) {
        if (self.latch ^ data) & 0x35 != 0 && self.streaming() {
            self.finish();
        }
        self.latch = data;
    }

    /// Sample one selected register. Status reads clear ordinary INTRQ.
    pub(crate) fn read_register(&mut self, address: u16) -> u8 {
        match address & 3 {
            0 => {
                self.intrq = false;
                self.status()
            }
            1 => self.track,
            2 => self.sector,
            _ => {
                if matches!(self.state, State::Read { .. }) {
                    self.drq = false;
                }
                self.data
            }
        }
    }

    /// Latch one selected register on the trailing edge of the write strobe.
    pub(crate) fn write_register(&mut self, address: u16, value: u8) {
        match address & 3 {
            0 => self.start_command(value),
            1 => self.track = value,
            2 => self.sector = value,
            _ => {
                self.data = value;
                if !matches!(self.state, State::Read { .. }) {
                    self.drq = false;
                }
            }
        }
    }

    /// Advance the 1 MHz controller clock and the motor's rotation.
    pub(crate) fn tick(&mut self) {
        self.time += 1;
        if self.motor_on() {
            self.phase += 1;
            if self.phase == REVOLUTION {
                self.phase = 0;
                if self.rotating() {
                    if self.force_index {
                        self.intrq = true;
                    }
                    // The controller releases the head after 15 idle indexes.
                    if matches!(self.state, State::Idle) {
                        self.head_idle_indexes = self.head_idle_indexes.saturating_add(1);
                        if self.head_idle_indexes == 15 {
                            self.head_loaded = false;
                        }
                    }
                }
            }
        } else {
            self.phase = 0;
        }

        if let State::Search { operation, indexes } = self.state {
            self.search(operation, indexes);
        } else if self.time >= self.next && !matches!(self.state, State::Idle) {
            self.advance();
        }
    }

    fn selected(&self) -> bool {
        self.latch & 1 == 0
    }

    fn motor_on(&self) -> bool {
        self.latch & 0x10 != 0
    }

    fn rotating(&self) -> bool {
        self.selected() && self.motor_on() && self.disk.is_some()
    }

    fn encoding(&self) -> Encoding {
        if self.latch & 0x20 == 0 {
            Encoding::Mfm
        } else {
            Encoding::Fm
        }
    }

    fn head(&self) -> u8 {
        u8::from(self.latch & 4 == 0)
    }

    fn at_track_zero(&self) -> bool {
        self.selected() && self.cylinder == 0
    }

    fn protected(&self) -> bool {
        self.selected() && self.disk.as_ref().is_some_and(FloppyDisk::write_protected)
    }

    fn streaming(&self) -> bool {
        matches!(
            self.state,
            State::Read { .. }
                | State::MissingDataMark
                | State::ReadSectorCrc { .. }
                | State::WritePreamble { .. }
                | State::WriteSector { .. }
                | State::WriteTrack { .. }
        )
    }

    /// Determine status class and dispatch the four WD command types.
    fn start_command(&mut self, command: u8) {
        let busy = !matches!(self.state, State::Idle);
        if command & 0xf0 == 0xd0 {
            self.force_interrupt(command, busy);
            return;
        }
        if busy {
            return;
        }
        self.command = command;
        self.intrq = false;
        self.force_index = false;
        self.drq = false;
        self.errors = 0;
        self.head_idle_indexes = 0;
        self.type_one = command & 0x80 == 0;
        if self.type_one {
            self.head_loaded = command & 8 != 0;
            let motion = match command >> 4 {
                0 => Motion::Restore { pulses: 0 },
                1 => {
                    self.direction_in = self.track < self.data;
                    Motion::Seek { target: self.data }
                }
                2 | 3 => Motion::Step,
                4 | 5 => {
                    self.direction_in = true;
                    Motion::Step
                }
                _ => {
                    self.direction_in = false;
                    Motion::Step
                }
            };
            self.schedule(State::Position(motion), 1);
        } else {
            self.head_loaded = true;
            let operation = match command >> 4 {
                8 | 9 => Search::Sector { write: false },
                10 | 11 => Search::Sector { write: true },
                12 => Search::Address,
                14 => Search::Track { write: false },
                _ => Search::Track { write: true },
            };
            if matches!(operation, Search::Track { write: true }) && !self.protected() {
                self.drq = true;
            }
            if command & 4 != 0 {
                self.schedule(State::Settle(operation), SETTLE_CLOCKS);
            } else {
                // BUSY becomes visible immediately. Evaluate live drive signals
                // on the controller clock, including the write-protect input.
                self.schedule(State::Settle(operation), 1);
            }
        }
    }

    /// Abort the current command and arm the selected Type IV conditions.
    fn force_interrupt(&mut self, command: u8, busy: bool) {
        self.intrq = false;
        if command & 0x0f == 0 {
            self.force_immediate = false;
        } else if command & 8 != 0 {
            self.force_immediate = true;
        }
        self.force_index = command & 4 != 0;
        self.drq = false;
        self.state = State::Idle;
        if !busy {
            self.type_one = true;
            self.errors = 0;
        }
    }

    fn schedule(&mut self, state: State, delay: u64) {
        self.state = state;
        self.next = self.time + delay;
    }

    fn fail(&mut self, status_bit: u8) {
        self.errors |= status_bit;
        self.finish();
    }

    fn finish(&mut self) {
        self.state = State::Idle;
        self.drq = false;
        self.intrq = true;
    }

    /// Issue a step at the selected rate. The track register and the drive
    /// head are separate so a Step without update can leave them mismatched.
    fn position(&mut self, motion: Motion) {
        let delay = STEP_CLOCKS[usize::from(self.command & 3)];
        match motion {
            Motion::Restore { pulses } => {
                self.direction_in = false;
                if self.at_track_zero() {
                    self.track = 0;
                    self.position_done();
                } else if pulses == u8::MAX {
                    self.fail(RECORD_NOT_FOUND);
                } else {
                    self.step_drive();
                    self.schedule(
                        State::Position(Motion::Restore { pulses: pulses + 1 }),
                        delay,
                    );
                }
            }
            Motion::Seek { target } => {
                if !self.direction_in && self.at_track_zero() && self.track != target {
                    self.track = 0;
                    self.position_done();
                } else if self.track == target {
                    self.position_done();
                } else {
                    self.step_drive();
                    self.update_track();
                    self.schedule(State::Position(motion), delay);
                }
            }
            Motion::Step => {
                self.step_drive();
                if self.command & 0x10 != 0 {
                    self.update_track();
                }
                self.schedule(State::PositionDone, delay);
            }
        }
    }

    fn step_drive(&mut self) {
        if self.selected() {
            self.cylinder = if self.direction_in {
                self.cylinder.saturating_add(1)
            } else {
                self.cylinder.saturating_sub(1)
            };
        }
    }

    fn update_track(&mut self) {
        self.track = if self.direction_in {
            self.track.wrapping_add(1)
        } else if self.at_track_zero() {
            0
        } else {
            self.track.wrapping_sub(1)
        };
    }

    fn position_done(&mut self) {
        if self.command & 4 != 0 {
            self.head_loaded = true;
            self.schedule(State::Settle(Search::Verify), SETTLE_CLOCKS);
        } else {
            self.finish();
        }
    }

    /// Move out of head settling or advance a due byte/step event.
    fn advance(&mut self) {
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Position(motion) => self.position(motion),
            State::PositionDone => self.position_done(),
            State::Settle(operation) => {
                if matches!(
                    operation,
                    Search::Sector { write: true } | Search::Track { write: true }
                ) && self.protected()
                {
                    self.fail(WRITE_PROTECT);
                } else {
                    // Inspect this clock too, since settling can end on an index.
                    self.search(operation, 0);
                }
            }
            State::Read { bytes, cursor, end } => self.read_byte(bytes, cursor, end),
            State::MissingDataMark => self.fail(RECORD_NOT_FOUND),
            State::ReadSectorCrc { deleted, bad_crc } => {
                self.errors &= !DELETED_OR_WRITE_FAULT;
                if deleted {
                    self.errors |= DELETED_OR_WRITE_FAULT;
                }
                if bad_crc {
                    self.fail(CRC_ERROR);
                } else {
                    self.end_sector(false);
                }
            }
            State::WritePreamble { location, length } => {
                if self.drq {
                    self.fail(LOST_DATA);
                } else {
                    let encoding = self.encoding();
                    let preamble =
                        encoding.data_start() - encoding.id_end() - encoding.pre_write_gap();
                    self.schedule(
                        State::WriteSector {
                            location,
                            length,
                            bytes: Vec::with_capacity(length),
                        },
                        preamble as u64 * encoding.byte_clocks(),
                    );
                }
            }
            State::WriteSector {
                location,
                length,
                bytes,
            } => {
                self.write_sector_byte(location, length, bytes);
            }
            State::WriteTrack { location, track } => self.write_track_byte(location, track),
            State::Idle | State::Search { .. } => unreachable!("only timed states advance"),
        }
    }

    /// Look for a matching ID, data field, or index at the current byte phase.
    fn search(&mut self, operation: Search, mut indexes: u8) {
        if self.rotating() {
            if self.phase == 0 {
                if let Search::Track { write } = operation {
                    self.start_track(write);
                    return;
                }
                indexes += 1;
                let limit = if matches!(operation, Search::Verify) {
                    5
                } else {
                    4
                };
                if indexes == limit {
                    self.fail(RECORD_NOT_FOUND);
                    return;
                }
            }
            let encoding = self.encoding();
            let byte_clocks = encoding.byte_clocks();
            if self.phase.is_multiple_of(byte_clocks) {
                let offset = match operation {
                    Search::Address => encoding.id_end() - 5, // First ID byte out of the shifter.
                    _ => encoding.id_end(),
                };
                let byte = (self.phase / byte_clocks) as usize;
                if let Some(id_start) = byte.checked_sub(offset)
                    && let Some(track) = self
                        .disk
                        .as_ref()
                        .unwrap()
                        .track(self.cylinder, self.head())
                    && track.encoding == encoding
                    && let Some(ordinal) = track.sector_starting_at(id_start)
                    && self.found_field(operation, ordinal)
                {
                    return;
                }
            }
        }
        self.state = State::Search { operation, indexes };
    }

    /// Respond to the next matching field of the generated track layout.
    fn found_field(&mut self, operation: Search, ordinal: usize) -> bool {
        let cylinder = self.cylinder;
        let head = self.head();
        let disk = self.disk.as_ref().unwrap();
        let track = disk.track(cylinder, head).unwrap();
        let sector = track.sector(ordinal);
        match operation {
            Search::Verify if sector.id.cylinder == self.track => self.finish(),
            Search::Address => {
                self.sector = sector.id.cylinder;
                self.read_byte(
                    sector.id.field(track.encoding).to_vec(),
                    0,
                    ReadEnd::Command,
                );
            }
            Search::Sector { write }
                if sector.id.cylinder == self.track
                    && self.sector == sector.id.number
                    && (self.command & 2 == 0 || (self.command >> 3) & 1 == sector.id.head) =>
            {
                if write {
                    if self.protected() {
                        self.fail(WRITE_PROTECT);
                    } else {
                        self.drq = true;
                        self.schedule(
                            State::WritePreamble {
                                location: Location {
                                    cylinder,
                                    head,
                                    ordinal,
                                },
                                length: sector.id.len(),
                            },
                            track.encoding.pre_write_gap() as u64 * track.encoding.byte_clocks(),
                        );
                    }
                } else if let SectorData::Available { deleted, bad_crc } = sector.data {
                    // The ID has matched. Wait for the data mark and the first byte
                    // to pass the shifter before publishing the payload.
                    let encoding = track.encoding;
                    let delay = (encoding.data_start() + 1 - encoding.id_end()) as u64;
                    self.schedule(
                        State::Read {
                            bytes: disk.payload(sector).to_vec(),
                            cursor: 0,
                            end: ReadEnd::Sector { deleted, bad_crc },
                        },
                        delay * encoding.byte_clocks(),
                    );
                } else {
                    // An ID without a DAM fails on this record, not at the index limit.
                    let encoding = track.encoding;
                    self.schedule(
                        State::MissingDataMark,
                        encoding.data_mark_window() * encoding.byte_clocks(),
                    );
                }
            }
            _ => return false,
        }
        true
    }

    /// Start Read Track or Write Track on the leading edge of index.
    fn start_track(&mut self, write: bool) {
        let disk = self.disk.as_ref().unwrap();
        if !write {
            if let Some(track) = disk.track(self.cylinder, self.head())
                && track.encoding == self.encoding()
            {
                self.read_byte(disk.read_track(track), 0, ReadEnd::Command);
            } else {
                self.finish();
            }
        } else if self.protected() {
            self.fail(WRITE_PROTECT);
        } else if self.encoding() != Encoding::Mfm || !disk.can_format(self.cylinder, self.head()) {
            self.fail(DELETED_OR_WRITE_FAULT);
        } else if self.drq {
            self.fail(LOST_DATA);
        } else {
            let location = Location {
                cylinder: self.cylinder,
                head: self.head(),
                ordinal: 0,
            };
            self.write_track_byte(location, TrackFormat::new());
        }
    }

    /// Publish a new byte or complete a read. An outstanding DRQ at this
    /// deadline means the CPU missed the previous byte.
    fn read_byte(&mut self, bytes: Vec<u8>, cursor: usize, end: ReadEnd) {
        if self.drq {
            self.errors |= LOST_DATA;
        }
        if let Some(&data) = bytes.get(cursor) {
            self.data = data;
            self.drq = true;
            self.schedule(
                State::Read {
                    bytes,
                    cursor: cursor + 1,
                    end,
                },
                self.encoding().byte_clocks(),
            );
        } else {
            self.drq = false;
            match end {
                ReadEnd::Command => self.finish(),
                ReadEnd::Sector { deleted, bad_crc } => {
                    // One CRC byte already elapsed at the last data deadline.
                    self.schedule(
                        State::ReadSectorCrc { deleted, bad_crc },
                        self.encoding().byte_clocks(),
                    );
                }
            }
        }
    }

    fn write_sector_byte(&mut self, location: Location, length: usize, mut bytes: Vec<u8>) {
        if bytes.len() == length {
            self.disk.as_mut().unwrap().write_sector(
                location.cylinder,
                location.head,
                location.ordinal,
                &bytes,
                self.command & 1 != 0,
            );
            self.end_sector(true);
        } else {
            bytes.push(self.consume_write_data());
            self.drq = bytes.len() < length;
            let delay = if self.drq { 1 } else { 3 } * self.encoding().byte_clocks();
            self.schedule(
                State::WriteSector {
                    location,
                    length,
                    bytes,
                },
                delay,
            );
        }
    }

    fn write_track_byte(&mut self, location: Location, mut track: TrackFormat) {
        if track.complete() {
            if self
                .disk
                .as_mut()
                .unwrap()
                .write_track(location.cylinder, location.head, &track)
            {
                self.finish();
            } else {
                self.fail(DELETED_OR_WRITE_FAULT);
            }
        } else {
            let clocks = track.push(self.consume_write_data()) * Encoding::Mfm.byte_clocks();
            self.drq = !track.complete();
            self.schedule(State::WriteTrack { location, track }, clocks);
        }
    }

    fn consume_write_data(&mut self) -> u8 {
        if self.drq {
            self.errors |= LOST_DATA;
            0
        } else {
            self.data
        }
    }

    /// A multiple-record command advances the sector register after each record.
    fn end_sector(&mut self, write: bool) {
        if self.command & 0x10 != 0 {
            self.sector = self.sector.wrapping_add(1);
            self.schedule(State::Settle(Search::Sector { write }), 1);
        } else {
            self.finish();
        }
    }
}

#[cfg(test)]
mod tests;
