//! The quick settings pages (`native/src/launcher/DetailPanel.cpp`, C# DetailWindow, UI 9.5 non-Dex): a 380 x 540
//! glass panel where quick settings was, with a back key, the page's name (21 semibold) over a scrolled list, and a
//! status line under it. Each page is a part of its own (the plan's "four pages apart"); this slice has the shell
//! and the sound page: the output in use as a card with its volume and mute, the other outputs to switch to (Windows'
//! default for every role), and "앱별 음량  ›".
//!
//! ponytail: the Wi-Fi page (scan, connect with the G2 password field), Bluetooth, power, the per-app volumes, the
//! sound page's own wash and the media row come in the next slices.

use std::sync::Arc;
use std::time::Instant;

use otb_core::{Color, Point, Rect};
use otb_system::audio::{AudioCommand, AudioState};
use otb_widgets::text::TextAlign;
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, Placing};

const WIDTH: f32 = 380.0;
const HEIGHT: f32 = 540.0;
pub const RADIUS: f32 = 30.0;
const MARGIN: f32 = 20.0;
const HEADER: f32 = 44.0;
const HEADER_GAP: f32 = 12.0;

const BACK: i32 = 1;
const MUTE: i32 = 9;
const APP_VOLUMES: i32 = 11;
const OUTPUTS: i32 = 300;

type AudioSub = Subscription<AudioState, AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;

/// Which page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Sound,
}

/// What the pages ask of their owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailRequest {
    /// The back key: quick settings comes back.
    Back,
}

/// A row of a page: its kind and height with the room before and after it.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    /// An output device (its index in the endpoints), the one in use drawn as a card.
    Output(usize),
    Action(i32, String),
    Text(String),
}

pub struct Detail {
    page: Page,
    audio_service: Option<Arc<otb_system::AudioService>>,
    audio_sub: Option<AudioSub>,
    audio: AudioState,
    window: isize,
    scroll: f32,
    list_height: f32,
    view_height: f32,
    volume_rect: Rect,
    dragging: bool,
    status: String,
    requests: Vec<DetailRequest>,
    close: bool,
}

/// The glyph for an output's name (`DetailPanel` Output rows): headphones for buds and headsets.
fn output_glyph(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    let phones = ["buds", "airpods", "earphone", "이어", "버즈", "headphone", "headset", "헤드"].iter().any(|w| lower.contains(w));
    if phones { "headphones" } else { "volume" }
}

impl Detail {
    pub fn new(audio: Option<Arc<otb_system::AudioService>>) -> Self {
        Self {
            page: Page::Sound,
            audio_service: audio,
            audio_sub: None,
            audio: AudioState::default(),
            window: 0,
            scroll: 0.0,
            list_height: 0.0,
            view_height: 0.0,
            volume_rect: Rect::from_ltrb(0.0, 0.0, 0.0, 0.0),
            dragging: false,
            status: String::new(),
            requests: Vec::new(),
            close: false,
        }
    }

    /// The page the next opening shows.
    pub fn set_page(&mut self, page: Page) {
        self.page = page;
    }

    pub fn take_requests(&mut self) -> Vec<DetailRequest> {
        std::mem::take(&mut self.requests)
    }

    /// Previews: these outputs in place of Windows'.
    pub fn probe(&mut self, audio: AudioState) {
        self.audio_service = None;
        self.audio = audio;
    }

    fn title(&self) -> String {
        otb_i18n::t(match self.page {
            Page::Sound => "소리 및 출력",
        })
    }

    fn send(&self, command: AudioCommand) {
        if let Some(service) = &self.audio_service {
            service.send(command);
        }
    }

    /// The rows of the page now, the output in use first.
    fn rows(&self) -> Vec<(Row, f32, f32, f32)> {
        let mut rows = Vec::new();
        match self.page {
            Page::Sound => {
                let ends = &self.audio.endpoints;
                let order = ends.iter().enumerate().filter(|(_, e)| e.is_default).chain(ends.iter().enumerate().filter(|(_, e)| !e.is_default));
                for (i, e) in order {
                    rows.push((Row::Output(i), if e.is_default { 82.0 } else { 56.0 }, 2.0, if e.is_default { 2.0 } else { 2.7 }));
                }
                if ends.is_empty() {
                    rows.push((Row::Text(otb_i18n::t("사용 가능한 출력 장치가 없습니다")), 36.0, 0.0, 0.0));
                }
                rows.push((Row::Action(APP_VOLUMES, format!("{}  ›", otb_i18n::t("앱별 음량"))), 41.0, 5.0, 5.0));
            }
        }
        rows
    }

    fn volume_at(&mut self, x: f32) {
        let r = self.volume_rect;
        if r.width() <= 0.0 {
            return;
        }
        let value = (((x - r.left) / r.width()).clamp(0.0, 1.0) * 100.0).round() as u8;
        self.audio.volume = value;
        self.send(AudioCommand::SetVolume(value));
        if self.audio.muted && value > 0 {
            self.send(AudioCommand::SetMuted(false));
        }
    }
}

impl PanelContent for Detail {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
    }

    fn load(&mut self) {
        (self.scroll, self.dragging, self.close) = (0.0, false, false);
        self.status.clear();
        let target = self.window;
        let wake: otb_winrt::Waker = Arc::new(move || {
            // SAFETY: a stale window only makes the post fail.
            let _ = unsafe { PostMessageW(Some(HWND(target as *mut _)), WM_NULL, WPARAM(0), LPARAM(0)) };
        });
        if self.page == Page::Sound {
            self.audio_sub = self.audio_service.as_ref().map(|s| s.subscribe_with_wake(wake));
        }
        self.poll();
    }

    fn left(&mut self) {
        self.audio_sub = None;
        self.dragging = false;
    }

    fn poll(&mut self) -> bool {
        if let Some(s) = self.audio_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && !self.dragging
        {
            let changed = s != self.audio;
            self.audio = s;
            return changed;
        }
        false
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    /// Where quick settings is (`DockGeometry.Popup`).
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        let (sw, sh) = at.screen;
        let y = sh - h - if at.vertical { 0.0 } else { at.band } - 8.0;
        Point::new((sw - w - 12.0).max(12.0), y.min(sh - h - 12.0).max(12.0))
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let (ink, soft) = (p.ink(), p.muted());
        let (left, right) = (MARGIN, p.width - MARGIN);
        let cy = MARGIN + HEADER / 2.0;
        let back = Rect::from_ltrb(left, cy - 17.0, left + 34.0, cy + 17.0);
        p.press(BACK, back, |p| p.named("back", Point::new(left + 17.0, cy), 18.0, ink, None))?;
        p.label(&self.title(), 21.0, 600, TextAlign::Leading, Rect::from_ltrb(left + 40.0, MARGIN, right - 30.0, MARGIN + HEADER), ink)?;
        let status_h = if self.status.is_empty() { 0.0 } else { 18.0 };
        let status_top = p.height - MARGIN - status_h;
        if !self.status.is_empty() {
            p.paragraph(&self.status, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(left + 5.0, status_top, right - 5.0, p.height - MARGIN), soft)?;
        }
        let list_top = MARGIN + HEADER + HEADER_GAP;
        let list_bottom = status_top - if self.status.is_empty() { 0.0 } else { 10.0 };
        let rows = self.rows();
        self.list_height = rows.iter().map(|(_, h, b, a)| h + b + a).sum();
        self.view_height = list_bottom - list_top;
        self.scroll = self.scroll.clamp(0.0, (self.list_height - self.view_height).max(0.0));
        let scroll = self.scroll;
        let card = Color::from_rgba8(0x30, 0x32, 0x36, 255);
        let divider = if p.look.day { otb_theme::wash_color(p.look, 0.2) } else { Color::from_rgba8(0x38, 0x3B, 0x40, 255) };
        self.volume_rect = Rect::from_ltrb(0.0, 0.0, 0.0, 0.0);
        let mut volume_rect = self.volume_rect;
        let (volume, muted) = (self.audio.volume, self.audio.muted);
        let ends = self.audio.endpoints.clone();
        p.clipped(Rect::from_ltrb(0.0, list_top, p.width, list_bottom), |p| {
            let mut y = list_top - scroll;
            for (row, h, before, after) in rows {
                y += before;
                let r = Rect::from_ltrb(left, y, right, y + h);
                match row {
                    Row::Output(i) => {
                        let output = &ends[i];
                        let glyph = output_glyph(&output.name);
                        let (text_left, text_right) = (r.left + 47.0, r.right - 12.0);
                        let mark = Point::new(r.left + 26.0, (r.top + r.bottom) / 2.0);
                        if output.is_default {
                            // The output in use: a card with its name, its volume and the mute key.
                            p.fill(r, 23.0, if p.look.day { otb_theme::wash_color(p.look, 0.12) } else { card })?;
                            p.named(glyph, mark, 23.0, ink, None)?;
                            let top = (r.top + r.bottom - (19.0 + 9.0 + 22.0)) / 2.0;
                            p.label(&output.name, 13.0, 600, TextAlign::Leading, Rect::from_ltrb(text_left, top, text_right, top + 19.0), ink)?;
                            volume_rect = Rect::from_ltrb(text_left, top + 28.0, text_right - 34.0, top + 50.0);
                            p.slider(volume_rect, if muted { 0 } else { i32::from(volume) }, false)?;
                            let key = Rect::from_ltrb(r.right - 32.0, r.bottom - 37.0, r.right - 2.0, r.bottom - 7.0);
                            p.press(MUTE, key, |p| p.named(if muted { "mute" } else { "volume" }, Point::new(key.left + 15.0, key.top + 15.0), 17.0, ink, None))?;
                        } else {
                            p.press(OUTPUTS + i as i32, r, |p| {
                                p.named(glyph, mark, 23.0, soft, None)?;
                                p.paragraph(&output.name, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(text_left, (r.top + r.bottom) / 2.0 - 10.0, text_right, (r.top + r.bottom) / 2.0 + 28.0), soft)
                            })?;
                            p.fill(Rect::from_ltrb(r.left + 47.0, r.bottom + 2.0, r.right - 8.0, r.bottom + 2.7), 0.0, divider)?;
                        }
                    }
                    Row::Action(id, text) => p.press(id, r, |p| {
                        p.card(r, r.height() / 2.0)?;
                        p.label(&text, 13.0, 400, TextAlign::Center, r, ink)
                    })?,
                    Row::Text(text) => p.paragraph(&text, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 5.0, r.top + 10.0, r.right - 5.0, r.bottom), soft)?,
                }
                y += h + after;
            }
            Ok(())
        })?;
        self.volume_rect = volume_rect;
        if self.volume_rect.width() > 0.0 {
            p.spot(0, self.volume_rect);
        }
        Ok(())
    }

    /// The volume bar is dragged (a press on it sets it at once).
    fn pointer(&mut self, message: u32, at: Point) -> bool {
        let r = self.volume_rect;
        let on = r.width() > 0.0 && at.x >= r.left && at.x < r.right && at.y >= r.top - 4.0 && at.y < r.bottom + 4.0;
        match message {
            WM_LBUTTONDOWN if on => {
                self.dragging = true;
                self.volume_at(at.x);
                true
            }
            WM_MOUSEMOVE if self.dragging => {
                self.volume_at(at.x);
                true
            }
            WM_LBUTTONUP if self.dragging => {
                self.volume_at(at.x);
                self.dragging = false;
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        let next = (self.scroll - f32::from(delta) / 120.0 * 48.0).clamp(0.0, (self.list_height - self.view_height).max(0.0));
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    fn back(&mut self) -> bool {
        self.requests.push(DetailRequest::Back);
        self.close = true;
        true
    }

    fn pressed(&mut self, id: i32) {
        match id {
            BACK => {
                self.requests.push(DetailRequest::Back);
                self.close = true;
            }
            MUTE => self.send(AudioCommand::SetMuted(!self.audio.muted)),
            // ponytail: the per-app volume list comes next; Windows' own page meanwhile.
            APP_VOLUMES => {
                let target = windows::core::w!("ms-settings:apps-volume");
                // SAFETY: opens the settings page with the shell.
                unsafe { windows::Win32::UI::Shell::ShellExecuteW(None, windows::core::w!("open"), target, None, None, windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL) };
                self.close = true;
            }
            OUTPUTS.. => {
                if let Some(output) = self.audio.endpoints.get((id - OUTPUTS) as usize) {
                    self.status = format!("{} {}", output.name, otb_i18n::t("(으)로 바꾸는 중…"));
                    self.send(AudioCommand::SetDefaultEndpoint(output.id.clone()));
                }
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    fn due(&self) -> Option<Instant> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otb_system::audio::AudioEndpointInfo;

    #[test]
    fn the_output_in_use_comes_first_and_others_switch() {
        let mut d = Detail::new(None);
        d.probe(AudioState {
            available: true,
            volume: 40,
            endpoints: vec![
                AudioEndpointInfo { id: "a".into(), name: "Speakers".into(), is_default: false },
                AudioEndpointInfo { id: "b".into(), name: "Galaxy Buds2 Pro".into(), is_default: true },
            ],
            ..Default::default()
        });
        let rows = d.rows();
        assert_eq!(rows[0].0, Row::Output(1), "the one in use first");
        assert_eq!(rows[0].1, 82.0);
        assert_eq!(output_glyph("Galaxy Buds2 Pro"), "headphones");
        d.volume_rect = Rect::from_ltrb(100.0, 0.0, 300.0, 22.0);
        d.volume_at(150.0);
        assert_eq!(d.audio.volume, 25);
        assert!(d.back() && d.take_requests() == vec![DetailRequest::Back]);
    }
}
