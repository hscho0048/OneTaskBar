//! What the settings window shows (`SettingsModel.h`, `SettingsPages.cpp`'s helpers): the C# WelcomeWindow's sections,
//! each a column of blocks, and settings.json as the pages read and write it. Every write goes through the store's
//! locked edit of the whole map, so keys the pages do not know (and the C++ / C# ones) stay as they are; nothing is
//! written while the C# app runs.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::{Map, Value};

/// A block's kind (`settings::Kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The small accent title that starts a group (a card of its own at the top level).
    Heading,
    /// A wrapped text (`text` when it changes).
    Note,
    /// A title, a description and a switch.
    Toggle,
    /// Two chips at the right.
    Choice,
    /// A title and chips: `columns` equal ones, or wrapped when 0.
    Chips,
    /// The Fluid glow chips with their colour dots.
    Glow,
    /// Action chips in a row (wrapping), or one across the page.
    Buttons,
    Slider,
    /// A drop-down list with an optional title above and note below.
    Combo,
    /// The four desktop style cards.
    DesktopStyle,
    /// A header that shows `children`.
    Expander,
    /// A text box with a button.
    Input,
    /// The desktop PC watts number box.
    Power,
    /// A label and a value (software information).
    Info,
    /// The battery preview and its button.
    Charge,
    /// The wallpaper preset pair.
    Wallpaper,
}

pub type Get = Rc<dyn Fn() -> i32>;
pub type Set = Rc<dyn Fn(i32)>;
pub type Text = Rc<dyn Fn() -> String>;
pub type Flag = Rc<dyn Fn() -> bool>;
pub type Submit = Rc<dyn Fn(&str)>;

/// One block of a page.
#[derive(Clone)]
pub struct Block {
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    pub options: Vec<String>,
    pub get: Option<Get>,
    pub set: Option<Set>,
    pub text: Option<Text>,
    pub submit: Option<Submit>,
    pub visible: Option<Flag>,
    pub enabled: Option<Flag>,
    /// A disabled block is drawn faded (some, like the material tuning, are left looking alike).
    pub faded: bool,
    pub children: Vec<Block>,
    pub low: i32,
    pub high: i32,
    pub step: i32,
    pub columns: usize,
    pub unit: &'static str,
    pub symbol: &'static str,
    /// Buttons, Note: the C# Margin.
    pub margin: [f32; 4],
    pub stretch: bool,
    pub masked: bool,
    pub bold: bool,
    /// Expander: a chip (`detail` its open label) rather than a header row.
    pub chip: bool,
    /// Chips: action chips under the choices.
    pub extra: Vec<String>,
    pub extra_set: Option<Set>,
    /// Note.
    pub size: f32,
    pub muted: bool,
    /// Not acted on by the native app yet: shown on the "미구현 기능" page instead of its own.
    pub missing: bool,
}

impl Block {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            title: String::new(),
            detail: String::new(),
            options: Vec::new(),
            get: None,
            set: None,
            text: None,
            submit: None,
            visible: None,
            enabled: None,
            faded: true,
            children: Vec::new(),
            low: 0,
            high: 100,
            step: 1,
            columns: 0,
            unit: "",
            symbol: "desktops",
            margin: [15.0, 8.0, 15.0, 8.0],
            stretch: false,
            masked: false,
            bold: false,
            chip: false,
            extra: Vec::new(),
            extra_set: None,
            size: 13.0,
            muted: true,
            missing: false,
        }
    }

    pub fn value(&self) -> i32 {
        self.get.as_ref().map_or(0, |g| g())
    }

    pub fn shown(&self) -> bool {
        self.visible.as_ref().is_none_or(|v| v())
    }

    pub fn active(&self) -> bool {
        self.enabled.as_ref().is_none_or(|e| e())
    }

    pub fn with_detail(mut self, detail: &str) -> Self {
        self.detail = detail.to_owned();
        self
    }

    pub fn when(mut self, visible: impl Fn() -> bool + 'static) -> Self {
        self.visible = Some(Rc::new(visible));
        self
    }

    pub fn missing(mut self) -> Self {
        self.missing = true;
        self
    }
}

/// A page.
#[derive(Clone)]
pub struct Section {
    pub name: String,
    pub icon: &'static str,
    pub blocks: Vec<Block>,
    pub visible: Option<Flag>,
    pub summary: String,
    pub keywords: String,
}

impl Section {
    pub fn new(name: &str, icon: &'static str, blocks: Vec<Block>) -> Self {
        Self { name: name.to_owned(), icon, blocks, visible: None, summary: String::new(), keywords: String::new() }
    }
}

/// settings.json as the window shows it: read on opening and after every change.
#[derive(Default)]
pub struct Prefs {
    data: Map<String, Value>,
}

impl Prefs {
    pub fn load(&mut self) {
        let value = otb_storage::DataStore::from_env().load_value("settings.json").ok().flatten();
        self.data = match value {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
    }

    pub fn flag(&self, key: &str, fallback: bool) -> bool {
        self.data.get(key).and_then(Value::as_bool).unwrap_or(fallback)
    }

    pub fn int(&self, key: &str, fallback: i32) -> i32 {
        self.data.get(key).and_then(Value::as_f64).map_or(fallback, |v| v as i32)
    }

    pub fn text(&self, key: &str, fallback: &str) -> String {
        self.data.get(key).and_then(Value::as_str).unwrap_or(fallback).to_owned()
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.data.get(key).and_then(Value::as_array).map(|items| items.iter().map(|v| v.as_str().unwrap_or_default().to_owned()).collect()).unwrap_or_default()
    }

    pub fn has(&self, key: &str) -> bool {
        self.data.contains_key(key)
    }

    /// Writes through the store's locked edit and reads the file again; false (nothing changed) when refused.
    pub fn edit(&mut self, change: impl FnOnce(&mut Map<String, Value>)) -> bool {
        let store = otb_storage::DataStore::from_env();
        if !store.writable() {
            return false;
        }
        let edited = store.edit_settings_map(change);
        if let Err(e) = &edited {
            tracing::warn!(target: "settings", "not saved: {e}");
        }
        self.load();
        edited.is_ok()
    }
}

/// What a page asks of the running app.
pub trait Host {
    /// A setting was written (its name in settings.json): apply it.
    fn changed(&self, key: &str);
    /// An app action ("replace", "autohide", "quit", ...) with its argument; a status line or empty.
    fn action(&self, name: &str, value: i32) -> String;
    /// The state of an app switch that is not in settings.json ("replace", "autohide", "startup").
    fn state(&self, name: &str) -> bool;
}

/// What the pages share: the settings, the app, the status line and a redraw.
pub struct Context {
    pub prefs: RefCell<Prefs>,
    pub host: Box<dyn Host>,
    pub status: RefCell<String>,
    pub dirty: std::cell::Cell<bool>,
    /// The window that owns file and colour dialogs.
    pub window: std::cell::Cell<isize>,
}

impl Context {
    pub fn new(host: Box<dyn Host>) -> Rc<Self> {
        let mut prefs = Prefs::default();
        prefs.load();
        Rc::new(Self { prefs: RefCell::new(prefs), host, status: RefCell::new(String::new()), dirty: std::cell::Cell::new(false), window: std::cell::Cell::new(0) })
    }

    pub fn say(&self, line: &str) {
        *self.status.borrow_mut() = line.to_owned();
        self.dirty.set(true);
    }
}

const REFUSED: &str = "C# One TaskBar가 켜져 있어 저장하지 않았습니다";

/// The shared pieces of every page: reading, writing and telling the app.
#[derive(Clone)]
pub struct Writer(pub Rc<Context>);

impl Writer {
    pub fn flag(&self, key: &str, fallback: bool) -> bool {
        self.0.prefs.borrow().flag(key, fallback)
    }

    pub fn int(&self, key: &str, fallback: i32) -> i32 {
        self.0.prefs.borrow().int(key, fallback)
    }

    pub fn text(&self, key: &str, fallback: &str) -> String {
        self.0.prefs.borrow().text(key, fallback)
    }

    pub fn list(&self, key: &str) -> Vec<String> {
        self.0.prefs.borrow().list(key)
    }

    /// Writes `change` and tells the app `key` changed; the status line says when it could not.
    pub fn write(&self, key: &str, change: impl FnOnce(&mut Map<String, Value>)) -> bool {
        let saved = self.0.prefs.borrow_mut().edit(change);
        if !saved {
            self.0.say(&otb_i18n::t(if otb_storage::csharp_running() { REFUSED } else { "설정을 저장하지 못했습니다" }));
            return false;
        }
        self.0.say("");
        self.0.host.changed(key);
        true
    }

    pub fn set_bool(&self, key: &str, value: bool) -> bool {
        self.write(key, |m| {
            m.insert(key.to_owned(), Value::Bool(value));
        })
    }

    pub fn set_int(&self, key: &str, value: i32) -> bool {
        self.write(key, |m| {
            m.insert(key.to_owned(), Value::from(value));
        })
    }

    /// An empty text is stored as null, as the C# properties are.
    pub fn set_text(&self, key: &str, value: &str) -> bool {
        self.write(key, |m| {
            m.insert(key.to_owned(), if value.is_empty() { Value::Null } else { Value::String(value.to_owned()) });
        })
    }

    pub fn set_list(&self, key: &str, values: &[String]) -> bool {
        self.write(key, |m| {
            m.insert(key.to_owned(), Value::Array(values.iter().map(|v| Value::String(v.clone())).collect()));
        })
    }

    pub fn act(&self, name: &str, value: i32) {
        let line = self.0.host.action(name, value);
        self.0.say(&line);
    }

    pub fn state(&self, name: &str) -> bool {
        self.0.host.state(name)
    }
}

pub fn heading(title: &str) -> Block {
    Block { title: title.to_owned(), ..Block::new(Kind::Heading) }
}

pub fn note(text: &str, margin: [f32; 4]) -> Block {
    Block { detail: text.to_owned(), margin, ..Block::new(Kind::Note) }
}

pub fn toggle(title: &str, detail: &str, get: impl Fn() -> bool + 'static, set: impl Fn(bool) + 'static) -> Block {
    Block { title: title.to_owned(), detail: detail.to_owned(), get: Some(Rc::new(move || i32::from(get()))), set: Some(Rc::new(move |v| set(v != 0))), ..Block::new(Kind::Toggle) }
}

/// A switch kept in settings.json.
pub fn pref(w: &Writer, title: &str, detail: &str, key: &'static str, fallback: bool) -> Block {
    let (r, s) = (w.clone(), w.clone());
    toggle(title, detail, move || r.flag(key, fallback), move |v| {
        s.set_bool(key, v);
    })
}

/// ChoiceRow: false is the left chip.
pub fn choice(w: &Writer, title: &str, detail: &str, key: &'static str, fallback: bool, off: &str, on: &str) -> Block {
    Block { kind: Kind::Choice, options: vec![off.to_owned(), on.to_owned()], ..pref(w, title, detail, key, fallback) }
}

pub fn chips(title: &str, options: &[&str], columns: usize, get: impl Fn() -> i32 + 'static, set: impl Fn(i32) + 'static) -> Block {
    Block { title: title.to_owned(), options: options.iter().map(|s| (*s).to_owned()).collect(), columns, get: Some(Rc::new(get)), set: Some(Rc::new(set)), ..Block::new(Kind::Chips) }
}

/// Chips kept in settings.json as an index clamped to the options.
pub fn pref_chips(w: &Writer, title: &str, options: &[&str], columns: usize, key: &'static str, fallback: i32) -> Block {
    let (r, s) = (w.clone(), w.clone());
    let high = options.len() as i32 - 1;
    chips(title, options, columns, move || r.int(key, fallback).clamp(0, high), move |v| {
        s.set_int(key, v);
    })
}

pub fn buttons(labels: &[&str], press: impl Fn(usize) + 'static, margin: [f32; 4]) -> Block {
    Block { options: labels.iter().map(|s| (*s).to_owned()).collect(), set: Some(Rc::new(move |i| press(i as usize))), margin, ..Block::new(Kind::Buttons) }
}

#[allow(clippy::too_many_arguments)]
pub fn slider(title: &str, symbol: &'static str, low: i32, high: i32, step: i32, unit: &'static str, get: impl Fn() -> i32 + 'static, set: impl Fn(i32) + 'static) -> Block {
    Block { title: title.to_owned(), symbol, low, high, step, unit, get: Some(Rc::new(get)), set: Some(Rc::new(set)), ..Block::new(Kind::Slider) }
}

#[allow(clippy::too_many_arguments)]
pub fn pref_slider(w: &Writer, title: &str, symbol: &'static str, key: &'static str, fallback: i32, low: i32, high: i32, step: i32, unit: &'static str) -> Block {
    let (r, s) = (w.clone(), w.clone());
    slider(title, symbol, low, high, step, unit, move || r.int(key, fallback).clamp(low, high), move |v| {
        s.set_int(key, v);
    })
}

pub fn combo(title: &str, options: Vec<String>, get: impl Fn() -> i32 + 'static, set: impl Fn(i32) + 'static) -> Block {
    Block { title: title.to_owned(), options, get: Some(Rc::new(get)), set: Some(Rc::new(set)), size: 15.0, ..Block::new(Kind::Combo) }
}

/// A combo whose choices are saved as these strings.
pub fn text_combo(w: &Writer, title: &str, key: &'static str, fallback: &'static str, values: Vec<String>, labels: Vec<String>) -> Block {
    let (r, s) = (w.clone(), w.clone());
    let (a, b) = (values.clone(), values);
    combo(title, labels, move || a.iter().position(|v| *v == r.text(key, fallback)).map_or(-1, |i| i as i32), move |i| {
        if let Some(v) = b.get(i as usize) {
            s.set_text(key, v);
        }
    })
}

pub fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;
    impl Host for Quiet {
        fn changed(&self, _key: &str) {}
        fn action(&self, _name: &str, _value: i32) -> String {
            String::new()
        }
        fn state(&self, _name: &str) -> bool {
            false
        }
    }

    #[test]
    fn blocks_read_their_defaults_and_show_by_default() {
        let w = Writer(Context::new(Box::new(Quiet)));
        let b = pref_slider(&w, "x", "desktops", "NoSuchKey_Test", 12, 0, 16, 1, "px");
        assert_eq!(b.value(), 12);
        assert!(b.shown() && b.active());
        assert_eq!(file_name("C:\\a\\b.wav"), "b.wav");
        let c = pref_chips(&w, "x", &["a", "b"], 2, "NoSuchKey_Test2", 9);
        assert_eq!(c.value(), 1);
    }
}
