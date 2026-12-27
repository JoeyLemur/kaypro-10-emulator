//! Native file pickers and media controls for the desktop session.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Instant;

use sdl3::dialog::{
    DialogCallback, DialogError, DialogFileFilter, show_open_file_dialog, show_save_file_dialog,
};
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
use kayproemu::serial::SerialPort;
use kayproemu::winchester::WinchesterDisk;

use super::{
    DiskActivity,
    capture::{CaptureMode, PrinterCapture, PrinterPort},
    modem::{ModemMode, VirtualModem},
    preferences::Preferences,
    sdl_error,
};
use crate::image_files::{BlankImage, write_new_image};
use crate::{BootInput, Options};

pub(super) const HEIGHT: f32 = 129.0;
pub(super) const MIN_WIDTH: u32 = 992;
const TEXT_SIZE: f32 = 1.5;
const TEXT_CELL: f32 = 8.0 * TEXT_SIZE;

/// The running machine, selected files and media staged for the next boot.
pub(super) struct Session<'a> {
    pub(super) machine: Option<Kaypro10>,
    pub(super) activity: DiskActivity,
    input: BootInput<'a>,
    captures: [Option<PrinterCapture>; PrinterPort::ALL.len()],
    modem: VirtualModem,
    preferences: Preferences,
    pending_disk: Option<WinchesterDisk>,
    winchester_path: Option<PathBuf>,
    monitor: Option<(PathBuf, MonitorRom)>,
    character: Option<(PathBuf, [u8; ROM_SIZE])>,
    floppy_path: Option<PathBuf>,
    rom_pending: bool,
}

impl<'a> Session<'a> {
    /// Restore saved paths, with explicit command-line choices taking precedence.
    pub(super) fn new(
        options: &'a Options,
        preferences: Preferences,
        notices: &mut Vec<String>,
    ) -> io::Result<Self> {
        let saved = &preferences.selections;
        let monitor = load_selected(
            options.boot_rom.as_deref(),
            saved.boot_rom.as_deref(),
            |path| MonitorRom::load(path),
            notices,
        )?;
        let character = load_selected(
            options.character_rom.as_deref(),
            saved.character_rom.as_deref(),
            |path| load_character_rom(path),
            notices,
        )?;
        let disk = load_selected(
            options.hard_disk.as_deref(),
            saved.winchester.as_deref(),
            |path| WinchesterDisk::load(path),
            notices,
        )?;
        let (winchester_path, pending_disk) = disk.unzip();
        let mut session = Self {
            machine: None,
            activity: DiskActivity::default(),
            input: options.boot_input()?,
            captures: [None, None],
            modem: VirtualModem::new(saved.modem),
            preferences,
            pending_disk,
            winchester_path,
            monitor,
            character,
            floppy_path: options.floppy.clone(),
            rom_pending: false,
        };
        session.reset();
        Ok(session)
    }

    /// Advance the board and service the host printer and modem endpoints.
    pub(super) fn advance(&mut self, edges: u128) -> io::Result<()> {
        if let Some(machine) = &mut self.machine {
            for _ in 0..edges {
                if let Some(transfer) = self.input.tick(machine) {
                    self.activity.observe(transfer);
                }
            }
            let parallel = PrinterCapture::feed(
                &mut self.captures[PrinterPort::Parallel as usize],
                machine.drain_parallel_output(),
            );
            let serial = PrinterCapture::feed(
                &mut self.captures[PrinterPort::Serial as usize],
                std::iter::from_fn(|| machine.serial_mut().take_transmitted(SerialPort::Printer)),
            );
            self.modem.pump(machine.serial_mut(), Instant::now());
            return parallel.and(serial);
        }
        Ok(())
    }

    /// Save the protocol choice before switching the live modem endpoint.
    fn select_modem_mode(&mut self, mode: ModemMode) -> io::Result<()> {
        if self.modem.mode() == mode {
            return Ok(());
        }
        self.preferences.update(|saved| saved.modem = mode)?;
        if self.modem.mode().is_off()
            && !mode.is_off()
            && let Some(machine) = &mut self.machine
        {
            // Bytes sent before attaching the virtual modem cannot start a call.
            while machine
                .serial_mut()
                .take_transmitted(SerialPort::Modem)
                .is_some()
            {}
        }
        self.modem.set_mode(mode);
        Ok(())
    }

    fn capture(&self, port: PrinterPort) -> Option<&PrinterCapture> {
        self.captures[port as usize].as_ref()
    }

    /// Close the capture file for the selected printer.
    fn stop_capture(&mut self, port: PrinterPort) -> io::Result<()> {
        self.captures[port as usize]
            .take()
            .map_or(Ok(()), PrinterCapture::finish)
    }

    /// Finish both captures on normal quit, even if one cannot flush.
    pub(super) fn stop_captures(&mut self) -> io::Result<()> {
        self.stop_capture(PrinterPort::Parallel)
            .and(self.stop_capture(PrinterPort::Serial))
    }

    /// Protect an active capture from writes through another handle to its file.
    fn check_capture_destination(&self, path: &Path, mode: CaptureMode) -> io::Result<()> {
        if !matches!(mode, CaptureMode::New) {
            for capture in self.captures.iter().flatten() {
                if capture.uses_file(path)? {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("{} is already open for printer capture", path.display()),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Export the mounted Winchester, or the selected image before the first boot.
    pub(super) fn winchester(&self) -> Option<&WinchesterDisk> {
        match &self.machine {
            Some(machine) => machine.winchester().disk(),
            None => self.pending_disk.as_ref(),
        }
    }

    fn winchester_changed(&self) -> bool {
        self.winchester().is_some_and(WinchesterDisk::has_changes)
    }

    /// Publish a complete image without overwriting an existing host file.
    pub(super) fn export_winchester(&self, path: &Path) -> io::Result<()> {
        let disk = self.winchester().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "No Winchester image to export")
        })?;
        write_new_image(path, |file| disk.write_image(file))
    }

    /// Adopt the saved copy without remounting the disk or interrupting the guest.
    /// The copy supersedes any Winchester image staged for reset.
    fn save_winchester_as(&mut self, path: PathBuf) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        self.export_winchester(&path)?;
        self.preferences
            .update(|saved| saved.winchester = Some(path.clone()))
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("Winchester saved to {}. {error}", path.display()),
                )
            })?;
        self.winchester_path = Some(path);
        if let Some(machine) = &mut self.machine {
            machine.mark_hard_disk_saved();
            self.pending_disk = None;
        }
        Ok(())
    }

    /// Apply staged firmware or Winchester media with cleared guest memory.
    fn reset(&mut self) {
        let Some(((_, monitor), (_, character))) =
            self.monitor.as_ref().zip(self.character.as_ref())
        else {
            return;
        };
        match &mut self.machine {
            Some(machine) if self.rom_pending || self.pending_disk.is_some() => {
                machine.replace_roms_and_reset(RomImages::from_parts(monitor.clone(), *character));
            }
            Some(machine) => machine.reset(),
            slot @ None => {
                let mut machine = Kaypro10::new(RomImages::from_parts(monitor.clone(), *character));
                // The virtual printer stays ready whether output is captured or dropped.
                machine.set_parallel_printer_ready(true);
                machine
                    .serial_mut()
                    .set_modem_inputs(SerialPort::Printer, true, true);
                *slot = Some(machine);
            }
        }
        if let Some(disk) = self.pending_disk.take() {
            self.machine
                .as_mut()
                .expect("board initialized")
                .insert_hard_disk(disk);
        }
        self.rom_pending = false;
        self.activity = DiskActivity::default();
    }

    /// Validate the selected ROM before staging it for the next reset.
    fn select_rom(&mut self, choice: FileChoice, path: PathBuf) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        match choice {
            FileChoice::Monitor => {
                let rom = MonitorRom::load(&path)?;
                self.preferences
                    .update(|saved| saved.boot_rom = Some(path.clone()))?;
                self.monitor = Some((path, rom));
            }
            FileChoice::Character => {
                let rom = load_character_rom(&path)?;
                self.preferences
                    .update(|saved| saved.character_rom = Some(path.clone()))?;
                self.character = Some((path, rom));
            }
            _ => unreachable!("ROM selection uses a firmware picker"),
        }
        self.rom_pending = self.machine.is_some();
        Ok(())
    }

    /// Validate the image before saving its path and staging it for reset.
    fn select_winchester(&mut self, path: PathBuf) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        let disk = WinchesterDisk::load(&path)?;
        self.preferences
            .update(|saved| saved.winchester = Some(path.clone()))?;
        self.winchester_path = Some(path);
        self.pending_disk = Some(disk);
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

    /// Access the mounted floppy or the image waiting for timed insertion.
    fn floppy(&self) -> Option<&FloppyDisk> {
        self.machine
            .as_ref()
            .and_then(|machine| machine.floppy().disk())
            .or(self.input.floppy.as_ref())
    }

    fn floppy_changed(&self) -> bool {
        self.floppy().is_some_and(FloppyDisk::has_changes)
    }

    /// Save to a new file and keep the drive and its current command intact.
    fn save_floppy_as(&mut self, path: PathBuf) -> io::Result<()> {
        let disk = self.floppy().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "No floppy image to export")
        })?;
        let mut path = std::path::absolute(path)?;
        if path.extension().is_none() {
            path.set_extension(if disk.can_write_raw() { "img" } else { "imd" });
        }
        let extension = path.extension().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose a floppy image filename",
            )
        })?;
        if extension.eq_ignore_ascii_case("imd") {
            write_new_image(&path, |file| disk.write_imd(file))?;
        } else if ["img", "raw", "dsk"]
            .iter()
            .any(|ext| extension.eq_ignore_ascii_case(ext))
        {
            write_new_image(&path, |file| disk.write_raw(file))?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose .imd for ImageDisk or .img, .raw, or .dsk for raw Kaypro media",
            ));
        }
        self.floppy_path = Some(path);
        if let Some(machine) = &mut self.machine {
            machine.mark_floppy_saved();
        }
        Ok(())
    }
}

/// Recover from unavailable saved media. Explicit CLI paths still report a
/// failing launch so scripts cannot silently use different media.
fn load_selected<T>(
    explicit: Option<&Path>,
    remembered: Option<&Path>,
    load: impl FnOnce(&Path) -> io::Result<T>,
    notices: &mut Vec<String>,
) -> io::Result<Option<(PathBuf, T)>> {
    let Some(path) = explicit.or(remembered) else {
        return Ok(None);
    };
    match load(path) {
        Ok(image) => Ok(Some((path.to_path_buf(), image))),
        Err(error) if explicit.is_none() => {
            notices.push(format!("Could not restore saved selection: {error}"));
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

enum FileChoice {
    Monitor,
    Character,
    Floppy {
        create: bool,
    },
    Winchester {
        create: bool,
    },
    Capture(PrinterPort, CaptureMode),
    SaveWinchester {
        quit: bool,
    },
    SaveFloppy {
        default_name: &'static str,
        after: AfterFloppySave,
    },
}

/// The action to perform once the floppy copy has been written successfully.
enum AfterFloppySave {
    KeepMounted,
    Replace(Option<(PathBuf, FloppyDisk)>),
    Quit { save_winchester: bool },
}

type FileResult = Result<Vec<PathBuf>, DialogError>;

/// The dialog callback owns only a sender. File I/O and media changes occur on
/// the same thread as the emulated machine and SDL rendering.
pub(super) struct Picker {
    choice: FileChoice,
    result: Receiver<FileResult>,
}

pub(super) enum PickerStatus {
    Active(Picker),
    Finished,
    Quit,
}

impl Picker {
    fn open(window: &Window, choice: FileChoice) -> io::Result<Self> {
        let all_files = DialogFileFilter {
            name: "All files",
            pattern: "*",
        };
        let image_filter = match &choice {
            FileChoice::Floppy { create: false } => Some(DialogFileFilter {
                name: "Floppy images",
                pattern: "img;imd;td0;dsk;raw",
            }),
            FileChoice::Winchester { create: false } => Some(DialogFileFilter {
                name: "Winchester images",
                pattern: "hd;hdd;img;dsk;raw",
            }),
            _ => None,
        };
        let filters: Vec<_> = image_filter.into_iter().chain([all_files]).collect();
        let (sender, result) = mpsc::channel();
        let callback: DialogCallback = Box::new(move |files, _| {
            let _ = sender.send(files);
        });
        let save_name = match &choice {
            FileChoice::Floppy { create: true } => Some("blank-floppy.img"),
            FileChoice::Winchester { create: true } => Some("blank-winchester.hd"),
            FileChoice::Capture(PrinterPort::Parallel, CaptureMode::New) => Some("parallel.prn"),
            FileChoice::Capture(PrinterPort::Serial, CaptureMode::New) => {
                Some("serial-printer.prn")
            }
            FileChoice::SaveWinchester { .. } => Some("kaypro-copy.hd"),
            FileChoice::SaveFloppy { default_name, .. } => Some(*default_name),
            _ => None,
        };
        if let Some(name) = save_name {
            show_save_file_dialog(&filters, Some(Path::new(name)), window, callback)
        } else {
            show_open_file_dialog(&filters, None::<&Path>, false, window, callback)
        }
        .map_err(sdl_error)?;
        Ok(Self { choice, result })
    }

    /// Suggest a format that can store the current floppy without losing marks.
    fn save_floppy(
        session: &Session<'_>,
        window: &Window,
        after: AfterFloppySave,
    ) -> io::Result<Self> {
        let default_name = if session.floppy().is_some_and(FloppyDisk::can_write_raw) {
            "kaypro-floppy.img"
        } else {
            "kaypro-floppy.imd"
        };
        Self::open(
            window,
            FileChoice::SaveFloppy {
                default_name,
                after,
            },
        )
    }

    /// Apply the selection and follow up only after a successful save.
    pub(super) fn complete(self, session: &mut Session<'_>, window: &Window) -> PickerStatus {
        let result = match self.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return PickerStatus::Active(self),
            Err(TryRecvError::Disconnected) => return PickerStatus::Finished,
        };
        let selected = match result {
            Ok(files) => files.into_iter().next(),
            Err(DialogError::Canceled) => None,
            Err(error) => {
                report_error(window, sdl_error(error));
                None
            }
        };
        if let Some(path) = selected {
            match self.apply(session, window, path) {
                Ok(status) => return status,
                Err(error) => report_error(window, error),
            }
        }
        PickerStatus::Finished
    }

    fn apply(
        self,
        session: &mut Session<'_>,
        window: &Window,
        path: PathBuf,
    ) -> io::Result<PickerStatus> {
        match self.choice {
            FileChoice::Floppy { create } => {
                if create {
                    BlankImage::Floppy.create(&path)?;
                }
                let disk = FloppyDisk::load(&path)?;
                if let Some(panel) = replace_floppy(session, window, Some((path, disk)))? {
                    return Ok(PickerStatus::Active(panel));
                }
            }
            FileChoice::Winchester { create } => {
                if create {
                    BlankImage::Winchester.create(&path)?;
                }
                session.select_winchester(path)?;
            }
            FileChoice::Capture(port, mode) => {
                let path = std::path::absolute(path)?;
                session.check_capture_destination(&path, mode)?;
                if !matches!(mode, CaptureMode::Overwrite)
                    || confirm_capture_overwrite(window, &path)?
                {
                    session.captures[port as usize] = Some(PrinterCapture::open(port, path, mode)?);
                }
            }
            FileChoice::SaveWinchester { quit } => {
                session.save_winchester_as(path)?;
                if quit {
                    return Ok(PickerStatus::Quit);
                }
            }
            FileChoice::SaveFloppy { after, .. } => {
                session.save_floppy_as(path)?;
                match after {
                    AfterFloppySave::KeepMounted => {}
                    AfterFloppySave::Replace(replacement) => session.set_floppy(replacement),
                    AfterFloppySave::Quit {
                        save_winchester: false,
                    } => return Ok(PickerStatus::Quit),
                    AfterFloppySave::Quit {
                        save_winchester: true,
                    } => {
                        let panel = Self::open(window, FileChoice::SaveWinchester { quit: true })?;
                        return Ok(PickerStatus::Active(panel));
                    }
                }
            }
            choice @ (FileChoice::Monitor | FileChoice::Character) => {
                session.select_rom(choice, path)?
            }
        }
        Ok(PickerStatus::Finished)
    }
}

/// Eject or replace a floppy once the user resolves any unsaved guest writes.
fn replace_floppy(
    session: &mut Session<'_>,
    window: &Window,
    replacement: Option<(PathBuf, FloppyDisk)>,
) -> io::Result<Option<Picker>> {
    if session.floppy_changed() {
        let (message, save, discard) = if replacement.is_some() {
            (
                "Save the floppy to a new image before replacing it?",
                "Save As and Replace",
                "Discard and Replace",
            )
        } else {
            (
                "Save the floppy to a new image before ejecting it?",
                "Save As and Eject",
                "Discard and Eject",
            )
        };
        let buttons = [
            CANCEL,
            ButtonData {
                text: discard,
                ..DISCARD_AND_QUIT
            },
            ButtonData {
                text: save,
                ..SAVE_AND_QUIT
            },
        ];
        match prompt(window, "Floppy has unsaved changes", message, &buttons)? {
            Some(id) if id == SAVE_AND_QUIT.button_id => {
                return Picker::save_floppy(session, window, AfterFloppySave::Replace(replacement))
                    .map(Some);
            }
            Some(id) if id == DISCARD_AND_QUIT.button_id => {}
            _ => return Ok(None),
        }
    }
    session.set_floppy(replacement);
    Ok(None)
}

/// Only a reset that replaces a modified Winchester needs confirmation.
fn can_reset(session: &Session<'_>, window: &Window) -> io::Result<bool> {
    if session.pending_disk.is_none() || !session.winchester_changed() {
        return Ok(true);
    }
    confirm_discard(
        window,
        "Winchester has unsaved changes",
        "Resetting with the selected image discards the writes made to the mounted Winchester.",
    )
}

fn confirm_discard(window: &Window, title: &str, message: &str) -> io::Result<bool> {
    let buttons = [
        CANCEL,
        ButtonData {
            text: "Discard changes",
            ..DISCARD_AND_QUIT
        },
    ];
    Ok(prompt(window, title, message, &buttons)? == Some(DISCARD_AND_QUIT.button_id))
}

const CANCEL: ButtonData<'static> = ButtonData {
    flags: MessageBoxButtonFlag::ESCAPEKEY_DEFAULT.union(MessageBoxButtonFlag::RETURNKEY_DEFAULT),
    button_id: 0,
    text: "Cancel",
};
const DISCARD_AND_QUIT: ButtonData<'static> = ButtonData {
    flags: MessageBoxButtonFlag::NOTHING,
    button_id: 1,
    text: "Discard and Quit",
};
const SAVE_AND_QUIT: ButtonData<'static> = ButtonData {
    flags: MessageBoxButtonFlag::NOTHING,
    button_id: 2,
    text: "Save As and Quit",
};

fn prompt(
    window: &Window,
    title: &str,
    message: &str,
    buttons: &[ButtonData<'_>],
) -> io::Result<Option<i32>> {
    let button = show_message_box(
        MessageBoxFlag::WARNING,
        buttons,
        title,
        message,
        window,
        None,
    )
    .map_err(sdl_error)?;
    Ok(match button {
        ClickedButton::CustomButton(button) => Some(button.button_id),
        ClickedButton::CloseButton => None,
    })
}

/// Choose a file operation before opening the native path picker.
fn capture_picker(window: &Window, port: PrinterPort) -> io::Result<Option<Picker>> {
    const NEW: ButtonData<'static> = ButtonData {
        flags: MessageBoxButtonFlag::NOTHING,
        button_id: 1,
        text: "New File",
    };
    const APPEND: ButtonData<'static> = ButtonData {
        button_id: 2,
        text: "Append",
        ..NEW
    };
    const OVERWRITE: ButtonData<'static> = ButtonData {
        button_id: 3,
        text: "Overwrite",
        ..NEW
    };
    let mode = match prompt(
        window,
        &format!("{} capture", port.label()),
        "Choose how to open the capture file.",
        &[CANCEL, NEW, APPEND, OVERWRITE],
    )? {
        Some(id) if id == NEW.button_id => CaptureMode::New,
        Some(id) if id == APPEND.button_id => CaptureMode::Append,
        Some(id) if id == OVERWRITE.button_id => CaptureMode::Overwrite,
        _ => return Ok(None),
    };
    Picker::open(window, FileChoice::Capture(port, mode)).map(Some)
}

/// Confirm truncating the selected file independently of the native picker.
fn confirm_capture_overwrite(window: &Window, path: &Path) -> io::Result<bool> {
    const OVERWRITE: ButtonData<'static> = ButtonData {
        text: "Overwrite",
        ..DISCARD_AND_QUIT
    };
    Ok(prompt(
        window,
        "Overwrite capture file?",
        &format!(
            "Starting this capture will replace the contents of {}.",
            path.display()
        ),
        &[CANCEL, OVERWRITE],
    )? == Some(OVERWRITE.button_id))
}

/// Configure the Serial Data endpoint, or cancel the current call.
fn configure_modem(session: &mut Session<'_>, window: &Window) -> io::Result<()> {
    const RAW: ButtonData<'static> = ButtonData {
        flags: MessageBoxButtonFlag::NOTHING,
        button_id: 1,
        text: "Raw TCP",
    };
    const TELNET: ButtonData<'static> = ButtonData {
        button_id: 2,
        text: "Telnet",
        ..RAW
    };
    const HANG_UP: ButtonData<'static> = ButtonData {
        button_id: 3,
        text: "Hang Up",
        ..RAW
    };
    const DISABLE: ButtonData<'static> = ButtonData {
        button_id: 4,
        text: "Disable",
        ..RAW
    };
    let mut buttons = vec![CANCEL, RAW, TELNET, DISABLE];
    let mode = session.modem.mode().label();
    let state = if session.modem.has_call() {
        buttons.push(HANG_UP);
        format!(
            "{mode} / {}. Changing the mode ends the call.",
            session.modem.status()
        )
    } else {
        format!("Current mode is {mode}.")
    };
    let message = format!("{state}\nDial with ATDThost:port from CP/M. The default port is 23.");
    let choice = prompt(window, "Serial Data modem", &message, &buttons)?;
    match choice {
        Some(id) if id == RAW.button_id => session.select_modem_mode(ModemMode::Raw),
        Some(id) if id == TELNET.button_id => session.select_modem_mode(ModemMode::Telnet),
        Some(id) if id == DISABLE.button_id => session.select_modem_mode(ModemMode::Off),
        Some(id) if id == HANG_UP.button_id => {
            session.modem.hang_up();
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(super) enum QuitAction {
    Stay,
    Save(Picker),
    Close,
}

/// Resolve unsaved media before closing. A requested automatic Winchester
/// export runs after the user accepts quitting or completes the save panels.
pub(super) fn request_quit(
    session: &Session<'_>,
    window: &Window,
    auto_export: bool,
) -> io::Result<QuitAction> {
    let floppy_changed = session.floppy_changed();
    let winchester_changed = session.winchester_changed() && !auto_export;
    let message = match (floppy_changed, winchester_changed) {
        (true, true) => {
            "The floppy and Winchester have unsaved changes. Save both to new images before quitting?"
        }
        (true, false) => "The floppy has unsaved changes. Save it to a new image before quitting?",
        (false, true) => {
            "The Winchester has unsaved changes. Save it to a new image before quitting?"
        }
        (false, false) => return Ok(QuitAction::Close),
    };
    let choice = prompt(
        window,
        "Unsaved disk changes",
        message,
        &[CANCEL, DISCARD_AND_QUIT, SAVE_AND_QUIT],
    )?;
    Ok(match choice {
        Some(id) if id == SAVE_AND_QUIT.button_id => {
            let panel = if floppy_changed {
                Picker::save_floppy(
                    session,
                    window,
                    AfterFloppySave::Quit {
                        save_winchester: winchester_changed,
                    },
                )?
            } else {
                Picker::open(window, FileChoice::SaveWinchester { quit: true })?
            };
            QuitAction::Save(panel)
        }
        Some(id) if id == DISCARD_AND_QUIT.button_id => QuitAction::Close,
        _ => QuitAction::Stay,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Monitor,
    Character,
    MountFloppy,
    Eject,
    SaveFloppy,
    NewFloppy,
    Winchester,
    SaveWinchester,
    NewWinchester,
    Capture(PrinterPort),
    Modem,
    Reset,
}

impl Action {
    const ALL: [Self; 13] = [
        Self::Monitor,
        Self::Character,
        Self::MountFloppy,
        Self::Eject,
        Self::SaveFloppy,
        Self::Winchester,
        Self::SaveWinchester,
        Self::Reset,
        Self::Capture(PrinterPort::Parallel),
        Self::Capture(PrinterPort::Serial),
        Self::NewFloppy,
        Self::NewWinchester,
        Self::Modem,
    ];

    fn button(self, width: f32) -> FRect {
        let (x, y, w) = match self {
            Self::Monitor => (18.0, 12.0, 108.0),
            Self::Character => (134.0, 12.0, 108.0),
            Self::MountFloppy => (250.0, 12.0, 156.0),
            Self::Eject => (414.0, 12.0, 72.0),
            Self::SaveFloppy => (494.0, 12.0, 144.0),
            Self::NewFloppy => (250.0, 50.0, 156.0),
            Self::Winchester => (646.0, 12.0, 132.0),
            Self::SaveWinchester => (786.0, 12.0, 96.0),
            Self::NewWinchester => (646.0, 50.0, 132.0),
            Self::Capture(PrinterPort::Parallel) => (18.0, 50.0, 224.0),
            Self::Capture(PrinterPort::Serial) => (414.0, 50.0, 224.0),
            Self::Modem => (786.0, 50.0, 188.0),
            Self::Reset => (width - 98.0, 12.0, 80.0),
        };
        FRect::new(x, y, w, 30.0)
    }

    fn enabled(self, session: &Session<'_>) -> bool {
        match self {
            Self::Eject => session.floppy_path.is_some(),
            Self::SaveFloppy => session.floppy().is_some(),
            Self::SaveWinchester => session.winchester().is_some(),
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
            Self::MountFloppy => {
                Picker::open(window, FileChoice::Floppy { create: false }).map(Some)
            }
            Self::SaveFloppy => {
                Picker::save_floppy(session, window, AfterFloppySave::KeepMounted).map(Some)
            }
            Self::NewFloppy => Picker::open(window, FileChoice::Floppy { create: true }).map(Some),
            Self::Winchester => {
                Picker::open(window, FileChoice::Winchester { create: false }).map(Some)
            }
            Self::SaveWinchester => {
                Picker::open(window, FileChoice::SaveWinchester { quit: false }).map(Some)
            }
            Self::NewWinchester => {
                Picker::open(window, FileChoice::Winchester { create: true }).map(Some)
            }
            Self::Capture(port) if session.capture(port).is_some() => {
                session.stop_capture(port).map(|()| None)
            }
            Self::Capture(port) => capture_picker(window, port),
            Self::Modem => configure_modem(session, window).map(|()| None),
            Self::Reset => can_reset(session, window).map(|confirmed| {
                if confirmed {
                    session.reset();
                }
                None
            }),
            Self::Eject => replace_floppy(session, window, None),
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

pub(super) fn report_error(window: &Window, error: io::Error) {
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

/// Report recoverable problems with saved paths once the GUI is available.
pub(super) fn report_startup_notices(window: &Window, notices: &[String]) {
    if notices.is_empty() {
        return;
    }
    let message = notices.join("\n\n");
    if show_simple_message_box(
        MessageBoxFlag::WARNING,
        "Kaypro 10 settings",
        &message,
        window,
    )
    .is_err()
    {
        eprintln!("{message}");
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
            Action::Character => ("Char ROM", Color::RGB(51, 60, 56)),
            Action::MountFloppy => ("Mount Floppy", Color::RGB(51, 60, 56)),
            Action::Eject => ("Eject", Color::RGB(51, 60, 56)),
            Action::SaveFloppy => ("Save Floppy", Color::RGB(51, 60, 56)),
            Action::NewFloppy => ("New Floppy", Color::RGB(51, 60, 56)),
            Action::Winchester => ("Winchester", Color::RGB(51, 60, 56)),
            Action::SaveWinchester => ("Save HD", Color::RGB(51, 60, 56)),
            Action::NewWinchester => ("New HD", Color::RGB(51, 60, 56)),
            Action::Capture(PrinterPort::Parallel)
                if session.capture(PrinterPort::Parallel).is_some() =>
            {
                ("Stop Parallel", Color::RGB(102, 67, 43))
            }
            Action::Capture(PrinterPort::Parallel) => ("Capture Parallel", Color::RGB(51, 60, 56)),
            Action::Capture(PrinterPort::Serial)
                if session.capture(PrinterPort::Serial).is_some() =>
            {
                ("Stop Serial", Color::RGB(102, 67, 43))
            }
            Action::Capture(PrinterPort::Serial) => ("Capture Serial", Color::RGB(51, 60, 56)),
            Action::Modem => {
                let fill = if session.modem.has_call() {
                    Color::RGB(42, 83, 55)
                } else {
                    Color::RGB(51, 60, 56)
                };
                (session.modem.button_label(), fill)
            }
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
            area.y + 9.0,
            color,
            label,
        )?;
    }

    let column = (width - 36.0) / 4.0;
    let color = Color::RGB(191, 205, 197);
    let boot = session.monitor.as_ref().map(|(path, _)| path.as_path());
    let character = session.character.as_ref().map(|(path, _)| path.as_path());
    for (index, (label, path)) in [
        ("BOOT", boot),
        ("CHAR", character),
        ("FLOPPY", session.floppy_path.as_deref()),
        ("HD", session.winchester_path.as_deref()),
    ]
    .into_iter()
    .enumerate()
    {
        let name = file_label(label, path, ((column - 8.0) / TEXT_CELL) as usize);
        text(
            canvas,
            dpi,
            18.0 + index as f32 * column,
            91.0,
            color,
            &name,
        )?;
    }
    let note = if !Action::Reset.enabled(session) {
        "Choose a boot ROM and character ROM to start."
    } else if session.machine.is_some() && session.pending_disk.is_some() {
        if session.rom_pending {
            "Reset to apply the selected ROMs and Winchester."
        } else {
            "Reset to apply the selected Winchester."
        }
    } else if session.rom_pending {
        "Reset to apply the selected ROMs."
    } else if session.winchester_changed() && session.floppy_changed() {
        "Floppy and Winchester have unsaved changes."
    } else if session.winchester_changed() {
        "Winchester has unsaved changes."
    } else if session.floppy_changed() {
        "Floppy has unsaved changes."
    } else if session.input.floppy.is_some() && session.machine.is_some() {
        "Floppy insertion scheduled."
    } else {
        ""
    };
    if !note.is_empty() {
        text(canvas, dpi, 18.0, 110.0, Color::RGB(250, 183, 109), note)?;
    }
    Ok(())
}

/// Show the active capture destinations beside the drive activity indicators.
pub(super) fn draw_capture_status(
    canvas: &mut Canvas<Window>,
    session: &Session<'_>,
    dpi: f32,
    width: f32,
    y: f32,
) -> io::Result<()> {
    let active = PrinterPort::ALL
        .into_iter()
        .filter_map(|port| session.capture(port).map(|capture| (port, capture)));
    let x = 442.0;
    let column = (width - x - 18.0) / active.clone().count().max(1) as f32;
    let capacity = ((column - 8.0) / TEXT_CELL) as usize;
    for (index, (port, capture)) in active.enumerate() {
        let label = match port {
            PrinterPort::Parallel => "PARALLEL",
            PrinterPort::Serial => "SERIAL",
        };
        let label = file_label(label, Some(capture.path()), capacity);
        text(
            canvas,
            dpi,
            x + index as f32 * column,
            y,
            Color::RGB(250, 183, 109),
            &label,
        )?;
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
    use kayproemu::rom::UNIVERSAL_ROM_SIZE;
    use kayproemu::winchester::IMAGE_BYTES as WINCHESTER_BYTES;

    #[test]
    fn captures_both_printers_and_leaves_modem_bytes_queued() {
        let directory = tempfile::tempdir().unwrap();
        let boot = directory.path().join("boot.u42");
        let character = directory.path().join("character.u31");
        let parallel = directory.path().join("parallel.prn");
        let serial = directory.path().join("serial.prn");
        let program = [
            0x3e, 0x0e, 0xd3, 0x00, 0xd3, 0x08, // Set both baud latches to 9600 baud.
            0x3e, 0x04, 0xd3, 0x06, 0xd3, 0x0e, // Select WR4 on both channels.
            0x3e, 0x44, 0xd3, 0x06, 0xd3, 0x0e, // Asynchronous 8N1 clock settings.
            0x3e, 0x05, 0xd3, 0x06, 0xd3, 0x0e, // Select WR5 on both channels.
            0x3e, 0x68, 0xd3, 0x06, 0xd3, 0x0e, // Enable eight-bit transmission.
            0x3e, b'M', 0xd3, 0x04, // Transmit a modem byte.
            0x3e, b'S', 0xd3, 0x0c, // Transmit a serial printer byte.
            0x3e, b'P', 0xd3, 0x18, // Load the parallel printer data latch.
            0x3e, 0x87, 0xd3, 0x14, // Strobe the parallel printer.
            0x76,
        ];
        let mut rom = [0; ROM_SIZE];
        rom[..program.len()].copy_from_slice(&program);
        std::fs::write(&boot, rom).unwrap();
        std::fs::write(&character, [0; ROM_SIZE]).unwrap();
        let options = Options::parse(
            [
                "--gui".into(),
                "--boot-rom".into(),
                boot.into_os_string(),
                "--character-rom".into(),
                character.into_os_string(),
            ]
            .into_iter(),
        )
        .unwrap();
        let mut notices = Vec::new();
        let preferences = Preferences::load(directory.path().join("settings.json"), &mut notices);
        let mut session = Session::new(&options, preferences, &mut notices).unwrap();
        session.captures[PrinterPort::Parallel as usize] = Some(
            PrinterCapture::open(PrinterPort::Parallel, parallel.clone(), CaptureMode::New)
                .unwrap(),
        );
        assert_eq!(
            session
                .check_capture_destination(&parallel, CaptureMode::Overwrite)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists,
        );
        session.captures[PrinterPort::Serial as usize] = Some(
            PrinterCapture::open(PrinterPort::Serial, serial.clone(), CaptureMode::New).unwrap(),
        );

        session.advance(500).unwrap();
        assert_eq!(std::fs::read(&parallel).unwrap(), b"P");
        assert!(std::fs::read(&serial).unwrap().is_empty()); // The SIO frame is still shifting out.
        session.advance(9_000).unwrap();
        assert_eq!(std::fs::read(&serial).unwrap(), b"S");
        session.stop_capture(PrinterPort::Serial).unwrap();
        assert!(session.capture(PrinterPort::Parallel).is_some());
        let machine = session.machine.as_mut().unwrap();
        assert_eq!(machine.serial().status(SerialPort::Modem) & 0x20, 0);
        assert_eq!(
            machine.serial_mut().take_transmitted(SerialPort::Modem),
            Some(b'M')
        );
    }

    #[test]
    fn save_as_preserves_an_existing_image_and_adopts_the_saved_copy() {
        let directory = tempfile::tempdir().unwrap();
        let settings = directory.path().join("settings.json");
        let original = directory.path().join("original.hd");
        let output = directory.path().join("saved.hd");
        let bytes = vec![0x42; WINCHESTER_BYTES];
        std::fs::write(&original, &bytes).unwrap();
        let mut notices = Vec::new();
        let options = Options::parse(["--gui".into()].into_iter()).unwrap();
        let preferences = Preferences::load(settings.clone(), &mut notices);
        let mut session = Session::new(&options, preferences, &mut notices).unwrap();
        let mut machine = Kaypro10::new(RomImages::new([0; ROM_SIZE], [0; ROM_SIZE]));
        machine.insert_hard_disk(WinchesterDisk::load(&original).unwrap());
        session.machine = Some(machine);
        session.select_winchester(original.clone()).unwrap();

        let error = session.save_winchester_as(original.clone()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(session.pending_disk.is_some());
        assert_eq!(std::fs::read(&original).unwrap(), bytes);

        session.save_winchester_as(output.clone()).unwrap();
        assert!(session.pending_disk.is_none());
        assert_eq!(session.winchester().unwrap().as_bytes(), bytes.as_slice());
        assert_eq!(std::fs::read(&output).unwrap(), bytes);
        let preferences = Preferences::load(settings, &mut notices);
        assert_eq!(preferences.selections.winchester, Some(output));
        assert!(notices.is_empty());
    }

    #[test]
    fn selections_survive_restart_and_replace_the_mounted_disk_on_reset() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let settings = root.join("settings.json");
        let boot = root.join("monitor ü.u42");
        let character = root.join("character.u31");
        let disk = root.join("first disk.hd");
        let replacement = root.join("second disk.hd");
        std::fs::write(&boot, [0; UNIVERSAL_ROM_SIZE]).unwrap();
        std::fs::write(&character, [0x42; ROM_SIZE]).unwrap();
        std::fs::write(&disk, vec![0x11; WINCHESTER_BYTES]).unwrap();
        std::fs::write(&replacement, vec![0x22; WINCHESTER_BYTES]).unwrap();

        let mut notices = Vec::new();
        let options = Options::parse(["--gui".into()].into_iter()).unwrap();
        {
            let preferences = Preferences::load(settings.clone(), &mut notices);
            let mut session = Session::new(&options, preferences, &mut notices).unwrap();
            assert!(session.machine.is_none());
            session
                .select_rom(FileChoice::Monitor, boot.clone())
                .unwrap();
            session
                .select_rom(FileChoice::Character, character.clone())
                .unwrap();
            session.select_winchester(disk.clone()).unwrap();
        }

        let preferences = Preferences::load(settings.clone(), &mut notices);
        assert_eq!(preferences.selections.boot_rom.as_ref(), Some(&boot));
        assert_eq!(
            preferences.selections.character_rom.as_ref(),
            Some(&character)
        );
        assert_eq!(preferences.selections.winchester.as_ref(), Some(&disk));
        let mut session = Session::new(&options, preferences, &mut notices).unwrap();
        assert!(notices.is_empty());
        let machine = session.machine.as_ref().unwrap();
        assert!(machine.uses_universal_board());
        assert_eq!(machine.video().character_rom()[0], 0x42);
        assert_eq!(session.winchester().unwrap().as_bytes()[0], 0x11);

        session.select_winchester(replacement.clone()).unwrap();
        assert!(session.select_winchester(boot.clone()).is_err());
        assert_eq!(session.winchester().unwrap().as_bytes()[0], 0x11);
        session.reset();
        assert_eq!(session.winchester().unwrap().as_bytes()[0], 0x22);
        assert!(session.pending_disk.is_none());

        let preferences = Preferences::load(settings.clone(), &mut notices);
        assert_eq!(
            preferences.selections.winchester.as_ref(),
            Some(&replacement)
        );
        let overrides = Options::parse(
            ["--gui".into(), "--hard-disk".into(), disk.into_os_string()].into_iter(),
        )
        .unwrap();
        let other_session = Session::new(&overrides, preferences, &mut notices).unwrap();
        assert_eq!(other_session.winchester().unwrap().as_bytes()[0], 0x11);

        std::fs::remove_file(&replacement).unwrap();
        let preferences = Preferences::load(settings, &mut notices);
        assert_eq!(
            preferences.selections.winchester.as_ref(),
            Some(&replacement)
        );
        let session = Session::new(&options, preferences, &mut notices).unwrap();
        assert!(session.machine.is_some());
        assert!(session.winchester().is_none());
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("second disk.hd"));
    }

    #[test]
    fn manual_floppy_selection_overrides_scheduled_insertion_and_can_be_ejected() {
        let options = Options::parse(["--gui".into()].into_iter()).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut notices = Vec::new();
        let preferences = Preferences::load(directory.path().join("settings.json"), &mut notices);
        let mut session = Session::new(&options, preferences, &mut notices).unwrap();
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
