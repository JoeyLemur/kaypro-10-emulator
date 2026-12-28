//! Compact menus and peripheral status around the emulated display.

use std::borrow::Cow;
use std::io;
use std::path::Path;

use sdl3::keyboard::Keycode;
use sdl3::pixels::Color;
use sdl3::render::{Canvas, FRect};
use sdl3::video::Window;

use super::capture::PrinterPort;
use super::controls::{Action, ControlStatus, Session};
use super::text::{Style, Text};
use super::{Access, drive_status, sdl_error};

pub(super) const HEADER_HEIGHT: f32 = 54.0;
pub(super) const FOOTER_HEIGHT: f32 = 38.0;
pub(super) const MIN_WIDTH: u32 = 668;

const SIDE: f32 = 16.0;
const MENU_PAD: f32 = 6.0;
const MENU_WIDTH: f32 = 290.0;
const CHROME: Color = Color::RGB(26, 32, 35);
const BORDER: Color = Color::RGB(55, 65, 69);
const TEXT: Color = Color::RGB(235, 241, 239);
const MUTED: Color = Color::RGB(164, 179, 183);
const DISABLED: Color = Color::RGB(114, 127, 130);
const HIGHLIGHT: Color = Color::RGB(49, 61, 64);
const POSITIVE: Color = Color::RGB(153, 218, 176);
const NOTICE: Color = Color::RGB(230, 182, 126);

type Point = (f32, f32);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Machine,
    Floppy,
    Winchester,
    Capture,
}

struct Item<'a> {
    label: &'static str,
    action: Action,
    path: Option<&'a Path>,
}

impl Item<'_> {
    fn height(&self) -> f32 {
        if self.path.is_some() { 48.0 } else { 34.0 }
    }
}

impl Menu {
    fn items(self, status: ControlStatus<'_>) -> Vec<Item<'_>> {
        use Action::*;
        let item = |label, action, path| Item {
            label,
            action,
            path,
        };
        match self {
            Self::Machine => vec![
                item("Boot ROM…", Monitor, status.boot_rom),
                item("Character ROM…", Character, status.character_rom),
                item(
                    if status.keyclick {
                        "Keyclick: On"
                    } else {
                        "Keyclick: Off"
                    },
                    ToggleKeyclick,
                    None,
                ),
            ],
            Self::Floppy => vec![
                item("Mount image…", MountFloppy, status.floppy),
                item("Eject", Eject, None),
                item("New blank image…", NewFloppy, None),
                item("Save as…", SaveFloppy, None),
            ],
            Self::Winchester => vec![
                item("Select image…", Winchester, status.winchester),
                item("New blank image…", NewWinchester, None),
                item("Save as…", SaveWinchester, None),
            ],
            Self::Capture => PrinterPort::ALL
                .into_iter()
                .map(|port| {
                    let path = status.captures[port as usize];
                    let label = match (port, path.is_some()) {
                        (PrinterPort::Parallel, false) => "Capture parallel printer…",
                        (PrinterPort::Parallel, true) => "Stop parallel capture",
                        (PrinterPort::Serial, false) => "Capture serial printer…",
                        (PrinterPort::Serial, true) => "Stop serial capture",
                    };
                    item(label, Capture(port), path)
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Group(Menu),
    Modem,
    Reset,
}

impl Target {
    const ALL: [Self; 6] = [
        Self::Group(Menu::Machine),
        Self::Group(Menu::Floppy),
        Self::Group(Menu::Winchester),
        Self::Group(Menu::Capture),
        Self::Modem,
        Self::Reset,
    ];

    fn area(self, width: f32) -> FRect {
        let (x, w) = match self {
            Self::Group(Menu::Machine) => (SIDE, 96.0),
            Self::Group(Menu::Floppy) => (116.0, 88.0),
            Self::Group(Menu::Winchester) => (208.0, 120.0),
            Self::Group(Menu::Capture) => (332.0, 100.0),
            Self::Modem => (436.0, 120.0),
            Self::Reset => (width - SIDE - 94.0, 94.0),
        };
        FRect::new(x, 10.0, w, 34.0)
    }
}

struct Dropdown {
    menu: Menu,
    selected: Option<usize>,
}

/// Tracks the menu interaction independently of the guest keyboard.
#[derive(Default)]
pub(super) struct Chrome {
    dropdown: Option<Dropdown>,
    pointer: Option<Point>,
}

impl Chrome {
    pub(super) fn set_pointer(&mut self, point: Option<Point>) {
        self.pointer = point;
        if let Some(dropdown) = self.dropdown.as_mut() {
            dropdown.selected = None;
        }
    }

    pub(super) fn close_menu(&mut self) {
        self.dropdown = None;
    }

    pub(super) fn menu_open(&self) -> bool {
        self.dropdown.is_some()
    }

    pub(super) fn click(
        &mut self,
        width: f32,
        point: Point,
        session: &Session<'_>,
    ) -> Option<Action> {
        self.set_pointer(Some(point));
        let previous = self.dropdown.take();
        if let Some(target) = Target::ALL
            .into_iter()
            .find(|target| contains(target.area(width), point))
        {
            return match target {
                Target::Group(menu) => {
                    if previous.is_none_or(|open| open.menu != menu) {
                        self.dropdown = Some(Dropdown {
                            menu,
                            selected: None,
                        });
                    }
                    None
                }
                Target::Modem => Some(Action::Modem),
                Target::Reset => Action::Reset.enabled(session).then_some(Action::Reset),
            };
        }
        if let Some(open) = previous {
            let items = open.menu.items(session.control_status());
            let bounds = popup_area(open.menu, &items, width);
            if let Some(index) =
                (0..items.len()).find(|&index| contains(row_area(bounds, &items, index), point))
            {
                let action = items[index].action;
                if action.enabled(session) {
                    return Some(action);
                }
                self.dropdown = Some(open);
            }
        }
        None
    }

    /// Handle navigation while a menu owns keyboard focus.
    pub(super) fn menu_key(&mut self, key: Keycode, session: &Session<'_>) -> Option<Action> {
        let dropdown = self.dropdown.as_mut()?;
        let items = dropdown.menu.items(session.control_status());
        match key {
            Keycode::Escape => self.close_menu(),
            Keycode::Down | Keycode::Up => {
                let length = items.len();
                let (initial, step) = if key == Keycode::Down {
                    (length - 1, 1)
                } else {
                    (0, length - 1)
                };
                let start = dropdown.selected.unwrap_or(initial);
                dropdown.selected = (1..=length)
                    .map(|offset| (start + offset * step) % length)
                    .find(|&index| items[index].action.enabled(session));
                self.pointer = None;
            }
            Keycode::Return | Keycode::KpEnter => {
                let selected = dropdown
                    .selected
                    .or_else(|| items.iter().position(|item| item.action.enabled(session)));
                if let Some(index) = selected {
                    let action = items[index].action;
                    self.close_menu();
                    return Some(action);
                }
            }
            _ => {}
        }
        None
    }

    /// Draw the header and status around the viewport, then overlay the open menu.
    pub(super) fn draw(
        &self,
        canvas: &mut Canvas<Window>,
        text: &mut Text<'_>,
        session: &Session<'_>,
        width: f32,
        height: f32,
        dpi: f32,
    ) -> io::Result<()> {
        let status = session.control_status();
        self.draw_header(canvas, text, session, &status, width, dpi)?;
        let footer = height - FOOTER_HEIGHT;
        draw_footer(canvas, text, session, &status, width, footer, dpi)?;
        if session.machine.is_none() {
            let ready = Action::Reset.enabled(session);
            let message = if ready {
                "Ready to start"
            } else {
                "Choose your ROMs"
            };
            let instruction = if ready {
                "Select Start to boot with the selected ROMs."
            } else {
                "Open Machine to select the boot and character ROMs."
            };
            let center = (HEADER_HEIGHT + footer) / 2.0;
            text.draw(
                canvas,
                message,
                Style::Heading,
                TEXT,
                (
                    (width - text.width(message, Style::Heading, dpi)) / 2.0,
                    center - 14.0,
                ),
                dpi,
            )?;
            text.draw(
                canvas,
                instruction,
                Style::Label,
                MUTED,
                (
                    (width - text.width(instruction, Style::Label, dpi)) / 2.0,
                    center + 16.0,
                ),
                dpi,
            )?;
        }
        if let Some(open) = &self.dropdown {
            self.draw_dropdown(canvas, text, session, open, width, dpi)?;
        }
        Ok(())
    }

    fn draw_header(
        &self,
        canvas: &mut Canvas<Window>,
        text: &mut Text<'_>,
        session: &Session<'_>,
        status: &ControlStatus<'_>,
        width: f32,
        dpi: f32,
    ) -> io::Result<()> {
        fill(canvas, FRect::new(0.0, 0.0, width, HEADER_HEIGHT), CHROME)?;
        fill(
            canvas,
            FRect::new(0.0, HEADER_HEIGHT - 1.0, width, 1.0),
            BORDER,
        )?;
        for target in Target::ALL {
            let area = target.area(width);
            let open = self
                .dropdown
                .as_ref()
                .is_some_and(|dropdown| target == Target::Group(dropdown.menu));
            let hovered = self.pointer.is_some_and(|point| contains(area, point));
            let enabled = target != Target::Reset || Action::Reset.enabled(session);
            let label = match target {
                Target::Group(Menu::Machine) => "Machine",
                Target::Group(Menu::Floppy) => "Floppy",
                Target::Group(Menu::Winchester) => "Winchester",
                Target::Group(Menu::Capture) => "Capture",
                Target::Modem => status.modem_label,
                Target::Reset if session.machine.is_none() => "Start",
                Target::Reset if status.reset_pending => "Apply reset",
                Target::Reset => "Reset",
            };
            let color = if !enabled {
                DISABLED
            } else if target == Target::Modem && status.modem_active {
                POSITIVE
            } else {
                TEXT
            };
            if target == Target::Reset {
                let background = if !enabled {
                    Color::RGB(38, 46, 48)
                } else if hovered {
                    Color::RGB(60, 105, 85)
                } else {
                    Color::RGB(43, 82, 67)
                };
                fill(canvas, area, background)?;
            } else if open || hovered {
                fill(canvas, area, HIGHLIGHT)?;
            }
            let group = matches!(target, Target::Group(_));
            let available = area.w - if group { 32.0 } else { 8.0 };
            let label = text.fit(label, Style::Control, dpi, available);
            let label_width = text.width(&label, Style::Control, dpi);
            let x = if group {
                area.x + 10.0
            } else {
                area.x + (area.w - label_width) / 2.0
            };
            let y = area.y + area.h / 2.0;
            text.draw(canvas, &label, Style::Control, color, (x, y), dpi)?;
            if group {
                let x = area.x + area.w - 14.0;
                canvas.set_draw_color(MUTED);
                canvas
                    .draw_line((x - 3.0, y - 1.0), (x, y + 2.0))
                    .map_err(sdl_error)?;
                canvas
                    .draw_line((x, y + 2.0), (x + 3.0, y - 1.0))
                    .map_err(sdl_error)?;
            }
        }
        Ok(())
    }

    fn draw_dropdown(
        &self,
        canvas: &mut Canvas<Window>,
        text: &mut Text<'_>,
        session: &Session<'_>,
        open: &Dropdown,
        width: f32,
        dpi: f32,
    ) -> io::Result<()> {
        let items = open.menu.items(session.control_status());
        let bounds = popup_area(open.menu, &items, width);
        fill(canvas, bounds, Color::RGB(33, 40, 43))?;
        canvas.set_draw_color(BORDER);
        canvas.draw_rect(bounds).map_err(sdl_error)?;
        for (index, item) in items.iter().enumerate() {
            let area = row_area(bounds, &items, index);
            let enabled = item.action.enabled(session);
            if enabled
                && (open.selected == Some(index)
                    || self.pointer.is_some_and(|point| contains(area, point)))
            {
                fill(canvas, area, HIGHLIGHT)?;
            }
            let x = area.x + 10.0;
            let y = area.y
                + if item.path.is_some() {
                    15.0
                } else {
                    area.h / 2.0
                };
            text.draw(
                canvas,
                item.label,
                Style::Label,
                if enabled { TEXT } else { DISABLED },
                (x, y),
                dpi,
            )?;
            if let Some(path) = item.path {
                let name = filename(path);
                let name = text.fit(&name, Style::Detail, dpi, area.w - 20.0);
                text.draw(canvas, &name, Style::Detail, MUTED, (x, area.y + 33.0), dpi)?;
            }
        }
        Ok(())
    }
}

fn popup_area(menu: Menu, items: &[Item<'_>], width: f32) -> FRect {
    let x = Target::Group(menu)
        .area(width)
        .x
        .min(width - SIDE - MENU_WIDTH);
    let height = items.iter().map(Item::height).sum::<f32>() + 2.0 * MENU_PAD;
    FRect::new(x, HEADER_HEIGHT - 5.0, MENU_WIDTH, height)
}

fn row_area(popup: FRect, items: &[Item<'_>], index: usize) -> FRect {
    let y = popup.y + MENU_PAD + items[..index].iter().map(Item::height).sum::<f32>();
    FRect::new(
        popup.x + MENU_PAD,
        y,
        popup.w - 2.0 * MENU_PAD,
        items[index].height(),
    )
}

/// Map SDL window coordinates to the same units used to draw the chrome.
pub(super) fn pointer_position(window: &Window, x: f32, y: f32) -> (f32, Point) {
    let (width, height) = window.size();
    let (pixels_w, pixels_h) = window.size_in_pixels();
    let dpi = window.display_scale().max(1.0);
    let logical_w = pixels_w as f32 / dpi;
    let logical_h = pixels_h as f32 / dpi;
    (
        logical_w,
        (
            x * logical_w / width.max(1) as f32,
            y * logical_h / height.max(1) as f32,
        ),
    )
}

fn contains(area: FRect, (x, y): Point) -> bool {
    (area.x..area.x + area.w).contains(&x) && (area.y..area.y + area.h).contains(&y)
}

fn fill(canvas: &mut Canvas<Window>, area: FRect, color: Color) -> io::Result<()> {
    canvas.set_draw_color(color);
    canvas.fill_rect(area).map_err(sdl_error)
}

fn filename(path: &Path) -> Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

struct Drive<'a> {
    name: &'static str,
    path: Option<&'a Path>,
    mounted: bool,
    pending: Option<&'static str>,
    changed: bool,
    access: Option<Access>,
}

impl Drive<'_> {
    fn draw(
        &self,
        canvas: &mut Canvas<Window>,
        text: &mut Text<'_>,
        (x, y): Point,
        width: f32,
        dpi: f32,
        edge: u64,
    ) -> io::Result<()> {
        let (activity, color) = drive_status(self.mounted, self.access, edge);
        let busy = activity.is_some();
        let detail = if let Some(label) = activity.or(self.pending) {
            Cow::Borrowed(label)
        } else {
            match self.path {
                Some(path) if self.changed => Cow::Owned(format!("{} *", filename(path))),
                Some(path) => filename(path),
                None => Cow::Borrowed("Empty"),
            }
        };
        let color = if self.changed && !busy { NOTICE } else { color };
        fill(canvas, FRect::new(x, y - 2.5, 5.0, 5.0), color)?;
        let name_x = x + 13.0;
        text.draw(canvas, self.name, Style::Control, TEXT, (name_x, y), dpi)?;
        let detail_x = name_x + text.width(self.name, Style::Control, dpi) + 9.0;
        let detail = text.fit(&detail, Style::Detail, dpi, width - (detail_x - x));
        text.draw(
            canvas,
            &detail,
            Style::Detail,
            if busy || self.changed { color } else { MUTED },
            (detail_x, y),
            dpi,
        )
    }
}

fn draw_footer(
    canvas: &mut Canvas<Window>,
    text: &mut Text<'_>,
    session: &Session<'_>,
    status: &ControlStatus<'_>,
    width: f32,
    top: f32,
    dpi: f32,
) -> io::Result<()> {
    fill(canvas, FRect::new(0.0, top, width, FOOTER_HEIGHT), CHROME)?;
    fill(canvas, FRect::new(0.0, top, width, 1.0), BORDER)?;
    let edge = session
        .machine
        .as_ref()
        .map_or(0, kaypro_10_emulator::machine::Kaypro10::elapsed_edges);
    let capture_label = match status.captures {
        [Some(_), Some(_)] => Some(Cow::Borrowed("Parallel + serial")),
        [Some(path), None] | [None, Some(path)] => Some(filename(path)),
        [None, None] => None,
    };
    let column = (width - SIDE * 2.0) / if capture_label.is_some() { 3.0 } else { 2.0 };
    let y = top + FOOTER_HEIGHT / 2.0;
    let drives = [
        Drive {
            name: "Floppy",
            path: status.floppy,
            mounted: status.floppy_mounted,
            pending: status.floppy_scheduled.then_some("Scheduled"),
            changed: status.floppy_changed,
            access: session.activity.floppy,
        },
        Drive {
            name: "Winchester",
            path: status.winchester,
            mounted: status.winchester_mounted,
            pending: status
                .winchester_pending
                .then_some(if session.machine.is_some() {
                    "Reset to mount"
                } else {
                    "Ready to mount"
                }),
            changed: status.winchester_changed,
            access: session.activity.winchester,
        },
    ];
    for (index, drive) in drives.iter().enumerate() {
        drive.draw(
            canvas,
            text,
            (SIDE + index as f32 * column, y),
            column - 12.0,
            dpi,
            edge,
        )?;
    }
    if let Some(detail) = capture_label {
        let x = SIDE + 2.0 * column;
        fill(canvas, FRect::new(x, y - 2.5, 5.0, 5.0), NOTICE)?;
        text.draw(canvas, "Capture", Style::Control, TEXT, (x + 13.0, y), dpi)?;
        let detail_x = x + 22.0 + text.width("Capture", Style::Control, dpi);
        let detail = text.fit(&detail, Style::Detail, dpi, width - SIDE - detail_x);
        text.draw(canvas, &detail, Style::Detail, NOTICE, (detail_x, y), dpi)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::preferences::Preferences;
    use super::*;
    use crate::Options;

    #[test]
    fn menus_keep_actions_reachable_at_minimum_width() {
        let directory = tempfile::tempdir().unwrap();
        let options = Options::parse(["--gui".into()].into_iter()).unwrap();
        let mut notices = Vec::new();
        let preferences = Preferences::load(directory.path().join("settings.json"), &mut notices);
        let session = Session::new(&options, preferences, &mut notices).unwrap();
        let status = session.control_status();
        let width = MIN_WIDTH as f32;
        let mut chrome = Chrome::default();
        for target in Target::ALL {
            let header = target.area(width);
            assert!(header.x + header.w <= width - SIDE);
            let Target::Group(menu) = target else {
                continue;
            };
            let items = menu.items(session.control_status());
            let popup = popup_area(menu, &items, width);
            assert!(popup.x + popup.w <= width - SIDE);
            for (index, item) in items.iter().enumerate() {
                assert!(
                    chrome
                        .click(width, (header.x + 5.0, header.y + 10.0), &session)
                        .is_none()
                );
                assert!(chrome.menu_open());
                let row = row_area(popup, &items, index);
                let selected = chrome.click(width, (row.x + 5.0, row.y + 10.0), &session);
                assert!(selected == item.action.enabled(&session).then_some(item.action));
                chrome.close_menu();
            }
        }
        assert!(status.boot_rom.is_none());
        chrome.click(width, (36.0, 27.0), &session);
        chrome.menu_key(Keycode::Down, &session);
        chrome.menu_key(Keycode::Down, &session);
        assert!(chrome.menu_key(Keycode::Return, &session) == Some(Action::Character));
        assert!(!chrome.menu_open());
    }
}
