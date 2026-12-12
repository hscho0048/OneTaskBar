//! The colours of a widget's tile (`WidgetTiles.cpp` TileScheme, C# TileScheme): glass widgets take theirs from the
//! wallpaper (a deep shade of its own hue on a bright picture, a pale one on a dark one), plain cards are the light or
//! dark card, the weather is navy with white words, and a widget given its own colour has white words.

use otb_core::Color;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileScheme {
    pub ink: Color,
    pub muted: Color,
    pub track: Color,
    pub fill: Color,
    pub surface: Color,
    pub navy: bool,
    /// Tinted from the wallpaper: one colour everywhere (no green / red levels).
    pub monochrome: bool,
    /// The widget's own colour behind white words.
    pub coloured: bool,
}

fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn hex(value: u32) -> Color {
    crate::catalog::rgb(value, 1.0)
}

/// HSL (hue in degrees) to a colour.
fn from_hsl(h: f64, s: f64, l: f64, alpha: u8) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let r = if h < 60.0 { c } else if h < 120.0 { x } else if h < 240.0 { 0.0 } else if h < 300.0 { x } else { c };
    let g = if h < 60.0 { x } else if h < 180.0 { c } else if h < 240.0 { x } else { 0.0 };
    let b = if h < 120.0 { 0.0 } else if h < 180.0 { x } else if h < 300.0 { c } else { x };
    let byte = |v: f64| ((v + m) * 255.0) as u8;
    argb(alpha, byte(r), byte(g), byte(b))
}

impl TileScheme {
    /// A level's colour: green #5FBF6B, red #E25C5C at 20 % or less; tinted tiles keep their ink.
    pub fn level(&self, percent: i32) -> Color {
        if self.monochrome {
            self.ink
        } else if percent <= 20 {
            hex(0xE25C5C)
        } else {
            hex(0x5FBF6B)
        }
    }

    /// `InfoTileDevices.StorageFill`.
    pub fn storage(&self) -> Color {
        if self.monochrome { self.fill } else { hex(0x58B6CF) }
    }

    /// `InfoTileDevices.MemoryFill`.
    pub fn memory(&self) -> Color {
        if self.monochrome { self.fill } else { hex(0x4F8BF0) }
    }

    /// `TileScheme.Tinted(average, bright = luminance > .5)`; `average` is (r, g, b).
    pub fn tinted((r8, g8, b8): (u8, u8, u8)) -> Self {
        let (r, g, b) = (f64::from(r8) / 255.0, f64::from(g8) / 255.0, f64::from(b8) / 255.0);
        let (high, low) = (r.max(g).max(b), r.min(g).min(b));
        let range = high - low;
        let hue = if range <= 0.001 {
            0.0
        } else if high == r {
            60.0 * (((g - b) / range + 6.0) % 6.0)
        } else if high == g {
            60.0 * ((b - r) / range + 2.0)
        } else {
            60.0 * ((r - g) / range + 4.0)
        };
        let light = (high + low) / 2.0;
        let saturation = if range < 0.001 { 0.0 } else { range / (1.0 - (2.0 * light - 1.0).abs()) };
        let bright = (r * 0.2126 + g * 0.7152 + b * 0.0722) > 0.5;
        let ink = if bright { from_hsl(hue, (saturation * 0.7 + 0.45).min(1.0), 0.2, 255) } else { from_hsl(hue, saturation.min(0.35), 0.95, 255) };
        Self {
            ink,
            muted: ink.with_alpha(190.0 / 255.0),
            track: ink.with_alpha(52.0 / 255.0),
            fill: ink.with_alpha(96.0 / 255.0),
            surface: if bright { from_hsl(hue, saturation.min(0.5), (light - 0.12).max(0.35), 120) } else { argb(34, 255, 255, 255) },
            navy: false,
            monochrome: true,
            coloured: false,
        }
    }

    /// `TileScheme.Desktop`: the plain light or dark card of widgets without the glass.
    pub fn plain(dark: bool) -> Self {
        let track = if dark { argb(255, 0x3A, 0x3C, 0x42) } else { argb(255, 0xE6, 0xE6, 0xEA) };
        Self {
            ink: if dark { argb(255, 0xF5, 0xF5, 0xF7) } else { argb(255, 0x11, 0x11, 0x14) },
            muted: if dark { argb(255, 0xA8, 0xA8, 0xB0) } else { argb(255, 0x6B, 0x6B, 0x73) },
            track,
            fill: track,
            surface: if dark { argb(255, 0x26, 0x28, 0x2C) } else { argb(255, 0xFB, 0xFB, 0xFD) },
            navy: false,
            monochrome: false,
            coloured: false,
        }
    }

    /// The weather card: navy with white words.
    pub fn navy() -> Self {
        let track = argb(0x40, 255, 255, 255);
        Self { ink: argb(255, 255, 255, 255), muted: argb(255, 0xC9, 0xD6, 0xF2), track, fill: track, surface: argb(255, 0x1F, 0x3C, 0x78), navy: true, monochrome: false, coloured: false }
    }

    /// A widget with its own colour: white words over it.
    pub fn coloured() -> Self {
        Self {
            ink: argb(255, 255, 255, 255),
            muted: argb(204, 255, 255, 255),
            track: argb(48, 255, 255, 255),
            fill: argb(92, 255, 255, 255),
            surface: argb(40, 255, 255, 255),
            navy: false,
            monochrome: false,
            coloured: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bright_picture_gives_deep_ink_and_a_dark_one_pale_ink() {
        let bright = TileScheme::tinted((230, 200, 160));
        let dark = TileScheme::tinted((20, 30, 60));
        let lum = |c: Color| c.r * 0.2126 + c.g * 0.7152 + c.b * 0.0722;
        assert!(lum(bright.ink) < 0.3 && lum(dark.ink) > 0.8);
        assert!(bright.monochrome && bright.level(10) == bright.ink);
        assert_eq!(TileScheme::plain(false).level(10), hex(0xE25C5C));
    }
}
