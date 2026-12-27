//! Antialiased host UI labels rendered at the SDL drawable's pixel density.

use std::borrow::Cow;
use std::collections::{HashMap, hash_map::Entry};
use std::io;

use fontdue::{Font, FontSettings};
use sdl3::pixels::{Color, PixelFormat};
use sdl3::render::{BlendMode, Canvas, FRect, Texture, TextureCreator};
use sdl3::video::{Window, WindowContext};

use super::sdl_error;

const CACHE_LIMIT: usize = 192;
const PADDING: u32 = 2;

#[derive(Clone, Copy)]
pub(super) enum Style {
    Label,
    Control,
    Detail,
    Heading,
}

impl Style {
    fn points(self) -> f32 {
        match self {
            Self::Label | Self::Control => 14.0,
            Self::Detail => 12.0,
            Self::Heading => 20.0,
        }
    }

    fn medium(self) -> bool {
        matches!(self, Self::Control | Self::Heading)
    }
}

#[derive(PartialEq, Eq, Hash)]
struct LabelKey {
    text: String,
    pixels: u16,
    medium: bool,
}

/// Cache label textures at physical sizes while laying them out in window points.
pub(super) struct Text<'a> {
    creator: &'a TextureCreator<WindowContext>,
    regular: Font,
    medium: Font,
    labels: HashMap<LabelKey, Texture<'a>>,
}

impl<'a> Text<'a> {
    pub(super) fn new(creator: &'a TextureCreator<WindowContext>) -> io::Result<Self> {
        let regular = Font::from_bytes(
            include_bytes!("../../assets/fonts/Inter-Regular.ttf") as &[u8],
            FontSettings::default(),
        )
        .map_err(io::Error::other)?;
        let medium = Font::from_bytes(
            include_bytes!("../../assets/fonts/Inter-Medium.ttf") as &[u8],
            FontSettings::default(),
        )
        .map_err(io::Error::other)?;
        Ok(Self {
            creator,
            regular,
            medium,
            labels: HashMap::new(),
        })
    }

    /// Recreate label textures on demand after SDL resets the render device.
    pub(super) fn clear_textures(&mut self) {
        self.labels.clear();
    }

    fn face(&self, medium: bool) -> &Font {
        if medium { &self.medium } else { &self.regular }
    }

    /// Measure a label using the same rounded physical font size used to draw it.
    pub(super) fn width(&self, value: &str, style: Style, dpi: f32) -> f32 {
        let font = self.face(style.medium());
        let pixels = (style.points() * dpi).round();
        advances(font, value, pixels) / dpi
    }

    /// Elide a long label by measured width rather than by the number of bytes.
    pub(super) fn fit<'s>(
        &self,
        value: &'s str,
        style: Style,
        dpi: f32,
        width: f32,
    ) -> Cow<'s, str> {
        let font = self.face(style.medium());
        let pixels = (style.points() * dpi).round();
        let limit = width * dpi;
        if advances(font, value, pixels) <= limit {
            return Cow::Borrowed(value);
        }
        let ellipsis = font.metrics('…', pixels).advance_width;
        if limit < ellipsis {
            return Cow::Borrowed("");
        }
        let mut end = 0;
        let mut advance = ellipsis;
        for (index, character) in value.char_indices() {
            advance += font.metrics(character, pixels).advance_width;
            if advance > limit {
                break;
            }
            end = index + character.len_utf8();
        }
        Cow::Owned(format!("{}…", &value[..end]))
    }

    /// Draw a label with its left edge at x and its line box centered at y.
    pub(super) fn draw(
        &mut self,
        canvas: &mut Canvas<Window>,
        value: &str,
        style: Style,
        color: Color,
        (x, y): (f32, f32),
        dpi: f32,
    ) -> io::Result<()> {
        if value.is_empty() {
            return Ok(());
        }
        let key = LabelKey {
            text: value.to_owned(),
            pixels: (style.points() * dpi).round() as u16,
            medium: style.medium(),
        };
        if self.labels.len() >= CACHE_LIMIT && !self.labels.contains_key(&key) {
            self.labels.clear();
        }
        let texture = match self.labels.entry(key) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let font = if entry.key().medium {
                    &self.medium
                } else {
                    &self.regular
                };
                let texture = rasterize(self.creator, font, entry.key())?;
                entry.insert(texture)
            }
        };
        let dimensions = texture.query();
        texture.set_color_mod(color.r, color.g, color.b);
        let area = FRect::new(
            ((x * dpi).round() - PADDING as f32) / dpi,
            (y * dpi - dimensions.height as f32 / 2.0).round() / dpi,
            dimensions.width as f32 / dpi,
            dimensions.height as f32 / dpi,
        );
        canvas.copy(texture, None, area).map_err(sdl_error)
    }
}

fn advances(font: &Font, value: &str, size: f32) -> f32 {
    value
        .chars()
        .map(|c| font.metrics(c, size).advance_width)
        .sum()
}

/// Build a white alpha mask so SDL can tint a cached label for each UI state.
fn rasterize<'a>(
    creator: &'a TextureCreator<WindowContext>,
    font: &Font,
    key: &LabelKey,
) -> io::Result<Texture<'a>> {
    let size = f32::from(key.pixels);
    let line = font
        .horizontal_line_metrics(size)
        .ok_or_else(|| io::Error::other("GUI font has no line metrics"))?;
    let width = advances(font, &key.text, size).ceil() as u32 + 2 * PADDING;
    let height = (line.ascent - line.descent).ceil() as u32 + 2 * PADDING;
    let baseline = line.ascent.ceil() as i32 + PADDING as i32;
    let mut pixels = vec![255; (width * height * 4) as usize];
    for alpha in pixels.iter_mut().skip(3).step_by(4) {
        *alpha = 0;
    }
    let mut pen = PADDING as f32;
    for character in key.text.chars() {
        let (metrics, coverage) = font.rasterize(character, size);
        let left = pen.round() as i32 + metrics.xmin;
        let top = baseline - metrics.ymin - metrics.height as i32;
        for (index, alpha) in coverage.into_iter().enumerate() {
            let x = (left + (index % metrics.width) as i32) as u32;
            let y = (top + (index / metrics.width) as i32) as u32;
            if x < width && y < height {
                let mask = &mut pixels[((y * width + x) * 4 + 3) as usize];
                *mask = (*mask).max(alpha);
            }
        }
        pen += metrics.advance_width;
    }
    let mut texture = creator
        .create_texture_static(PixelFormat::RGBA32, width, height)
        .map_err(sdl_error)?;
    texture
        .update(None, &pixels, width as usize * 4)
        .map_err(sdl_error)?;
    texture.set_blend_mode(BlendMode::Blend);
    Ok(texture)
}
