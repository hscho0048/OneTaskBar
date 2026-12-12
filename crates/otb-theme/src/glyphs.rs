//! WPF/SVG glyph path parser and LRU geometry cache (`native/src/ui/Glyphs.h`, `Glyphs.cpp`).
//!
//! Screen/glyph rendering logic stays decoupled here in Phase 1: pure-Rust `parse_svg_path` turns
//! absolute `M/L/Q/C/A/Z` strings (`Glyphs.cpp:69-142`) into closed/open vector figures, and
//! `GlyphPathCache` compiles and caches `ID2D1PathGeometry`.

use otb_core::Point;
use otb_gfx::DeviceGeneration;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_QUADRATIC_BEZIER_SEGMENT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE, ID2D1Factory1,
    ID2D1PathGeometry,
};
use windows_numerics::Vector2;
use windows::core::{Interface, Result as WinResult};

use crate::lru::LruCache;

pub const DEFAULT_GLYPH_CACHE_CAP: usize = 128;

/// Wi-Fi status badge details matching `native/src/ui/Glyphs.h:10-14`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WifiMark {
    pub bars: i32,
    pub generation: i32,
    pub traffic: i32,
}

impl Default for WifiMark {
    fn default() -> Self {
        Self {
            bars: 3,
            generation: 0,
            traffic: -1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SvgCommand {
    Line(Point),
    QuadBezier(Point, Point),
    CubicBezier(Point, Point, Point),
    Arc {
        rx: f32,
        ry: f32,
        rotation: f32,
        large: bool,
        sweep_cw: bool,
        end: Point,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgFigure {
    pub start: Point,
    pub closed: bool,
    pub commands: Vec<SvgCommand>,
}

/// Pure-Rust parser for absolute WPF/SVG path syntax (`M L Q C A Z`), matching `Glyphs.cpp:69-142`.
pub fn parse_svg_path(text: &str) -> Vec<SvgFigure> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;

    let skip = |p: &mut usize| {
        while *p < bytes.len() && (bytes[*p] == b' ' || bytes[*p] == b',') {
            *p += 1;
        }
    };
    let next_number = |p: &mut usize| -> Option<f32> {
        skip(p);
        let start = *p;
        if *p < bytes.len() && (bytes[*p] == b'-' || bytes[*p] == b'+') {
            *p += 1;
        }
        let mut seen_digit = false;
        let mut seen_dot = false;
        while *p < bytes.len() {
            let b = bytes[*p];
            if b.is_ascii_digit() {
                seen_digit = true;
                *p += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                *p += 1;
            } else {
                break;
            }
        }
        if !seen_digit {
            *p = start;
            return None;
        }
        text[start..*p].parse::<f32>().ok()
    };
    let next_point = |p: &mut usize| -> Option<Point> {
        let x = next_number(p)?;
        let y = next_number(p)?;
        Some(Point::new(x, y))
    };
    let number_ahead = |p: usize| -> bool {
        let mut q = p;
        while q < bytes.len() && (bytes[q] == b' ' || bytes[q] == b',') {
            q += 1;
        }
        if q >= bytes.len() {
            return false;
        }
        let c = bytes[q];
        c.is_ascii_digit() || c == b'-' || c == b'.'
    };

    let mut figures: Vec<SvgFigure> = Vec::new();
    let mut current: Option<SvgFigure> = None;
    let mut cmd = b'\0';

    loop {
        skip(&mut pos);
        if pos >= bytes.len() {
            break;
        }
        let iter_start = pos;
        if bytes[pos].is_ascii_alphabetic() {
            cmd = bytes[pos];
            pos += 1;
        } else if !number_ahead(pos) {
            break;
        }

        match cmd {
            b'M' => {
                if let Some(prev) = current.take() {
                    figures.push(prev);
                }
                if let Some(start) = next_point(&mut pos) {
                    current = Some(SvgFigure {
                        start,
                        closed: false,
                        commands: Vec::new(),
                    });
                    cmd = b'L';
                }
            }
            b'L' => {
                if let (Some(fig), Some(pt)) = (current.as_mut(), next_point(&mut pos)) {
                    fig.commands.push(SvgCommand::Line(pt));
                }
            }
            b'Q' => {
                if let (Some(fig), Some(ctrl), Some(end)) = (
                    current.as_mut(),
                    next_point(&mut pos),
                    next_point(&mut pos),
                ) {
                    fig.commands.push(SvgCommand::QuadBezier(ctrl, end));
                }
            }
            b'C' => {
                if let (Some(fig), Some(c1), Some(c2), Some(end)) = (
                    current.as_mut(),
                    next_point(&mut pos),
                    next_point(&mut pos),
                    next_point(&mut pos),
                ) {
                    fig.commands.push(SvgCommand::CubicBezier(c1, c2, end));
                }
            }
            b'A' => {
                if let (
                    Some(fig),
                    Some(rx),
                    Some(ry),
                    Some(rotation),
                    Some(large),
                    Some(sweep),
                    Some(end),
                ) = (
                    current.as_mut(),
                    next_number(&mut pos),
                    next_number(&mut pos),
                    next_number(&mut pos),
                    next_number(&mut pos),
                    next_number(&mut pos),
                    next_point(&mut pos),
                ) {
                    fig.commands.push(SvgCommand::Arc {
                        rx,
                        ry,
                        rotation,
                        large: large != 0.0,
                        sweep_cw: sweep != 0.0,
                        end,
                    });
                }
            }
            b'Z' | b'z' => {
                if let Some(mut fig) = current.take() {
                    fig.closed = true;
                    figures.push(fig);
                }
            }
            _ => pos += 1,
        }
        if pos <= iter_start {
            break;
        }
    }

    if let Some(fig) = current.take() {
        figures.push(fig);
    }
    figures
}

/// Converts parsed SVG figures into an `ID2D1PathGeometry` (`Glyphs.cpp:69-142`).
pub fn figures_to_d2d_geometry(
    factory: &ID2D1Factory1,
    figures: &[SvgFigure],
) -> WinResult<ID2D1PathGeometry> {
    #[inline]
    fn vec2(p: Point) -> Vector2 {
        Vector2 { X: p.x, Y: p.y }
    }

    // SAFETY: `CreatePathGeometry` and `ID2D1GeometrySink` construct a valid path geometry.
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        for fig in figures {
            sink.BeginFigure(
                vec2(fig.start),
                if fig.closed {
                    D2D1_FIGURE_BEGIN_FILLED
                } else {
                    D2D1_FIGURE_BEGIN_HOLLOW
                },
            );
            for cmd in &fig.commands {
                match *cmd {
                    SvgCommand::Line(p) => sink.AddLine(vec2(p)),
                    SvgCommand::QuadBezier(c, e) => sink.AddQuadraticBezier(
                        &D2D1_QUADRATIC_BEZIER_SEGMENT {
                            point1: vec2(c),
                            point2: vec2(e),
                        },
                    ),
                    SvgCommand::CubicBezier(c1, c2, e) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: vec2(c1),
                        point2: vec2(c2),
                        point3: vec2(e),
                    }),
                    SvgCommand::Arc {
                        rx,
                        ry,
                        rotation,
                        large,
                        sweep_cw,
                        end,
                    } => sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: vec2(end),
                        size: D2D_SIZE_F {
                            width: rx,
                            height: ry,
                        },
                        rotationAngle: rotation,
                        sweepDirection: if sweep_cw {
                            D2D1_SWEEP_DIRECTION_CLOCKWISE
                        } else {
                            D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE
                        },
                        arcSize: if large {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    }),
                }
            }
            sink.EndFigure(if fig.closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
        }
        sink.Close()?;
        Ok(path.into())
    }
}

/// Owned LRU cache of parsed SVG glyph geometries invalidated on `DeviceGeneration` change, and the round-capped
/// stroke style the named glyphs draw with. Both belong to the factory that made them: the cache holds that factory
/// (so its address cannot be reused by another) and starts over when given a different one.
pub struct GlyphPathCache {
    generation: DeviceGeneration,
    lru: LruCache<&'static str, ID2D1PathGeometry>,
    factory: Option<ID2D1Factory1>,
    round: Option<windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle>,
}

impl Default for GlyphPathCache {
    fn default() -> Self {
        Self::new(DEFAULT_GLYPH_CACHE_CAP)
    }
}

impl GlyphPathCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            generation: DeviceGeneration::default(),
            lru: LruCache::new(capacity),
            factory: None,
            round: None,
        }
    }

    /// Starts over when `factory` is not the one the cached objects came from.
    fn bind_factory(&mut self, factory: &ID2D1Factory1) {
        if self.factory.as_ref().is_none_or(|f| f.as_raw() != factory.as_raw()) {
            self.lru.clear();
            self.round = None;
            self.factory = Some(factory.clone());
        }
    }

    /// The round caps and joins stroke style of `factory`, made once.
    pub fn round_stroke(&mut self, factory: &ID2D1Factory1) -> Option<windows::Win32::Graphics::Direct2D::ID2D1StrokeStyle> {
        use windows::Win32::Graphics::Direct2D::{D2D1_CAP_STYLE_ROUND, D2D1_LINE_JOIN_ROUND, D2D1_STROKE_STYLE_PROPERTIES1};
        self.bind_factory(factory);
        if self.round.is_none() {
            let props = D2D1_STROKE_STYLE_PROPERTIES1 { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, dashCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() };
            // SAFETY: a stroke style from the live factory.
            self.round = unsafe { factory.CreateStrokeStyle(&props, None) }.ok().and_then(|s| s.cast().ok());
        }
        self.round.clone()
    }

    pub fn bind_generation(&mut self, generation: DeviceGeneration) {
        if self.generation != generation {
            self.lru.clear();
            self.generation = generation;
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.lru.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.lru.is_empty()
    }

    pub fn get_or_build(
        &mut self,
        factory: &ID2D1Factory1,
        svg: &'static str,
    ) -> WinResult<ID2D1PathGeometry> {
        self.bind_factory(factory);
        if let Some(hit) = self.lru.get(&svg) {
            return Ok(hit.clone());
        }
        let figures = parse_svg_path(svg);
        let geom = figures_to_d2d_geometry(factory, &figures)?;
        self.lru.insert(svg, geom.clone());
        Ok(geom)
    }

    pub fn get_or_build_for(
        &mut self,
        factory: &ID2D1Factory1,
        generation: DeviceGeneration,
        svg: &'static str,
    ) -> WinResult<ID2D1PathGeometry> {
        self.bind_generation(generation);
        self.get_or_build(factory, svg)
    }

    pub fn clear(&mut self) {
        self.lru.clear();
        self.round = None;
        self.factory = None;
    }
}

/// Standard glyph SVG path strings from `native/src/ui/Glyphs.cpp:259-443`.
pub fn lookup_svg_glyph(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "folder" => "M2,7 L2,4 Q2,2 4,2 L10,2 13,5 20,5 Q22,5 22,7 L22,20 Q22,22 20,22 L4,22 Q2,22 2,20 Z M2,9 L22,9",
        "home" => "M2,11 L12,2 22,11 M5,9 L5,21 10,21 10,14 14,14 14,21 19,21 19,9",
        "power" => "M12,1 L12,12 M7,4 A9,9 0 1 0 17,4",
        "notification" => "M4,17 L6,14 6,9 A6,6 0 0 1 18,9 L18,14 20,17 Z M10,21 Q12,23 14,21 M12,1 L12,3",
        "bluetooth" => "M6,6 L18,17 12,22 12,2 18,7 6,18",
        "moon" => "M16,2 A10,10 0 1 0 22,17 A10,10 0 0 1 16,2 Z",
        "play" => "M6,3 L22,12 6,21 Z",
        "pref-blur" => "M4,5 L4,19 M9,3 L9,21 M14,5 L14,19 M19,8 L19,16",
        "pref-charge-motion" => "M14,1 L6,13 12,13 10,23 19,10 13,10 Z M3,6 L1,10 M21,14 L23,18",
        "pref-hover" => "M4,2 L4,19 9,14 13,22 17,20 13,12 21,11 Z",
        "pref-seconds" => "M12,2 A10,10 0 1 1 11.9,2 M12,5 L12,12 17,16 M12,2 L12,3",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wpf_svg_commands_correctly() {
        let figs = parse_svg_path(lookup_svg_glyph("folder").expect("folder glyph"));
        assert_eq!(figs.len(), 2);
        assert!(figs[0].closed);
        assert!(!figs[1].closed);
        assert_eq!(figs[0].start, Point::new(2.0, 7.0));
        assert_eq!(figs[1].start, Point::new(2.0, 9.0));

        let power = parse_svg_path(lookup_svg_glyph("power").expect("power glyph"));
        assert_eq!(power.len(), 2);
        assert!(matches!(power[1].commands[0], SvgCommand::Arc { large: true, sweep_cw: false, .. }));
    }

    #[test]
    fn repro_parse_svg_path_terminates_on_malformed_inputs() {
        for bad in ["M0,0 Z 10,20", "M-", "M0,0 L."] {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = parse_svg_path(bad);
                let _ = tx.send(());
            });
            assert!(
                rx.recv_timeout(std::time::Duration::from_millis(150)).is_ok(),
                "parse_svg_path hung on malformed input {bad:?}"
            );
        }
        // Fuzz 5,000 arbitrary short byte sequences from SVG alphabet to guarantee termination.
        let alphabet = b"MLQCAZmlqcaz0123456789.,- \t\n!?";
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..5000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let len = ((seed >> 32) % 24) as usize;
            let mut s = String::with_capacity(len);
            let mut cur = seed;
            for _ in 0..len {
                cur = cur.rotate_left(13) ^ cur.wrapping_mul(0xBF58476D1CE4E5B9);
                s.push(alphabet[(cur as usize) % alphabet.len()] as char);
            }
            let _ = parse_svg_path(&s);
        }
    }

    #[test]
    fn glyph_cache_flushes_on_device_recreate() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let mut dev = otb_gfx::GraphicsDevice::new().expect("device");
        let mut cache = GlyphPathCache::new(16);
        let svg = lookup_svg_glyph("power").expect("power glyph");
        let _g1 = cache
            .get_or_build_for(dev.d2d_factory(), dev.generation(), svg)
            .expect("glyph 1");
        assert_eq!(cache.len(), 1);
        let gen2 = dev.recreate().expect("recreate");
        cache.bind_generation(gen2);
        assert_eq!(cache.len(), 0);
        let _g2 = cache
            .get_or_build_for(dev.d2d_factory(), gen2, svg)
            .expect("glyph 2");
        assert_eq!(cache.len(), 1);
    }
}
