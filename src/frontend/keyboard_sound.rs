//! SDL audio for the Kaypro keyboard's bell and keyclick.

use sdl3::Sdl;
use sdl3::audio::{AudioFormat, AudioSpec, AudioStreamOwner};

use kaypro_10_emulator::serial::{SerialPort, SerialPorts};

const SAMPLE_RATE: usize = 48_000;
const BELL_HZ: usize = 625;
const PEAK_LEVEL: i16 = 4_915;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Click,
    ShortBell,
    LongBell,
}

impl Tone {
    /// The 8049 keyboard drives the same square wave for 5, 50, or 128 cycles.
    const fn sample_count(self) -> usize {
        let cycles = match self {
            Self::Click => 5,
            Self::ShortBell => 50,
            Self::LongBell => 128,
        };
        (cycles * SAMPLE_RATE).div_ceil(BELL_HZ)
    }
}

static WAVE: [i16; Tone::LongBell.sample_count()] = square_wave();

const fn square_wave() -> [i16; Tone::LongBell.sample_count()] {
    let mut wave = [0; Tone::LongBell.sample_count()];
    let mut index = 0;
    while index < wave.len() {
        let half_cycle = index * (BELL_HZ * 2) / SAMPLE_RATE;
        wave[index] = if half_cycle.is_multiple_of(2) {
            PEAK_LEVEL
        } else {
            -PEAK_LEVEL
        };
        index += 1;
    }
    wave
}

pub(super) struct KeyboardSound {
    stream: Option<AudioStreamOwner>,
    guest_keyclick: bool,
}

impl Default for KeyboardSound {
    fn default() -> Self {
        Self {
            stream: None,
            guest_keyclick: true,
        }
    }
}

impl KeyboardSound {
    pub(super) fn open(&mut self, sdl: &Sdl) -> Result<(), sdl3::Error> {
        let spec = AudioSpec::new(
            Some(SAMPLE_RATE as i32),
            Some(1),
            Some(AudioFormat::s16_sys()),
        );
        let audio = sdl.audio()?;
        let stream = audio
            .default_playback_device()
            .open_device_stream(Some(&spec))?;
        stream.resume()?;
        self.stream = Some(stream);
        Ok(())
    }

    pub(super) fn keypress(&mut self, enabled: bool) {
        if enabled && self.guest_keyclick {
            self.play(Tone::Click);
        }
    }

    pub(super) fn service(&mut self, serial: &mut SerialPorts) {
        while let Some(tone) = self.take_bell(serial) {
            self.play(tone);
        }
    }

    fn take_bell(&mut self, serial: &mut SerialPorts) -> Option<Tone> {
        while let Some(byte) = serial.take_transmitted(SerialPort::Keyboard) {
            let tone = match byte {
                0x00 | 0x08 => None,
                0x02 | 0x0a => Some(Tone::ShortBell),
                0x04 | 0x0c => Some(Tone::LongBell),
                _ => continue,
            };
            self.guest_keyclick = byte & 0x08 == 0;
            if tone.is_some() {
                return tone;
            }
        }
        None
    }

    fn play(&mut self, tone: Tone) {
        let Some(stream) = &self.stream else { return };
        // A new sound replaces the previous one, as on the keyboard's single speaker.
        let result = stream
            .clear()
            .and_then(|()| stream.put_data_i16(&WAVE[..tone.sample_count()]))
            .and_then(|()| stream.flush());
        if let Err(error) = result {
            eprintln!("Could not play keyboard audio: {error}");
            self.stream = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaypro_10_emulator::machine::Kaypro10;
    use kaypro_10_emulator::rom::{ROM_SIZE, RomImages};

    #[test]
    fn keyboard_sound_commands_take_effect_on_completed_frames() {
        let program = [
            0x3e, 4, 0xd3, 7, 0x3e, 0x44, 0xd3, 7, // WR4: 16× clock, one stop bit.
            0x3e, 5, 0xd3, 7, 0x3e, 0x68, 0xd3, 7, // WR5: enable 8-bit transmit.
            0x21, 0x22, 0, 0x06, 9, // Load the command table address and length.
            0xdb, 7, 0xe6, 4, 0x28, 0xfa, // Wait for room in the transmit buffer.
            0x7e, 0xd3, 5, 0x23, 0x10, 0xf4, 0x76, // Send each command and halt.
            0x04, 0x07, 0x02, 0x08, 0x0a, 0x84, 0x0c, 0x00, 0x0c,
        ];
        let mut monitor = [0; ROM_SIZE];
        monitor[..program.len()].copy_from_slice(&program);
        let mut machine = Kaypro10::new(RomImages::new(monitor, [0; ROM_SIZE]));
        let start = (0..10_000)
            .find_map(|_| {
                machine.tick();
                machine.serial().transmit_start_edge(SerialPort::Keyboard)
            })
            .expect("keyboard transmission should start");

        let mut sound = KeyboardSound::default();
        let mut previous_click = true;
        let expected = [
            (Some(Tone::LongBell), true),
            (None, true),
            (Some(Tone::ShortBell), true),
            (None, false),
            (Some(Tone::ShortBell), false),
            (None, false),
            (Some(Tone::LongBell), false),
            (None, true),
            (Some(Tone::LongBell), false),
        ];
        for (frame, (tone, click)) in expected.into_iter().enumerate() {
            let end = start + (frame as u64 + 1) * 266_240;
            while machine.elapsed_edges() < end - 1 {
                machine.tick();
            }
            assert_eq!(sound.take_bell(machine.serial_mut()), None);
            assert_eq!(sound.guest_keyclick, previous_click);
            machine.tick();
            assert_eq!(sound.take_bell(machine.serial_mut()), tone);
            assert_eq!(sound.guest_keyclick, click);
            previous_click = click;
        }
        assert_eq!(machine.serial().transmitted(SerialPort::Keyboard), 9);
    }
}
