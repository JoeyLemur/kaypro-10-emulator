//! SDL3 presentation and host input for the emulated Kaypro.

mod capture;
mod chrome;
mod controls;
mod modem;
mod preferences;
mod text;

use std::io;
use std::thread;
use std::time::{Duration, Instant};

use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Keycode, Mod};
use sdl3::mouse::MouseButton;
use sdl3::pixels::{Color, PixelFormat};
use sdl3::render::{BlendMode, Canvas, FRect, ScaleMode, Texture, TextureCreator, create_renderer};
use sdl3::video::{Window, WindowContext};

use kayproemu::machine::{BusDevice, BusOperation, BusTransfer, Kaypro10};
use kayproemu::serial::SerialPort;
use kayproemu::video::Video;

use crate::Options;
use chrome::Chrome;
use controls::{PickerStatus, QuitAction, Session};
use preferences::Preferences;
use text::Text;

const REFRESH_INTERVAL: Duration = Duration::from_nanos(16_666_667);
const MAX_CLOCK_STEP: Duration = Duration::from_millis(100);
const EDGE_NS: u128 = 125; // Two edges per 4 MHz T-state.
const ACCESS_HOLD_EDGES: u64 = 2_000_000; // Keep short transfers visible for 250 ms.
const DISPLAY_MARGIN: f32 = 24.0;
const PHOSPHOR: [u8; 4] = [143, 235, 174, 255];
const DIM_PHOSPHOR: [u8; 4] = [71, 129, 89, 255];

/// Run the 4 MHz machine and present the 6545 display on SDL's main thread.
pub(crate) fn run(options: &Options) -> io::Result<()> {
    let sdl = sdl3::init().map_err(sdl_error)?;
    let video = sdl.video().map_err(sdl_error)?;
    let mut notices = Vec::new();
    let path = sdl3::filesystem::get_pref_path("Kayproemu", "Kaypro 10")
        .map_err(sdl_error)?
        .join("settings.json");
    let preferences = Preferences::load(path, &mut notices);
    let mut session = Session::new(options, preferences, &mut notices)?;
    let mut window = video
        .window("Kaypro 10", 1040, 700)
        .position_centered()
        .resizable()
        .high_pixel_density()
        .build()
        .map_err(sdl_error)?;
    window
        .set_minimum_size(chrome::MIN_WIDTH, 350)
        .map_err(sdl_error)?;
    let mut canvas = create_renderer(window, None).map_err(sdl_error)?;
    video.text_input().start(canvas.window());
    let creator = canvas.texture_creator();
    let mut labels = Text::new(&creator)?;
    let mut texture = None;
    let mut events = sdl.event_pump().map_err(sdl_error)?;
    let mut picker = None;
    let mut auto_export = options.save_hard_disk.as_deref();
    let mut chrome = Chrome::default();
    let mut last_frame = Instant::now();
    let mut remainder = 0;

    controls::report_startup_notices(canvas.window(), &notices);
    'frames: loop {
        let mut skip_clock = picker.is_some();
        let mut wants_quit = false;
        for event in events.poll_iter() {
            if picker.is_some() || wants_quit {
                continue;
            }
            if close_requested(&event) {
                wants_quit = true;
                skip_clock = true;
                continue;
            }
            match event {
                Event::MouseMotion { x, y, .. } => {
                    let (_, point) = chrome::pointer_position(canvas.window(), x, y);
                    chrome.set_pointer(Some(point));
                }
                Event::Window {
                    win_event: WindowEvent::MouseLeave,
                    ..
                } => chrome.set_pointer(None),
                Event::Window {
                    win_event: WindowEvent::FocusLost,
                    ..
                } => chrome.close_menu(),
                Event::MouseButtonDown {
                    mouse_btn: MouseButton::Left,
                    x,
                    y,
                    ..
                } => {
                    let (width, point) = chrome::pointer_position(canvas.window(), x, y);
                    if let Some(action) = chrome.click(width, point, &session) {
                        picker = action.activate(&mut session, canvas.window());
                        skip_clock = true;
                    }
                }
                Event::KeyDown {
                    keycode: Some(key), ..
                } if chrome.menu_open() => {
                    if let Some(action) = chrome.menu_key(key, &session) {
                        picker = action.activate(&mut session, canvas.window());
                        skip_clock = true;
                    }
                }
                _ if chrome.menu_open() => {}
                _ => {
                    if let Some(machine) = &mut session.machine {
                        forward_keyboard(machine, event);
                    }
                }
            }
        }
        let mut quit_approved = false;
        if wants_quit {
            match controls::request_quit(&session, canvas.window(), auto_export.is_some()) {
                Ok(QuitAction::Close) => quit_approved = true,
                Ok(QuitAction::Stay) => {}
                Ok(QuitAction::Save(panel)) => picker = Some(panel),
                Err(error) => controls::report_error(canvas.window(), error),
            }
        }
        if let Some(panel) = picker.take() {
            match panel.complete(&mut session, canvas.window()) {
                PickerStatus::Active(panel) => picker = Some(panel),
                PickerStatus::Finished => {}
                PickerStatus::Quit => quit_approved = true,
            }
        }
        if quit_approved {
            let exported = auto_export
                .take()
                .map_or(Ok(()), |path| session.export_winchester(path))
                .and_then(|()| session.stop_captures());
            match exported {
                Ok(()) => break 'frames,
                Err(error) => controls::report_error(canvas.window(), error),
            }
        }

        let now = Instant::now();
        // Preserve partial clock periods and bound catch-up after a host stall.
        let nanoseconds = now
            .duration_since(last_frame)
            .min(MAX_CLOCK_STEP)
            .as_nanos()
            + remainder;
        last_frame = now;
        remainder = nanoseconds % EDGE_NS;
        if !skip_clock && let Err(error) = session.advance(nanoseconds / EDGE_NS) {
            controls::report_error(canvas.window(), error);
        }

        draw(
            &mut canvas,
            &creator,
            &mut texture,
            &mut labels,
            &session,
            &chrome,
        )?;
        thread::sleep(REFRESH_INTERVAL.saturating_sub(now.elapsed()));
    }
    Ok(())
}

/// Handle window closure and the macOS quit shortcut before guest input.
fn close_requested(event: &Event) -> bool {
    match event {
        Event::Quit { .. }
        | Event::Window {
            win_event: WindowEvent::CloseRequested,
            ..
        } => true,
        Event::KeyDown {
            keycode: Some(Keycode::Q),
            keymod,
            ..
        } => keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD),
        _ => false,
    }
}

/// Dispatch printable host text and control keys without a second console path.
fn forward_keyboard(machine: &mut Kaypro10, event: Event) {
    let serial = machine.serial_mut();
    match event {
        Event::TextInput { text, .. } => {
            for byte in text.bytes().filter(|byte| (b' '..=b'~').contains(byte)) {
                serial.queue_receive(SerialPort::Keyboard, byte);
            }
        }
        Event::KeyDown {
            keycode: Some(key),
            keymod,
            ..
        } => {
            if let Some(byte) = terminal_key(key, keymod) {
                serial.queue_receive(SerialPort::Keyboard, byte);
            }
        }
        _ => {}
    }
}

/// Translate the keys that SDL text-input events do not represent.
fn terminal_key(key: Keycode, modifiers: Mod) -> Option<u8> {
    if modifiers.intersects(Mod::LGUIMOD | Mod::RGUIMOD | Mod::LALTMOD | Mod::RALTMOD) {
        return None;
    }
    let control = modifiers.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
    match key {
        Keycode::Return | Keycode::KpEnter => Some(b'\r'),
        Keycode::Backspace | Keycode::Left => Some(0x08),
        Keycode::Tab => Some(b'\t'),
        Keycode::Down => Some(0x0a),
        Keycode::Up => Some(0x0b),
        Keycode::Right => Some(0x0c),
        Keycode::Escape => Some(0x1b),
        Keycode::Delete => Some(0x7f),
        Keycode::Space | Keycode::At if control => Some(0),
        _ if control => u8::try_from(key as u32)
            .ok()
            .filter(|byte| byte.is_ascii_lowercase() || (b'['..=b'_').contains(byte))
            .map(|byte| byte & 0x1f),
        _ => None,
    }
}

/// Last data transfer for each drive, independent of status register polling.
#[derive(Clone, Copy, Default)]
struct DiskActivity {
    floppy: Option<Access>,
    winchester: Option<Access>,
}

#[derive(Clone, Copy)]
struct Access {
    edge: u64,
    write: bool,
}

impl DiskActivity {
    fn observe(&mut self, transfer: BusTransfer) {
        if !matches!(
            transfer.operation,
            BusOperation::IoRead | BusOperation::IoWrite
        ) {
            return;
        }
        let slot = match transfer.device {
            BusDevice::Floppy if transfer.address & 3 == 3 => &mut self.floppy,
            BusDevice::Winchester if transfer.address & 7 == 0 => &mut self.winchester,
            _ => return,
        };
        *slot = Some(Access {
            edge: transfer.edge,
            write: transfer.operation == BusOperation::IoWrite,
        });
    }
}

/// Draw one complete host frame, with the disk status outside the guest raster.
fn draw<'a>(
    canvas: &mut Canvas<Window>,
    creator: &'a TextureCreator<WindowContext>,
    texture: &mut Option<Texture<'a>>,
    labels: &mut Text<'a>,
    session: &Session<'_>,
    chrome: &Chrome,
) -> io::Result<()> {
    if canvas.window().is_minimized() {
        return Ok(());
    }
    let (pixels_w, pixels_h) = canvas.output_size().map_err(sdl_error)?;
    if pixels_w == 0 || pixels_h == 0 {
        return Ok(());
    }
    let dpi = canvas.window().display_scale().max(1.0);
    let width = pixels_w as f32 / dpi;
    let height = pixels_h as f32 / dpi;
    canvas.set_scale(dpi, dpi).map_err(sdl_error)?;
    canvas.set_draw_color(Color::RGB(16, 20, 22));
    canvas.clear();

    let video = session.machine.as_ref().map(Kaypro10::video);
    if let Some((video, raster_w, raster_h)) = video.and_then(|video| {
        let timing = video.timing();
        let width = u32::from(timing.columns) * 8;
        let height = u32::from(timing.rows) * u32::from(timing.character_height);
        (width != 0 && height != 0).then_some((video, width, height))
    }) {
        if !texture.as_ref().is_some_and(|texture| {
            let size = texture.query();
            (size.width, size.height) == (raster_w, raster_h)
        }) {
            let mut raster = creator
                .create_texture_streaming(PixelFormat::RGBA32, raster_w, raster_h)
                .map_err(sdl_error)?;
            raster.set_scale_mode(ScaleMode::Linear);
            raster.set_blend_mode(BlendMode::None);
            *texture = Some(raster);
        }
        let raster = texture.as_mut().expect("visible raster has a texture");
        upload_display(raster, video)?;
        let area = fit_display(
            width,
            height - chrome::FOOTER_HEIGHT - chrome::HEADER_HEIGHT,
            raster_w,
            raster_h,
        );
        canvas.set_draw_color(Color::RGB(42, 49, 45));
        canvas.draw_rect(area).map_err(sdl_error)?;
        canvas.copy(raster, None, area).map_err(sdl_error)?;
    }
    chrome.draw(canvas, labels, session, width, height, dpi)?;
    if !canvas.present() {
        return Err(sdl_error(sdl3::get_error()));
    }
    Ok(())
}

/// Center an aspect-preserving raster between the toolbar and status bar.
fn fit_display(width: f32, height: f32, raster_w: u32, raster_h: u32) -> FRect {
    let scale = (((width - 2.0 * DISPLAY_MARGIN) / raster_w as f32)
        .min((height - 2.0 * DISPLAY_MARGIN) / raster_h as f32))
    .max(0.0);
    let fitted_w = raster_w as f32 * scale;
    let fitted_h = raster_h as f32 * scale;
    FRect::new(
        (width - fitted_w) / 2.0,
        chrome::HEADER_HEIGHT + (height - fitted_h) / 2.0,
        fitted_w,
        fitted_h,
    )
}

/// Expand the video board's EPROM dots into the streaming RGBA texture.
fn upload_display(texture: &mut Texture<'_>, video: &Video) -> io::Result<()> {
    texture
        .with_lock(None, |pixels, pitch| {
            pixels.fill(0);
            video.visit_display(|line, column, dots, half| {
                let start = usize::from(line) * pitch + usize::from(column) * 32;
                let on = if half { DIM_PHOSPHOR } else { PHOSPHOR };
                let (cell, _) = pixels[start..start + 32].as_chunks_mut::<4>();
                for (dot, pixel) in cell.iter_mut().enumerate() {
                    if dots & (0x80 >> dot) != 0 {
                        *pixel = on;
                    }
                }
            });
        })
        .map_err(sdl_error)
}

/// Use distinct labels as well as color for mounted, empty and busy drives.
fn drive_status(mounted: bool, access: Option<Access>, now: u64) -> (&'static str, Color) {
    if !mounted {
        return ("EMPTY", Color::RGB(128, 141, 134));
    }
    match access.filter(|access| now - access.edge < ACCESS_HOLD_EDGES) {
        Some(Access { write: true, .. }) => ("WRITE", Color::RGB(250, 183, 109)),
        Some(_) => ("READ", Color::RGB(143, 235, 174)),
        None => ("IDLE", Color::RGB(158, 175, 164)),
    }
}

fn sdl_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!("SDL3: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printable_keys_use_text_input_and_control_keys_use_keydown() {
        assert_eq!(terminal_key(Keycode::C, Mod::NOMOD), None);
        assert_eq!(terminal_key(Keycode::C, Mod::LCTRLMOD), Some(0x03));
        assert_eq!(terminal_key(Keycode::C, Mod::LGUIMOD), None);
        assert_eq!(terminal_key(Keycode::Return, Mod::NOMOD), Some(b'\r'));
        assert_eq!(terminal_key(Keycode::Backspace, Mod::NOMOD), Some(0x08));
        assert_eq!(terminal_key(Keycode::Escape, Mod::NOMOD), Some(0x1b));
    }

    #[test]
    fn drive_lights_hold_data_activity_without_following_status_polls() {
        let mut activity = DiskActivity::default();
        let mut transfer = BusTransfer {
            edge: 100,
            operation: BusOperation::IoRead,
            device: BusDevice::Floppy,
            address: 0x10,
            data: 0,
            wait_states: 0,
        };
        activity.observe(transfer);
        assert_eq!(drive_status(true, activity.floppy, 100).0, "IDLE");
        transfer.address = 0x13;
        activity.observe(transfer);
        assert_eq!(drive_status(true, activity.floppy, 200).0, "READ");
        assert_eq!(
            drive_status(true, activity.floppy, 100 + ACCESS_HOLD_EDGES).0,
            "IDLE"
        );
        transfer.operation = BusOperation::IoWrite;
        transfer.address = 0x80;
        transfer.device = BusDevice::Winchester;
        activity.observe(transfer);
        assert_eq!(drive_status(true, activity.winchester, 200).0, "WRITE");
        assert_eq!(drive_status(false, activity.winchester, 200).0, "EMPTY");
    }
}
