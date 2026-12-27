//! SY6545A-1 raster and transparent video memory on the Kaypro 10 81-180.

use crate::rom::ROM_SIZE;

/// Bytes in each 6116 video RAM plane.
pub const VIDEO_PLANE_SIZE: usize = 2048;

const ADDRESS_MASK: u16 = 0x3fff;
const READY: u8 = 0x80;
const VERTICAL_BLANK: u8 = 0x20;

/// Programmed non-interlaced display geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoTiming {
    /// Displayed characters per scan line.
    pub columns: u16,
    /// Displayed character rows per frame.
    pub rows: u16,
    /// Raster lines per character row.
    pub character_height: u16,
    /// CCLK periods per line, including horizontal blanking.
    pub line_clocks: u16,
    /// Raster lines per frame, including the vertical total adjustment.
    pub frame_lines: u16,
}

/// Digital video output for the current character clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RasterSample {
    /// Character-clock position within the scan line.
    pub column: u16,
    /// Raster line within the frame.
    pub line: u16,
    /// Bits for the eight dots, with bit 7 at the left and set bits lit.
    pub dots: u8,
    /// Whether the half-intensity attribute is active.
    pub half_intensity: bool,
    /// Display enable, including its programmed skew.
    pub display_enabled: bool,
    /// Active-high horizontal sync at the controller.
    pub hsync: bool,
    /// Active-high vertical sync at the controller.
    pub vsync: bool,
}

/// Request awaiting a transparent update slot during blanking.
#[derive(Clone, Copy)]
enum Update {
    Prefetch,
    Write,
}

/// The controller, video RAM, and character EPROM for the 81-180 video circuit.
pub struct Video {
    registers: [u8; 20],
    index: u8,
    vram: [u8; 2 * VIDEO_PLANE_SIZE],
    character_rom: [u8; ROM_SIZE],
    read_latch: u8,
    write_latch: Option<u8>,
    update: Option<Update>,
    update_ready: bool,
    update_clocks: u8,
    update_delay: u8,
    character_phase: u8,
    column: u16,
    line: u16,
    cursor_frame: u8,
    attribute_fields: u8,
    display_start: u16,
    in_reset: bool,
    ram_writes: [u64; 2],
}

impl Video {
    /// Install the character EPROM and initialize the video board at power-on.
    pub(crate) fn new(character_rom: [u8; ROM_SIZE]) -> Self {
        Self {
            registers: [0; 20],
            index: 0,
            vram: [0; 2 * VIDEO_PLANE_SIZE],
            character_rom,
            read_latch: 0xff,
            write_latch: None,
            update: None,
            update_ready: false,
            update_clocks: 0,
            update_delay: 0,
            character_phase: 0,
            column: 0,
            line: 0,
            cursor_frame: 0,
            attribute_fields: 0,
            display_start: 0,
            in_reset: true,
            ram_writes: [0; 2],
        }
    }

    /// Apply /RES to the controller's scan and transparent-access logic.
    ///
    /// The controller retains programmed registers and the SRAM is separate.
    pub(crate) fn reset(&mut self) {
        self.column = 0;
        self.line = 0;
        self.cursor_frame = 0;
        self.display_start = self.register_pair(12);
        self.write_latch = None;
        self.update = None;
        self.update_ready = false;
        self.update_clocks = 0;
        self.update_delay = 0;
        self.in_reset = true;
    }

    /// Advance the free-running oscillator by one 8 MHz CPU clock edge.
    pub(crate) fn tick(&mut self, in_reset: bool) {
        self.in_reset = in_reset;
        // 18 MHz / 8 = 2.25 MHz, or exactly 9 CCLKs per 32 CPU edges.
        self.character_phase += 9;
        if self.character_phase >= 32 {
            self.character_phase -= 32;
            if !in_reset {
                self.tick_character();
            }
        }
    }

    /// Borrow the raw character-generator EPROM.
    #[must_use]
    pub fn character_rom(&self) -> &[u8; ROM_SIZE] {
        &self.character_rom
    }

    /// Borrow U35, the 2 KiB character plane.
    #[must_use]
    pub fn characters(&self) -> &[u8] {
        &self.vram[..VIDEO_PLANE_SIZE]
    }

    /// Borrow U44, the 2 KiB attribute plane.
    #[must_use]
    pub fn attributes(&self) -> &[u8] {
        &self.vram[VIDEO_PLANE_SIZE..]
    }

    /// Read a visible character cell using the CRTC's active display address.
    ///
    /// This returns the character byte before glyph and attribute rendering.
    #[must_use]
    pub fn display_character(&self, row: u16, column: u16) -> Option<u8> {
        let timing = self.timing();
        (row < timing.rows && column < timing.columns).then(|| {
            let address = usize::from(self.scan_address(row, column));
            self.vram[address & (VIDEO_PLANE_SIZE - 1)]
        })
    }

    /// Return completed SRAM writes since power-on, characters then attributes.
    #[must_use]
    pub fn ram_writes(&self) -> [u64; 2] {
        self.ram_writes
    }

    /// Return the geometry derived from registers R0, R1, R4–R6 and R9.
    #[must_use]
    pub fn timing(&self) -> VideoTiming {
        let character_height = u16::from(self.registers[9]) + 1;
        VideoTiming {
            columns: u16::from(self.registers[1]),
            rows: u16::from(self.registers[6]),
            character_height,
            line_clocks: u16::from(self.registers[0]) + 1,
            frame_lines: (u16::from(self.registers[4]) + 1) * character_height
                + u16::from(self.registers[5]),
        }
    }

    /// Return the eight EPROM dot bits for a character and its raster row.
    #[must_use]
    pub fn glyph_row(&self, character: u8, row: u8) -> u8 {
        // U31 supplies A4–A11, including the graphics set on A11.
        self.character_rom[usize::from(character) * 16 + usize::from(row & 0x0f)]
    }

    /// Sample the digital character raster, including cursor and attributes.
    #[must_use]
    pub fn raster(&self) -> RasterSample {
        if self.in_reset {
            return RasterSample::default();
        }
        let timing = self.timing();
        let row = self.line / timing.character_height;
        let raster = (self.line % timing.character_height) as u8;
        let mode = self.registers[8];
        let display_column = self.column.checked_sub(u16::from(mode & 0x10 != 0));
        let mut sample = RasterSample {
            column: self.column,
            line: self.line,
            hsync: sync_pulse(
                self.column,
                u16::from(self.registers[2]),
                u16::from(self.registers[3] & 0x0f),
                timing.line_clocks,
            ),
            vsync: self.vertical_sync(timing),
            ..RasterSample::default()
        };
        if let Some(column) = display_column.filter(|&c| c < timing.columns && row < timing.rows) {
            (sample.dots, sample.half_intensity) =
                self.displayed_dots(row, raster, column, self.column);
            sample.display_enabled = true;
        }
        sample
    }

    /// Visit the visible raster at the current video state without advancing it.
    ///
    /// The callback receives the scan line, character column, eight dot bits
    /// and half-intensity flag. Positions are relative to the active image.
    pub fn visit_display(&self, mut visit: impl FnMut(u16, u16, u8, bool)) {
        if self.in_reset {
            return;
        }
        let timing = self.timing();
        let skew = u16::from(self.registers[8] & 0x10 != 0);
        let width = timing.columns.min(timing.line_clocks.saturating_sub(skew));
        let height = (timing.rows * timing.character_height).min(timing.frame_lines);
        for line in 0..height {
            let row = line / timing.character_height;
            let raster = (line % timing.character_height) as u8;
            for column in 0..width {
                let (dots, half) = self.displayed_dots(row, raster, column, column + skew);
                visit(line, column, dots, half);
            }
        }
    }

    /// Resolve the character, video attributes and cursor for one visible cell.
    fn displayed_dots(&self, row: u16, raster: u8, column: u16, beam_column: u16) -> (u8, bool) {
        let cell = usize::from(self.scan_address(row, column)) & (VIDEO_PLANE_SIZE - 1);
        let attribute = self.attributes()[cell];
        let mut dots = self.glyph_row(self.characters()[cell], raster);
        if attribute & 0x04 != 0 && self.attribute_fields & 32 != 0 {
            dots = 0;
        }
        // U14 XORs the blink-gated glyph with underline, inverse, and cursor.
        let underline = attribute & 0x08 != 0 && raster & 0x0f == 15;
        let cursor = beam_column
            .checked_sub(u16::from(self.registers[8] & 0x20 != 0))
            .is_some_and(|c| self.scan_address(row, c) == self.register_pair(14))
            && self.cursor_visible(raster);
        if (attribute & 1 != 0) ^ cursor ^ underline {
            dots = !dots;
        }
        (dots, attribute & 0x02 != 0)
    }

    /// Latch the result of a CPU read on the falling edge of the board's phi2.
    pub(crate) fn read_port(&mut self, port: u8) -> u8 {
        if port & 1 == 0 {
            return self.status();
        }
        match self.index {
            14..=17 if port & 2 == 0 => self.registers[usize::from(self.index)],
            31 => {
                if self.update_ready {
                    self.advance_update_address();
                    self.schedule(Update::Prefetch);
                    // AN3 shows two or three CCLKs crossing from MPU read
                    // to the next update. Use the two-clock digital delay.
                    self.update_delay = 2;
                }
                // R31 floats the system bus. A1 enables U46 on the RAM port.
                if port & 2 != 0 { self.read_latch } else { 0xff }
            }
            _ if port & 2 != 0 => self.read_latch,
            _ => 0,
        }
    }

    /// Capture a CPU write once at the falling edge of the board's phi2.
    pub(crate) fn write_port(&mut self, port: u8, data: u8) {
        if port & 2 != 0 {
            // U45 retains the byte and U24 arms the write until RA4 strobes.
            self.write_latch = Some(data);
        }
        if port & 1 == 0 {
            self.index = data & 0x1f;
            if self.index == 31 && self.blanking_updates() {
                self.schedule(Update::Prefetch);
            }
        } else if self.index == 31 {
            if self.blanking_updates() {
                self.schedule(Update::Write);
            }
        } else if let Some(mask) = register_write_mask(self.index) {
            self.registers[usize::from(self.index)] = data & mask;
            if self.index == 8 && !self.blanking_updates() {
                self.update = None;
                self.update_ready = false;
            }
        }
    }

    /// Return ST7 (transparent update ready) and ST5 (vertical blanking).
    fn status(&self) -> u8 {
        let timing = self.timing();
        (u8::from(self.update_ready) * READY)
            | (u8::from(self.line >= timing.rows * timing.character_height) * VERTICAL_BLANK)
    }

    /// Sheet 2B uses transparent blanking updates and the RA4 strobe.
    fn blanking_updates(&self) -> bool {
        self.registers[8] & 0xc8 == 0x48
    }

    /// Start a four-character update slot at the next available blanking time.
    fn schedule(&mut self, update: Update) {
        self.update = Some(update);
        self.update_ready = false;
        self.update_clocks = 0;
        self.update_delay = 0;
    }

    /// Clock the scan counters and service the pending transparent access.
    fn tick_character(&mut self) {
        let timing = self.timing();
        self.column += 1;
        if self.column >= timing.line_clocks {
            let was_syncing = self.vertical_sync(timing);
            self.column = 0;
            self.line += 1;
            if self.line >= timing.frame_lines {
                self.line = 0;
                self.cursor_frame = self.cursor_frame.wrapping_add(1);
                self.display_start = self.register_pair(12);
            }
            // U9 counts vertical-sync pulses independently of the 6545 reset.
            if !was_syncing && self.vertical_sync(timing) {
                self.attribute_fields = self.attribute_fields.wrapping_add(1);
            }
        }

        let Some(update) = self.update else { return };
        if self.update_delay != 0 {
            self.update_delay -= 1;
            return;
        }
        let skew = u16::from(self.registers[8] & 0x10 != 0);
        let horizontal_blank = self.column < skew || self.column >= timing.columns + skew;
        let active_display = !horizontal_blank && self.line < timing.rows * timing.character_height;
        if active_display && self.update_clocks < 2 {
            // An access loses its slot if display resumes before RA4 strobes.
            self.update_clocks = 0;
            return;
        }
        self.update_clocks += 1;
        if self.update_clocks == 2 {
            let address = usize::from(self.register_pair(18)) & (self.vram.len() - 1);
            if let Some(data) = self.write_latch.take() {
                self.vram[address] = data;
                self.ram_writes[address / VIDEO_PLANE_SIZE] += 1;
            } else {
                self.read_latch = self.vram[address];
            }
        } else if self.update_clocks == 4 {
            match update {
                Update::Prefetch => {
                    self.update = None;
                    self.update_ready = true;
                }
                Update::Write => {
                    self.advance_update_address();
                    self.schedule(Update::Prefetch);
                }
            }
        }
    }

    /// Increment the full 14-bit update address. MA11 selects the plane.
    fn advance_update_address(&mut self) {
        let [high, low] = ((self.register_pair(18) + 1) & ADDRESS_MASK).to_be_bytes();
        self.registers[18] = high;
        self.registers[19] = low;
    }

    /// Read one of the controller's 14-bit register pairs.
    fn register_pair(&self, high: usize) -> u16 {
        u16::from_be_bytes([self.registers[high], self.registers[high + 1]])
    }

    /// Compute the display address for binary or row/column scan mode.
    fn scan_address(&self, row: u16, column: u16) -> u16 {
        if self.registers[8] & 4 == 0 {
            (self.display_start + row * u16::from(self.registers[1]) + column) & ADDRESS_MASK
        } else {
            let high = ((self.display_start >> 8) + row) & 0x3f;
            let low = (self.display_start + column) & 0xff;
            (high << 8) | low
        }
    }

    /// Decode the cursor raster range and field-rate blink modes in R10.
    fn cursor_visible(&self, raster: u8) -> bool {
        let on = match self.registers[10] >> 5 {
            0 => true,
            1 => false,
            2 => self.cursor_frame & 8 == 0,
            _ => self.cursor_frame & 16 == 0,
        };
        on && ((self.registers[10] & 0x1f)..=self.registers[11]).contains(&raster)
    }

    /// Sample the active-high vertical sync used by the external blink counter.
    fn vertical_sync(&self, timing: VideoTiming) -> bool {
        let width = self.registers[3] >> 4;
        sync_pulse(
            self.line,
            u16::from(self.registers[7]) * timing.character_height,
            u16::from(if width == 0 { 16 } else { width }),
            timing.frame_lines,
        )
    }
}

/// Apply the masks and read-only locations in the Synertek register map.
fn register_write_mask(index: u8) -> Option<u8> {
    match index {
        0..=3 | 8 | 13 | 15 | 19 => Some(0xff),
        4 | 6 | 7 | 10 => Some(0x7f),
        5 | 9 | 11 => Some(0x1f),
        12 | 14 | 18 => Some(0x3f),
        _ => None,
    }
}

/// Test a sync interval, including one that runs across the counter rollover.
fn sync_pulse(position: u16, start: u16, width: u16, total: u16) -> bool {
    start < total && (position + total - start) % total < width
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Program a CRTC register through its CPU-facing index and data ports.
    fn register(video: &mut Video, index: u8, value: u8) {
        video.write_port(0x1c, index);
        video.write_port(0x1d, value);
    }

    /// Use an 8-character blanking interval on each 16-clock line.
    fn transparent_video() -> Video {
        let mut video = Video::new([0; ROM_SIZE]);
        register(&mut video, 0, 15);
        register(&mut video, 1, 8);
        register(&mut video, 4, 1);
        register(&mut video, 6, 2);
        register(&mut video, 8, 0x48);
        video
    }

    /// Program the next SRAM address and trigger its automatic prefetch.
    fn select_ram(video: &mut Video, address: u16) {
        let [high, low] = address.to_be_bytes();
        register(video, 18, high);
        register(video, 19, low);
        video.write_port(0x1c, 31);
    }

    /// Advance the specified number of character clocks.
    fn clocks(video: &mut Video, count: usize) {
        for _ in 0..count {
            video.tick_character();
        }
    }

    #[test]
    fn transparent_writes_strobe_during_blanking_and_prefetch_the_next_plane() {
        let mut video = transparent_video();
        select_ram(&mut video, 0x07ff);
        clocks(&mut video, 10);
        assert_eq!(video.read_port(0x1c) & READY, 0);
        clocks(&mut video, 1);
        assert_eq!(video.read_port(0x1c) & READY, READY);
        assert_eq!(video.register_pair(18), 0x07ff);

        video.write_port(0x1f, 0x5a);
        clocks(&mut video, 1);
        assert_eq!(video.characters()[0x07ff], 0);
        clocks(&mut video, 1);
        assert_eq!(video.characters()[0x07ff], 0x5a);
        assert_eq!(video.read_port(0x1c) & READY, 0);
        clocks(&mut video, 14);
        assert_eq!(video.read_port(0x1c) & READY, READY);
        assert_eq!(video.register_pair(18), 0x0800);

        video.write_port(0x1f, 0x39);
        clocks(&mut video, 24);
        assert_eq!(video.attributes()[0], 0x39);
        assert_eq!(video.ram_writes(), [1, 1]);

        select_ram(&mut video, 0x17ff); // MA12 is unwired to the SRAM.
        clocks(&mut video, 16);
        assert_eq!(video.read_port(0x1c) & READY, READY);
        assert_eq!(video.read_port(0x1f), 0x5a);
        assert_eq!(video.register_pair(18), 0x1800);
        assert_eq!(video.read_port(0x1c) & READY, 0);
        clocks(&mut video, 18);
        assert_eq!(video.read_port(0x1c) & READY, READY);
        assert_eq!(video.read_port(0x1f), 0x39);
    }

    #[test]
    fn resuming_display_only_aborts_an_update_before_the_strobe() {
        for (start_column, clocks_to_ready) in [(13, 4), (14, 13)] {
            let mut video = transparent_video();
            video.column = start_column;
            select_ram(&mut video, 0);

            clocks(&mut video, clocks_to_ready - 1);
            assert_eq!(video.read_port(0x1c) & READY, 0);
            clocks(&mut video, 1);
            assert_eq!(video.read_port(0x1c) & READY, READY);
        }
    }

    #[test]
    fn raster_uses_character_rom_graphics_bit_and_sram_attributes() {
        let mut rom = [0; ROM_SIZE];
        rom[16] = 0x3c; // Row zero of character $01.
        rom[0x81 * 16] = 0x42;
        let mut video = Video::new(rom);
        register(&mut video, 0, 19);
        register(&mut video, 1, 12);
        register(&mut video, 2, 8);
        register(&mut video, 3, 0x12);
        register(&mut video, 4, 1);
        register(&mut video, 5, 2);
        register(&mut video, 6, 1);
        register(&mut video, 7, 1);
        register(&mut video, 8, 0x10);
        register(&mut video, 9, 15);
        register(&mut video, 10, 0x20); // Suppress the cursor.
        video.vram[0] = 0x81;
        video.vram[VIDEO_PLANE_SIZE] = 0x03; // Inverse video and half intensity.

        video.tick(false);
        assert!(!video.raster().display_enabled); // One CCLK of display skew.
        for _ in 1..4 {
            video.tick(false);
        }
        let sample = video.raster();
        assert_eq!(sample.column, 1);
        assert!(sample.display_enabled);
        assert_eq!(sample.dots, !0x42);
        assert!(sample.half_intensity);
        let mut first_cell = None;
        let mut visible_cells = 0;
        video.visit_display(|line, column, dots, half| {
            first_cell.get_or_insert((line, column, dots, half));
            visible_cells += 1;
        });
        assert_eq!(first_cell, Some((0, 0, sample.dots, sample.half_intensity)));
        assert_eq!(visible_cells, 12 * 16);

        for _ in 4..32 {
            video.tick(false);
        }
        assert_eq!(video.raster().column, 9); // 32 CPU edges = 9 CCLKs.
        assert!(video.raster().hsync);
        clocks(&mut video, 16 * 20 - 9);
        assert!(video.raster().vsync);
        assert_eq!(video.read_port(0x1c) & VERTICAL_BLANK, VERTICAL_BLANK);
        clocks(&mut video, 20);
        assert!(!video.raster().vsync);
        clocks(&mut video, 17 * 20);
        assert_eq!(video.raster().line, 0); // 32 raster lines and two adjust lines.
        assert_eq!(video.read_port(0x1c) & VERTICAL_BLANK, 0);
        video.reset();
        assert_eq!(video.raster(), RasterSample::default());
        video.visit_display(|_, _, _, _| panic!("reset blanks the display"));
        assert_eq!(video.timing().columns, 12);
        assert_eq!(video.characters()[0], 0x81);
        assert_eq!(video.attributes()[0], 3);
    }

    #[test]
    fn underline_toggles_glyph_dots_after_the_external_blink_gate() {
        let mut rom = [0; ROM_SIZE];
        rom[15] = 0x3c;
        let mut video = Video::new(rom);
        register(&mut video, 0, 1); // Two character clocks per line.
        register(&mut video, 1, 1);
        register(&mut video, 3, 0x10); // One-line vertical sync.
        register(&mut video, 4, 1); // Two rows per frame.
        register(&mut video, 6, 1);
        register(&mut video, 7, 1); // Sync starts at line 16.
        register(&mut video, 9, 15);
        register(&mut video, 10, 0x40); // Blinking 6545 cursor.
        video.vram[VIDEO_PLANE_SIZE] = 0x0c; // Underline and character blink.
        assert_eq!(video.displayed_dots(0, 15, 0, 0).0, !0x3c);

        clocks(&mut video, 31 * 64 + 32);
        assert_eq!(video.cursor_frame, 31);
        assert_eq!(video.attribute_fields, 32); // Clocked by VSYNC before frame end.
        assert!(!video.cursor_visible(0));
        assert_eq!(video.displayed_dots(0, 15, 0, 0).0, 0xff);
        video.reset();
        assert!(video.cursor_visible(0));
        assert_eq!(video.attribute_fields, 32); // U9 has no board reset input.
    }
}
