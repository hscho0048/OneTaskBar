//! The icon editor (`settings/IconStudio.cpp`, the C# AppIconStudio): the apps with a search box at the left; the
//! original and the result side by side, the five ways of making the icon, an own image, the tile colour, the artwork
//! size and PNG / ICO export at the right. What it saves is the C# AppIconOverrides store (`icon-overrides\icons.json`
//! and the images beside it), and only while the C# app is off.
//!
//! Every picture is made on pixels ([`otb_shell::icon_theme`]): the export draws each size off screen instead of
//! through the window (C++ drew them on its window and read them back). An own image is read only up to 16 MB and
//! 8192 px (checked before decoding) and kept at most 512 px; its saved file is named by the identity's SHA-256, so no
//! name from outside reaches a path. The list is cut to its card's G2 outline.

use std::cell::RefCell;
use std::rc::Rc;

use otb_core::{Point, Rect};
use otb_launcher::panel::{Painter, PanelContent, Placing, now_ms};
use otb_shell::icon_theme::{self, Choice};
use otb_shell::{DecodedIcon, IconDecoder, IconKey, ShellIconDecoder};
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT};
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_PROPERTIES1, ID2D1Bitmap};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};
use windows::core::{Interface, Result as WinResult};

use crate::blocks::{Palette, palette};

const WIDTH: f32 = 800.0;
const HEIGHT: f32 = 630.0;
const MARGIN: f32 = 24.0;
const LIST: f32 = 215.0;
const ROW: f32 = 34.0;
const RIGHT: f32 = MARGIN + LIST + 20.0;
const SEARCH_BOX: Rect = Rect { left: MARGIN, top: 70.0, right: MARGIN + LIST, bottom: 106.0 };
const LIST_BOX: Rect = Rect { left: MARGIN, top: 114.0, right: MARGIN + LIST, bottom: HEIGHT - 118.0 };
const TRACK: Rect = Rect { left: RIGHT + 8.0, top: 432.0, right: WIDTH - MARGIN - 8.0, bottom: 438.0 };

const CLOSE: i32 = 1;
const ADD_APP: i32 = 2;
const SQUIRCLE: i32 = 3;
const IMPORT: i32 = 4;
const COLOUR: i32 = 5;
const AUTO_COLOUR: i32 = 6;
const EXPORT: i32 = 7;
const APPLY: i32 = 8;
const MODE: i32 = 10;
const APP_ROW: i32 = 100;

const MODES: [&str; 5] = ["자동", "원본 유지", "원본 그림으로", "사용자 이미지", "이미지 그대로"];
const IMAGES: &str = "이미지\0*.png;*.ico;*.jpg;*.jpeg;*.bmp\0\0";

#[derive(Debug, Clone, PartialEq)]
struct App {
    name: String,
    identity: String,
    source: String,
}

/// The apps of `apps.json` (Name, AppID), each identity once, by name (`IconStudio::Open`).
fn read_apps(text: &str) -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Ok(serde_json::Value::Array(rows)) = serde_json::from_str::<serde_json::Value>(text) {
        for row in rows {
            let field = |k: &str| row.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let (name, id) = (field("Name"), field("AppID"));
            if name.is_empty() || id.is_empty() || !seen.insert(id.to_lowercase()) {
                continue;
            }
            let source = if id.contains('\\') { id.clone() } else { format!("shell:AppsFolder\\{id}") };
            apps.push(App { name, identity: id, source });
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// "#RRGGBB" of a colour (`Hex`).
fn hex([r, g, b, _]: [f32; 4]) -> String {
    let c = |v: f32| (v * 255.0 + 0.5) as u8;
    format!("#{:02X}{:02X}{:02X}", c(r), c(g), c(b))
}

/// icons.json with `identity`'s rule replaced by `row` (dropped for `None`); every other row as it was.
fn with_rule(current: &serde_json::Value, identity: &str, row: Option<serde_json::Value>) -> serde_json::Value {
    let lowered = identity.to_lowercase();
    let mut rows: Vec<serde_json::Value> = current
        .as_array()
        .map(|a| a.iter().filter(|r| r.get("Identity").and_then(|v| v.as_str()).is_none_or(|i| i.to_lowercase() != lowered)).cloned().collect())
        .unwrap_or_default();
    rows.extend(row);
    serde_json::Value::Array(rows)
}

pub struct IconStudio {
    /// Told after a rule was saved ("icon-overrides") or the squircle switch was pressed ("SquircleIcons").
    changed: Box<dyn Fn(&str)>,
    editor: Rc<RefCell<TextField>>,
    searching: bool,
    query: String,
    apps: Vec<App>,
    shown: Vec<usize>,
    selected: Option<usize>,
    scroll: f32,
    draft: Choice,
    original: Option<DecodedIcon>,
    imported: Option<DecodedIcon>,
    /// Chosen here, not yet written beside icons.json.
    imported_new: bool,
    image_name: String,
    status: String,
    description: String,
    /// The original and the result as drawn, made again after a change (`None` with `stale`).
    pictures: (Option<ID2D1Bitmap>, Option<ID2D1Bitmap>),
    stale: bool,
    squircle: bool,
    dragging: bool,
    dark: bool,
    window: isize,
    close: bool,
}

impl IconStudio {
    pub fn new(changed: Box<dyn Fn(&str)>) -> Self {
        Self {
            changed,
            editor: Rc::new(RefCell::new(TextField::default())),
            searching: false,
            query: String::new(),
            apps: Vec::new(),
            shown: Vec::new(),
            selected: None,
            scroll: 0.0,
            draft: Choice::default(),
            original: None,
            imported: None,
            imported_new: false,
            image_name: String::new(),
            status: String::new(),
            description: String::new(),
            pictures: (None, None),
            stale: true,
            squircle: false,
            dragging: false,
            dark: false,
            window: 0,
            close: false,
        }
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.dark = dark;
    }

    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        self.shown = (0..self.apps.len()).filter(|&i| query.is_empty() || self.apps[i].name.to_lowercase().contains(&query)).collect();
        self.scroll = 0.0;
    }

    fn choose(&mut self, index: usize) {
        self.selected = Some(index);
        let app = &self.apps[index];
        self.original = ShellIconDecoder.decode(&IconKey { source: app.source.clone(), requested_pixels: 256, theme: String::new(), badged: false });
        (self.draft, self.imported, self.imported_new, self.image_name) = (Choice::default(), None, false, String::new());
        self.status.clear();
        if let Some((choice, image)) = icon_theme::saved_choice(&app.identity) {
            self.draft = choice;
            if let Some(path) = image {
                self.image_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if self.draft.mode >= 3 {
                    self.imported = icon_theme::load_image(&path, 512);
                }
            }
        }
        self.preview();
    }

    fn preview(&mut self) {
        self.stale = true;
        self.description.clear();
        if self.selected.is_none() {
            return;
        }
        if self.original.is_none() && !(self.draft.mode >= 3 && self.imported.is_some()) {
            self.description = "이 앱의 원본 아이콘을 읽지 못했습니다. 이미지를 직접 선택할 수 있습니다.".into();
            return;
        }
        self.description = match self.draft.mode {
            1 => "원본 아이콘을 그대로 사용합니다.",
            2 => "원본 그림을 스퀘어클 바탕 위에 놓습니다.",
            3 => "고른 이미지로 스퀘어클 아이콘을 만듭니다.",
            4 => "고른 이미지를 손대지 않고 그대로 사용합니다.",
            _ => "자동 모드는 이미 스퀘어클인 아이콘을 그대로 유지합니다.",
        }
        .into();
    }

    /// The result for the selected app at `pixels` (what the dock would show after saving).
    fn result(&self, pixels: u32) -> Option<DecodedIcon> {
        let app = &self.apps[self.selected?];
        icon_theme::apply(self.original.as_ref(), pixels, &app.identity, self.draft, self.imported.as_ref(), self.squircle)
    }

    fn import(&mut self, as_is: bool) {
        let file = crate::dialogs::pick_file(self.window, "아이콘 이미지 선택", IMAGES);
        if file.is_empty() {
            return;
        }
        match icon_theme::load_image(std::path::Path::new(&file), 512) {
            Some(picture) => {
                (self.imported, self.imported_new) = (Some(picture), true);
                self.draft.mode = if as_is { 4 } else { 3 };
                self.preview();
            }
            None => self.status = "16MB 이하, 8192픽셀 이하의 PNG, ICO, JPG 또는 BMP 이미지를 선택해 주세요.".into(),
        }
    }

    fn choose_colour(&mut self) {
        let current = self.draft.colour.map(hex).unwrap_or_else(|| "#FFFFFF".into());
        let picked = crate::dialogs::pick_color(self.window, &current);
        if let Some(colour) = icon_theme::parse_colour(&picked) {
            self.draft.colour = Some([colour[0], colour[1], colour[2], 1.0]);
            if self.draft.mode < 2 {
                self.draft.mode = 2;
            }
            self.preview();
        }
    }

    fn add_app(&mut self) {
        let file = crate::dialogs::pick_file(self.window, "앱 또는 바로가기 선택", "앱과 바로가기\0*.exe;*.lnk;*.url\0모든 파일\0*.*\0\0");
        if file.is_empty() {
            return;
        }
        let name = std::path::Path::new(&file).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let index = match self.apps.iter().position(|a| a.identity.eq_ignore_ascii_case(&file)) {
            Some(i) => i,
            None => {
                self.apps.push(App { name, identity: file.clone(), source: file });
                self.apps.len() - 1
            }
        };
        self.query.clear();
        self.filter();
        self.choose(index);
        self.scroll = self.shown.iter().position(|&i| i == index).map_or(0.0, |at| at.saturating_sub(4) as f32 * ROW);
    }

    fn save(&mut self) {
        let Some(selected) = self.selected else { return };
        let store = otb_storage::DataStore::from_env();
        if !store.writable() {
            self.status = "C# One TaskBar가 실행 중이어서 저장하지 않았습니다.".into();
            return;
        }
        let identity = self.apps[selected].identity.clone();
        let mut name = self.image_name.clone();
        if self.draft.mode >= 3 {
            match (&self.imported, self.imported_new) {
                (Some(picture), true) => {
                    name = icon_theme::image_file_name(&identity);
                    let written = icon_theme::png(picture).is_some_and(|bytes| store.save_bytes_at(&icon_theme::folder().join(&name), &bytes, true).is_ok());
                    if !written {
                        self.status = "저장하지 못했습니다: 이미지를 쓰지 못했습니다.".into();
                        return;
                    }
                }
                (None, _) => {
                    self.status = "사용할 이미지를 선택해 주세요.".into();
                    return;
                }
                _ => {}
            }
        }
        let row = (self.draft.mode != 0).then(|| {
            serde_json::json!({
                "Identity": identity,
                "ImageName": if name.is_empty() { serde_json::Value::Null } else { name.clone().into() },
                "Color": self.draft.colour.map_or(serde_json::Value::Null, |c| hex(c).into()),
                "Mode": self.draft.mode,
                "ArtworkPercent": self.draft.percent,
            })
        });
        let saved = store.edit_json_value(r"icon-overrides\icons.json", || serde_json::Value::Array(Vec::new()), |current| {
            *current = with_rule(current, &identity, row);
            Ok(true)
        });
        if saved.is_err() {
            self.status = "저장하지 못했습니다.".into();
            return;
        }
        (self.image_name, self.imported_new) = (name, false);
        self.status = if self.squircle || self.draft.mode >= 3 { "저장했습니다." } else { "저장했습니다. 스퀘어클 앱 아이콘을 켜면 적용됩니다." }.into();
        icon_theme::reload_rules();
        (self.changed)("icon-overrides");
    }

    fn export(&mut self) {
        if self.selected.is_none() {
            return;
        }
        let path = crate::dialogs::pick_save(self.window, "아이콘 내보내기", "PNG 이미지\0*.png\0Windows 아이콘\0*.ico\0\0", "app-icon", "png");
        if path.is_empty() {
            return;
        }
        let bytes = self.export_bytes(path.to_lowercase().ends_with(".ico"));
        let written = bytes.is_some_and(|b| otb_storage::DataStore::from_env().save_bytes_at(std::path::Path::new(&path), &b, false).is_ok());
        self.status = if written { "내보냈습니다." } else { "내보내지 못했습니다." }.into();
    }

    /// The exported file: each size drawn off screen at that size; a 512 px PNG, or an .ico of the nine sizes.
    fn export_bytes(&self, ico: bool) -> Option<Vec<u8>> {
        let picture = |size: u32| self.result(size).and_then(|p| icon_theme::png(&icon_theme::fit(&p, size)));
        if ico {
            icon_theme::ICO_SIZES.iter().map(|&s| picture(s).map(|png| (s, png))).collect::<Option<Vec<_>>>().map(|images| icon_theme::ico(&images))
        } else {
            picture(512)
        }
    }

    fn set_squircle(&mut self, on: bool) {
        let store = otb_storage::DataStore::from_env();
        let saved = store.writable() && store.edit_settings_map(|m| {
            m.insert("SquircleIcons".into(), on.into());
        }).is_ok();
        if !saved {
            self.status = "C# One TaskBar가 실행 중이어서 저장하지 않았습니다.".into();
            return;
        }
        self.squircle = on;
        icon_theme::set_squircle(on);
        self.preview();
        (self.changed)("SquircleIcons");
    }

    fn percent_at(x: f32) -> i32 {
        40 + (((x - TRACK.left) / (TRACK.right - TRACK.left)).clamp(0.0, 1.0) * 60.0).round() as i32
    }

    fn button(p: &mut Painter<'_, '_>, pal: Palette, id: i32, rect: Rect, text: &str, on: bool) -> WinResult<()> {
        p.press(id, rect, |p| {
            p.fill(rect, 14.0, if on { pal.accent } else { pal.card })?;
            p.label(&otb_i18n::t(text), 12.5, 600, TextAlign::Center, rect, if on { pal.white } else { pal.text })
        })
    }

    fn device_bitmap(p: &mut Painter<'_, '_>, icon: &DecodedIcon) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        // SAFETY: the buffer holds width * height premultiplied BGRA pixels with a stride of width * 4.
        let bitmap = unsafe { p.dc.ctx.CreateBitmap(D2D_SIZE_U { width: icon.width, height: icon.height }, Some(icon.bgra.as_ptr().cast()), icon.width * 4, &props) };
        bitmap.ok()?.cast().ok()
    }
}

impl PanelContent for IconStudio {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
    }

    fn ordinary_window(&self) -> bool {
        true
    }

    fn closes_outside(&self) -> bool {
        false
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.editor))
    }

    fn text_changed(&mut self) {
        if self.searching {
            self.query = self.editor.borrow().shown();
            self.filter();
        }
    }

    fn load(&mut self) {
        let store = otb_storage::DataStore::from_env();
        self.squircle = store.load_settings().is_ok_and(|s| s.squircle_icons);
        let text = std::fs::read_to_string(store.data_dir().join("apps.json")).unwrap_or_default();
        self.apps = read_apps(&text);
        self.query.clear();
        self.status.clear();
        self.selected = None;
        self.close = false;
        self.filter();
        if let Some(&first) = self.shown.first() {
            self.choose(first);
        }
    }

    fn left(&mut self) {
        self.searching = false;
        otb_widgets::text_field_host::set_focus(&mut self.editor.borrow_mut(), HWND(self.window as *mut _), false, now_ms());
    }

    fn released(&mut self) {
        self.pictures = (None, None);
        self.stale = true;
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    fn position(&self, size: (f32, f32), at: &Placing) -> Point {
        Point::new(at.work.left + (at.work.width() - size.0) / 2.0, at.work.top + (at.work.height() - size.1) / 2.0)
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let pal = palette(self.dark);
        let right = WIDTH - MARGIN;
        p.fill(Rect::from_ltrb(0.0, 0.0, WIDTH, HEIGHT), 28.0, pal.surface)?;
        p.outline(Rect::from_ltrb(0.0, 0.0, WIDTH, HEIGHT), 28.0, 1.0, pal.stroke)?;
        p.label(&otb_i18n::t("아이콘 편집기"), 25.0, 600, TextAlign::Leading, Rect::from_ltrb(MARGIN, 18.0, 400.0, 56.0), pal.text)?;
        Self::button(p, pal, CLOSE, Rect::from_ltrb(right - 64.0, 22.0, right, 54.0), "닫기", false)?;

        // The apps.
        p.fill(SEARCH_BOX, 12.0, pal.card)?;
        let words = Rect::from_ltrb(SEARCH_BOX.left + 12.0, SEARCH_BOX.top + 8.0, SEARCH_BOX.right - 10.0, SEARCH_BOX.bottom - 8.0);
        if self.searching {
            let editor = Rc::clone(&self.editor);
            p.text_field(&mut editor.borrow_mut(), words, 13.0, pal.text, &otb_i18n::t("앱 검색"), pal.muted)?;
        } else {
            let (shown, ink) = if self.query.is_empty() { (otb_i18n::t("앱 검색"), pal.muted) } else { (self.query.clone(), pal.text) };
            p.label(&shown, 13.0, 400, TextAlign::Leading, words, ink)?;
        }
        p.fill(LIST_BOX, 14.0, pal.card)?;
        let extent = self.shown.len() as f32 * ROW + 8.0;
        self.scroll = self.scroll.clamp(0.0, (extent - LIST_BOX.height()).max(0.0));
        let (scroll, selected) = (self.scroll, self.selected);
        let rows: Vec<(usize, String)> = self.shown.iter().map(|&i| (i, self.apps[i].name.clone())).collect();
        p.clipped_g2(LIST_BOX, 14.0, |p| {
            for (n, (index, name)) in rows.iter().enumerate() {
                let y = LIST_BOX.top + 4.0 + n as f32 * ROW - scroll;
                if y + ROW < LIST_BOX.top || y > LIST_BOX.bottom {
                    continue;
                }
                let row = Rect::from_ltrb(LIST_BOX.left + 4.0, y, LIST_BOX.right - 4.0, y + ROW);
                let on = selected == Some(*index);
                p.press(APP_ROW + *index as i32, row, |p| {
                    if on {
                        p.fill(row, 10.0, pal.accent)?;
                    }
                    p.label(name, 12.5, 400, TextAlign::Leading, Rect::from_ltrb(row.left + 10.0, row.top, row.right - 6.0, row.bottom), if on { pal.white } else { pal.text })
                })?;
            }
            Ok(())
        })?;
        Self::button(p, pal, ADD_APP, Rect::from_ltrb(MARGIN, HEIGHT - 108.0, MARGIN + LIST, HEIGHT - 74.0), "목록에 없는 앱 선택", false)?;

        // The switch.
        let toggle = Rect::from_ltrb(RIGHT, 70.0, RIGHT + 40.0, 92.0);
        let squircle = self.squircle;
        p.press(SQUIRCLE, Rect::from_ltrb(RIGHT, 68.0, RIGHT + 260.0, 94.0), |p| {
            p.fill(toggle, 11.0, if squircle { pal.accent } else { pal.off })?;
            p.circle(Point::new(if squircle { toggle.right - 11.0 } else { toggle.left + 11.0 }, 81.0), 8.0, pal.white)?;
            p.label(&otb_i18n::t("스퀘어클 앱 아이콘 사용"), 13.0, 400, TextAlign::Leading, Rect::from_ltrb(RIGHT + 52.0, 68.0, right, 94.0), pal.text)
        })?;

        // The pictures, made again only after a change.
        if self.stale {
            let pixels = (96.0 * p.scale()).round() as u32;
            let before = self.original.clone().filter(|_| self.selected.is_some());
            let after = self.result(pixels);
            self.pictures = (before.and_then(|b| Self::device_bitmap(p, &b)), after.and_then(|a| Self::device_bitmap(p, &a)));
            self.stale = false;
        }
        let half = (right - RIGHT - 10.0) / 2.0;
        for (i, name) in ["원본", "적용 미리보기"].iter().enumerate() {
            let x = RIGHT + i as f32 * (half + 10.0);
            p.fill(Rect::from_ltrb(x, 106.0, x + half, 258.0), 18.0, pal.card)?;
            let picture = if i == 0 { &self.pictures.0 } else { &self.pictures.1 };
            if let Some(bitmap) = picture {
                // SAFETY: a plain size read of a live bitmap.
                let size = unsafe { bitmap.GetSize() };
                let k = 96.0 / size.width.max(size.height).max(1.0);
                let (w, h, cx) = (size.width * k, size.height * k, x + half / 2.0);
                p.bitmap(bitmap, Rect::from_ltrb(cx - w / 2.0, 169.0 - h / 2.0, cx + w / 2.0, 169.0 + h / 2.0));
            }
            p.label(&otb_i18n::t(name), 12.0, 400, TextAlign::Center, Rect::from_ltrb(x, 228.0, x + half, 248.0), pal.muted)?;
        }
        p.label(&otb_i18n::t(&self.description), 12.5, 400, TextAlign::Leading, Rect::from_ltrb(RIGHT, 268.0, right, 292.0), pal.muted)?;

        // The five ways.
        let each = (right - RIGHT - 4.0 * 6.0) / 5.0;
        for (i, mode) in MODES.iter().enumerate() {
            let x = RIGHT + i as f32 * (each + 6.0);
            Self::button(p, pal, MODE + i as i32, Rect::from_ltrb(x, 302.0, x + each, 338.0), mode, self.draft.mode == i as i32)?;
        }
        Self::button(p, pal, IMPORT, Rect::from_ltrb(RIGHT, 350.0, RIGHT + 110.0, 384.0), "이미지 선택", false)?;
        Self::button(p, pal, COLOUR, Rect::from_ltrb(RIGHT + 118.0, 350.0, RIGHT + 208.0, 384.0), "바탕색", false)?;
        Self::button(p, pal, AUTO_COLOUR, Rect::from_ltrb(RIGHT + 216.0, 350.0, RIGHT + 332.0, 384.0), "자동 바탕색", false)?;
        if let Some([r, g, b, _]) = self.draft.colour {
            p.circle(Point::new(RIGHT + 356.0, 367.0), 11.0, otb_core::Color { r, g, b, a: 1.0 })?;
            p.outline(Rect::from_ltrb(RIGHT + 345.0, 356.0, RIGHT + 367.0, 378.0), 11.0, 1.0, pal.stroke)?;
        }

        // The artwork's size, for the two ways that make a tile.
        let sized = matches!(self.draft.mode, 2 | 3);
        let fade = if sized { 1.0 } else { 0.45 };
        let (mut ink, mut accent) = (pal.muted, pal.accent);
        (ink.a, accent.a) = (ink.a * fade, accent.a * fade);
        p.label(&format!("{} {}%", otb_i18n::t("그림 크기"), self.draft.percent), 13.0, 400, TextAlign::Leading, Rect::from_ltrb(RIGHT, 398.0, right, 420.0), ink)?;
        p.fill(TRACK, 3.0, pal.off)?;
        let knob = TRACK.left + TRACK.width() * (self.draft.percent - 40) as f32 / 60.0;
        p.fill(Rect::from_ltrb(TRACK.left, TRACK.top, knob, TRACK.bottom), 3.0, accent)?;
        p.circle(Point::new(knob, 435.0), 9.0, accent)?;
        Self::button(p, pal, EXPORT, Rect::from_ltrb(RIGHT, 458.0, RIGHT + 160.0, 492.0), "PNG / ICO로 내보내기", false)?;

        p.label(&otb_i18n::t(&self.status), 12.5, 400, TextAlign::Leading, Rect::from_ltrb(MARGIN, HEIGHT - 58.0, right - 130.0, HEIGHT - 22.0), pal.muted)?;
        Self::button(p, pal, APPLY, Rect::from_ltrb(right - 116.0, HEIGHT - 58.0, right, HEIGHT - 22.0), "이 앱에 적용", true)
    }

    fn pointer(&mut self, message: u32, at: Point) -> bool {
        let slider = Rect::from_ltrb(TRACK.left - 10.0, 422.0, TRACK.right + 10.0, 448.0);
        match message {
            WM_LBUTTONDOWN => {
                let search = at.x >= SEARCH_BOX.left && at.x < SEARCH_BOX.right && at.y >= SEARCH_BOX.top && at.y < SEARCH_BOX.bottom;
                if search != self.searching {
                    self.searching = search;
                    let mut editor = self.editor.borrow_mut();
                    editor.set_text(&self.query, now_ms());
                    otb_widgets::text_field_host::set_focus(&mut editor, HWND(self.window as *mut _), search, now_ms());
                }
                if matches!(self.draft.mode, 2 | 3) && at.x >= slider.left && at.x < slider.right && at.y >= slider.top && at.y < slider.bottom {
                    self.dragging = true;
                    self.draft.percent = Self::percent_at(at.x);
                    self.preview();
                }
                search || self.dragging
            }
            WM_MOUSEMOVE if self.dragging => {
                let next = Self::percent_at(at.x);
                if next != self.draft.percent {
                    self.draft.percent = next;
                    self.preview();
                }
                true
            }
            WM_LBUTTONUP if self.dragging => {
                self.dragging = false;
                true
            }
            _ => false,
        }
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        self.scroll -= f32::from(delta) / 120.0 * ROW * 2.0;
        true
    }

    fn pressed(&mut self, id: i32) {
        match id {
            CLOSE => self.close = true,
            ADD_APP => self.add_app(),
            SQUIRCLE => self.set_squircle(!self.squircle),
            IMPORT => self.import(self.draft.mode == 4),
            COLOUR => self.choose_colour(),
            AUTO_COLOUR => {
                self.draft.colour = None;
                self.preview();
            }
            EXPORT => self.export(),
            APPLY => self.save(),
            id if (MODE..MODE + 5).contains(&id) => {
                let mode = id - MODE;
                if mode >= 3 && self.imported.is_none() {
                    self.import(mode == 4);
                    return;
                }
                self.draft.mode = mode;
                self.preview();
            }
            id if id >= APP_ROW => {
                let index = (id - APP_ROW) as usize;
                if index < self.apps.len() {
                    self.choose(index);
                }
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_are_read_once_each_by_name() {
        let apps = read_apps(r#"[{"Name":"b","AppID":"B.App!x"},{"Name":"A","AppID":"C:\\a.exe"},{"Name":"dup","AppID":"b.app!X"},{"Name":"","AppID":"z"}]"#);
        assert_eq!(apps.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["A", "b"]);
        assert_eq!(apps[0].source, r"C:\a.exe");
        assert_eq!(apps[1].source, r"shell:AppsFolder\B.App!x");
    }

    /// PNG and ICO export of a tile made from an own image (no shell, no dialog): each image at its size.
    #[test]
    fn exports_a_png_and_an_ico_of_every_size() {
        // SAFETY: COM for WIC on this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let mut studio = IconStudio::new(Box::new(|_| {}));
        studio.apps = vec![App { name: "x".into(), identity: "x.exe".into(), source: "x.exe".into() }];
        studio.selected = Some(0);
        studio.imported = Some(DecodedIcon { width: 40, height: 20, bgra: [255u8, 0, 0, 255].repeat(800) });
        studio.draft = Choice { mode: 3, colour: Some([1.0, 1.0, 1.0, 1.0]), percent: 72 };
        let png = studio.export_bytes(false).expect("png");
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().expect("4")), 512);
        let ico = studio.export_bytes(true).expect("ico");
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), 9);
        for (i, &size) in icon_theme::ICO_SIZES.iter().enumerate() {
            let entry = &ico[6 + 16 * i..6 + 16 * (i + 1)];
            let offset = u32::from_le_bytes(entry[12..16].try_into().expect("4")) as usize;
            // Each image is a PNG whose header says its size.
            assert_eq!(&ico[offset + 1..offset + 4], b"PNG");
            assert_eq!(u32::from_be_bytes(ico[offset + 16..offset + 20].try_into().expect("4")), size);
        }
        // As it is (mode 4): a non-square image keeps its shape inside the square.
        studio.draft.mode = 4;
        assert_eq!(u32::from_be_bytes(studio.export_bytes(false).expect("png")[20..24].try_into().expect("4")), 512);
    }

    #[test]
    fn a_saved_rule_replaces_only_its_own_row() {
        let current = serde_json::json!([{"Identity":"A.exe","Mode":2,"Extra":1},{"Identity":"b","Mode":1}]);
        let next = with_rule(&current, "a.EXE", Some(serde_json::json!({"Identity":"a.EXE","Mode":4})));
        assert_eq!(next, serde_json::json!([{"Identity":"b","Mode":1},{"Identity":"a.EXE","Mode":4}]));
        assert_eq!(with_rule(&current, "b", None), serde_json::json!([{"Identity":"A.exe","Mode":2,"Extra":1}]));
        assert_eq!(hex([1.0, 0.5, 0.0, 1.0]), "#FF8000");
    }
}
