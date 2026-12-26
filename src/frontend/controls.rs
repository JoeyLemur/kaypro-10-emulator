//! Native file pickers and media controls for the desktop session.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use sdl3::dialog::{DialogError, DialogFileFilter, show_open_file_dialog};
use sdl3::messagebox::{
    ButtonData, ClickedButton, MessageBoxButtonFlag, MessageBoxFlag, show_message_box,
    show_simple_message_box,
};
use sdl3::pixels::Color;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

use kayproemu::floppy::FloppyDisk;
use kayproemu::machine::Kaypro10;
use kayproemu::rom::{MonitorRom, ROM_SIZE, RomImages, load_character_rom};
use kayproemu::winchester::WinchesterDisk;

use super::{DiskActivity, sdl_error};
use crate::{BootInput, Options};

pub(super) const HEIGHT: f32 = 91.0;
const TEXT_SIZE: f32 = 1.5;
const TEXT_CELL: f32 = 8.0 * TEXT_SIZE;

/// Selected files, running machine and any media waiting for the first boot.
pub(super) struct Session<'a> {
    pub(super) machine: Option<Kaypro10>,
    pub(super) activity: DiskActivity,
    input: BootInput<'a>,
    startup_disk: Option<WinchesterDisk>,
    monitor: Option<(PathBuf, MonitorRom)>,
    character: Option<(PathBuf, [u8; ROM_SIZE])>,
    floppy_path: Option<PathBuf>,
    rom_pending: bool,
}

impl<'a> Session<'a> {
    /// Boot immediately when both ROMs were supplied at launch.
    pub(super) fn new(options: &'a Options) -> io::Result<Self> {
        let monitor = options
            .boot_rom
            .as_ref()
            .map(|path| MonitorRom::load(path).map(|rom| (path.clone(), rom)))
            .transpose()?;
        let character = options
            .character_rom
            .as_ref()
            .map(|path| load_character_rom(path).map(|rom| (path.clone(), rom)))
            .transpose()?;
        let mut session = Self {
            machine: None,
            activity: DiskActivity::default(),
            input: options.boot_input()?,
            startup_disk: options.load_hard_disk()?,
            monitor,
            character,
            floppy_path: options.floppy.clone(),
            rom_pending: false,
        };
        session.reset();
        Ok(session)
    }

    /// Advance the board and update the data-port activity lights.
    pub(super) fn advance(&mut self, edges: u128) {
        if let Some(machine) = &mut self.machine {
            for _ in 0..edges {
                if let Some(transfer) = self.input.tick(machine) {
                    self.activity.observe(transfer);
                }
            }
        }
    }

    /// The Winchester can be exported even if the session never started.
    pub(super) fn winchester(&self) -> Option<&WinchesterDisk> {
        self.machine
            .as_ref()
            .and_then(|machine| machine.winchester().disk())
            .or(self.startup_disk.as_ref())
    }

    /// Apply staged firmware with cleared memory, or reset the current board.
    fn reset(&mut self) {
        let Some(((_, monitor), (_, character))) =
            self.monitor.as_ref().zip(self.character.as_ref())
        else {
            return;
        };
        match &mut self.machine {
            Some(machine) if self.rom_pending => {
                machine.replace_roms_and_reset(RomImages::from_parts(monitor.clone(), *character));
            }
            Some(machine) => machine.reset(),
            slot @ None => {
                let mut machine = Kaypro10::new(RomImages::from_parts(monitor.clone(), *character));
                if let Some(disk) = self.startup_disk.take() {
                    machine.insert_hard_disk(disk);
                }
                *slot = Some(machine);
            }
        }
        self.rom_pending = false;
        self.activity = DiskActivity::default();
    }

    /// Validate the selected ROM before staging it for the next reset.
    fn select_rom(&mut self, choice: FileChoice, path: PathBuf) -> io::Result<()> {
        match choice {
            FileChoice::Monitor => {
                let rom = MonitorRom::load(&path)?;
                self.monitor = Some((path, rom));
            }
            FileChoice::Character => {
                let rom = load_character_rom(&path)?;
                self.character = Some((path, rom));
            }
            FileChoice::Floppy => unreachable!("ROM selection uses a firmware picker"),
        }
        self.rom_pending = self.machine.is_some();
        Ok(())
    }

    /// Manually inserting or ejecting media takes over from scheduled insertion.
    fn set_floppy(&mut self, media: Option<(PathBuf, FloppyDisk)>) {
        self.input.floppy = None;
        self.activity.floppy = None;
        self.floppy_path = None;
        if let Some((path, disk)) = media {
            self.floppy_path = Some(path);
            if let Some(machine) = &mut self.machine {
                machine.insert_floppy(disk);
            } else {
                self.input.floppy = Some(disk);
                self.input.floppy_edge = 0;
            }
        } else if let Some(machine) = &mut self.machine {
            machine.eject_floppy();
        }
    }

    fn floppy_changed(&self) -> bool {
        self.machine
            .as_ref()
            .and_then(|machine| machine.floppy().disk())
            .is_some_and(FloppyDisk::has_changes)
    }
}

#[derive(Clone, Copy)]
enum FileChoice {
    Monitor,
    Character,
    Floppy,
}

type FileResult = Result<Vec<PathBuf>, DialogError>;

/// The dialog callback owns only a sender. File I/O and media changes occur on
/// the same thread as the emulated machine and SDL rendering.
pub(super) struct Picker {
    choice: FileChoice,
    result: Receiver<FileResult>,
}

impl Picker {
    fn open(window: &Window, choice: FileChoice) -> io::Result<Self> {
        let filters = [
            DialogFileFilter {
                name: "Floppy images",
                pattern: "img;imd;td0;dsk;raw",
            },
            DialogFileFilter {
                name: "All files",
                pattern: "*",
            },
        ];
        let first = usize::from(!matches!(choice, FileChoice::Floppy));
        let (sender, result) = mpsc::channel();
        show_open_file_dialog(
            &filters[first..],
            None::<&Path>,
            false,
            window,
            Box::new(move |files, _| {
                let _ = sender.send(files);
            }),
        )
        .map_err(sdl_error)?;
        Ok(Self { choice, result })
    }

    /// Return whether the panel has closed and apply its selection, if any.
    pub(super) fn complete(&self, session: &mut Session<'_>, window: &Window) -> bool {
        let result = match self.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => return true,
        };
        let selected = match result {
            Ok(files) => {
                if let Some(path) = files.into_iter().next() {
                    self.apply(session, window, path)
                } else {
                    Ok(())
                }
            }
            Err(DialogError::Canceled) => Ok(()),
            Err(error) => Err(sdl_error(error)),
        };
        if let Err(error) = selected {
            report_error(window, error);
        }
        true
    }

    fn apply(&self, session: &mut Session<'_>, window: &Window, path: PathBuf) -> io::Result<()> {
        if matches!(self.choice, FileChoice::Floppy) {
            let disk = FloppyDisk::load(&path)?;
            if can_remove_floppy(session, window)? {
                session.set_floppy(Some((path, disk)));
            }
        } else {
            session.select_rom(self.choice, path)?;
        }
        Ok(())
    }
}

/// Confirm only when the mounted image contains changes made by the guest.
fn can_remove_floppy(session: &Session<'_>, window: &Window) -> io::Result<bool> {
    if !session.floppy_changed() {
        return Ok(true);
    }
    let buttons = [
        ButtonData {
            flags: MessageBoxButtonFlag::ESCAPEKEY_DEFAULT
                | MessageBoxButtonFlag::RETURNKEY_DEFAULT,
            button_id: 0,
            text: "Keep mounted",
        },
        ButtonData {
            flags: MessageBoxButtonFlag::NOTHING,
            button_id: 1,
            text: "Discard changes",
        },
    ];
    let button = show_message_box(
        MessageBoxFlag::WARNING,
        &buttons,
        "Floppy has unsaved changes",
        "Removing the floppy discards the writes made during this session.",
        window,
        None,
    )
    .map_err(sdl_error)?;
    Ok(matches!(button, ClickedButton::CustomButton(button) if button.button_id == 1))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Monitor,
    Character,
    MountFloppy,
    Eject,
    Reset,
}

impl Action {
    const ALL: [Self; 5] = [
        Self::Monitor,
        Self::Character,
        Self::MountFloppy,
        Self::Eject,
        Self::Reset,
    ];

    fn button(self, width: f32) -> FRect {
        let (x, w) = match self {
            Self::Monitor => (18.0, 112.0),
            Self::Character => (138.0, 157.0),
            Self::MountFloppy => (303.0, 157.0),
            Self::Eject => (468.0, 76.0),
            Self::Reset => (width - 98.0, 80.0),
        };
        FRect::new(x, 12.0, w, 30.0)
    }

    fn enabled(self, session: &Session<'_>) -> bool {
        match self {
            Self::Eject => session.floppy_path.is_some(),
            Self::Reset => session.monitor.is_some() && session.character.is_some(),
            _ => true,
        }
    }

    /// Hit-test in the same DPI-independent coordinates used by the renderer.
    pub(super) fn at(window: &Window, x: f32, y: f32) -> Option<Self> {
        let (width, height) = window.size();
        let (pixels_w, pixels_h) = window.size_in_pixels();
        let dpi = window.display_scale().max(1.0);
        let logical_w = pixels_w as f32 / dpi;
        let logical_h = pixels_h as f32 / dpi;
        let x = x * logical_w / width.max(1) as f32;
        let y = y * logical_h / height.max(1) as f32;
        Self::ALL.into_iter().find(|action| {
            let area = action.button(logical_w);
            (area.x..area.x + area.w).contains(&x) && (area.y..area.y + area.h).contains(&y)
        })
    }

    /// Dispatch the selected control on the SDL thread.
    pub(super) fn activate(self, session: &mut Session<'_>, window: &Window) -> Option<Picker> {
        if !self.enabled(session) {
            return None;
        }
        let result = match self {
            Self::Monitor => Picker::open(window, FileChoice::Monitor).map(Some),
            Self::Character => Picker::open(window, FileChoice::Character).map(Some),
            Self::MountFloppy => Picker::open(window, FileChoice::Floppy).map(Some),
            Self::Reset => {
                session.reset();
                Ok(None)
            }
            Self::Eject => can_remove_floppy(session, window).map(|confirmed| {
                if confirmed {
                    session.set_floppy(None);
                }
                None
            }),
        };
        match result {
            Ok(picker) => picker,
            Err(error) => {
                report_error(window, error);
                None
            }
        }
    }
}

fn report_error(window: &Window, error: io::Error) {
    if show_simple_message_box(
        MessageBoxFlag::ERROR,
        "Kaypro 10",
        &error.to_string(),
        window,
    )
    .is_err()
    {
        eprintln!("{error}");
    }
}

/// Render controls and filenames above the guest raster.
pub(super) fn draw_toolbar(
    canvas: &mut Canvas<Window>,
    session: &Session<'_>,
    dpi: f32,
    width: f32,
    hover: Option<Action>,
) -> io::Result<()> {
    canvas.set_draw_color(Color::RGB(29, 35, 33));
    canvas
        .fill_rect(FRect::new(0.0, 0.0, width, HEIGHT))
        .map_err(sdl_error)?;
    canvas.set_draw_color(Color::RGB(53, 62, 58));
    canvas
        .fill_rect(FRect::new(0.0, HEIGHT - 1.0, width, 1.0))
        .map_err(sdl_error)?;
    for action in Action::ALL {
        let area = action.button(width);
        let enabled = action.enabled(session);
        let (label, fill) = match action {
            Action::Monitor => ("Boot ROM", Color::RGB(51, 60, 56)),
            Action::Character => ("Character ROM", Color::RGB(51, 60, 56)),
            Action::MountFloppy => ("Mount Floppy", Color::RGB(51, 60, 56)),
            Action::Eject => ("Eject", Color::RGB(51, 60, 56)),
            Action::Reset if session.machine.is_some() => ("Reset", Color::RGB(42, 83, 55)),
            Action::Reset => ("Start", Color::RGB(42, 83, 55)),
        };
        let fill = if !enabled {
            Color::RGB(38, 44, 41)
        } else if hover == Some(action) {
            Color::RGB(fill.r + 16, fill.g + 16, fill.b + 16)
        } else {
            fill
        };
        canvas.set_draw_color(fill);
        canvas.fill_rect(area).map_err(sdl_error)?;
        let color = if enabled {
            Color::RGB(233, 240, 234)
        } else {
            Color::RGB(136, 150, 142)
        };
        text(
            canvas,
            dpi,
            area.x + (area.w - label.len() as f32 * TEXT_CELL) / 2.0,
            21.0,
            color,
            label,
        )?;
    }

    let column = (width - 36.0) / 3.0;
    let color = Color::RGB(191, 205, 197);
    let boot = session.monitor.as_ref().map(|(path, _)| path.as_path());
    let character = session.character.as_ref().map(|(path, _)| path.as_path());
    for (index, (label, path)) in [
        ("BOOT", boot),
        ("CHAR", character),
        ("FLOPPY", session.floppy_path.as_deref()),
    ]
    .into_iter()
    .enumerate()
    {
        let name = file_label(
            label,
            path,
            ((column / TEXT_CELL) as usize).saturating_sub(1),
        );
        text(
            canvas,
            dpi,
            18.0 + index as f32 * column,
            53.0,
            color,
            &name,
        )?;
    }
    let note = if session.rom_pending {
        "Reset to apply the selected ROMs."
    } else if !Action::Reset.enabled(session) {
        "Choose a boot ROM and character ROM to start."
    } else if session.input.floppy.is_some() && session.machine.is_some() {
        "Floppy insertion scheduled."
    } else {
        ""
    };
    if !note.is_empty() {
        text(canvas, dpi, 18.0, 72.0, Color::RGB(250, 183, 109), note)?;
    }
    Ok(())
}

/// SDL's bitmap labels use ASCII. The stored filesystem paths keep their full names.
fn file_label(label: &str, path: Option<&Path>, capacity: usize) -> String {
    let name = path
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy());
    let mut text = format!("{label} {}", name.as_deref().unwrap_or("-"));
    text = text
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect();
    if text.len() > capacity {
        text.truncate(capacity.saturating_sub(3));
        text.push_str("...");
    }
    text
}

fn text(
    canvas: &mut Canvas<Window>,
    dpi: f32,
    x: f32,
    y: f32,
    color: Color,
    label: &str,
) -> io::Result<()> {
    let scale = dpi * TEXT_SIZE;
    canvas.set_scale(scale, scale).map_err(sdl_error)?;
    canvas.set_draw_color(color);
    canvas
        .draw_debug_text(label, (x / TEXT_SIZE, y / TEXT_SIZE))
        .map_err(sdl_error)?;
    canvas.set_scale(dpi, dpi).map_err(sdl_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kayproemu::floppy::IMAGE_BYTES;

    #[test]
    fn manual_floppy_selection_overrides_scheduled_insertion_and_can_be_ejected() {
        let options = Options::parse(["--gui".into()].into_iter()).unwrap();
        let mut session = Session::new(&options).unwrap();
        session.input.floppy = Some(FloppyDisk::from_bytes(vec![0x11; IMAGE_BYTES]).unwrap());
        session.input.floppy_edge = 500;

        session.set_floppy(Some((
            PathBuf::from("replacement.img"),
            FloppyDisk::from_bytes(vec![0x22; IMAGE_BYTES]).unwrap(),
        )));
        assert_eq!(session.input.floppy_edge, 0);
        assert_eq!(session.input.floppy.as_ref().unwrap().as_bytes()[0], 0x22);
        assert!(Action::Eject.enabled(&session));

        session.set_floppy(None);
        assert!(session.input.floppy.is_none());
        assert!(!Action::Eject.enabled(&session));
    }
}
