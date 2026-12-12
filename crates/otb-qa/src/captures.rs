//! `otb-qa captures FOLDER`: the launcher panels, the settings window and the icon editor drawn off screen at 1x and
//! 2x (FOLDER/<panel>-1x.png, -2x.png), light and dark, without changing the monitor's scale. The plate is the glass
//! tint and rim without the live backdrop blur (composition only). Data from ONETASKBAR_DATA_FOLDER; changes nothing.

use otb_gfx::{ComApartment, GraphicsDevice};
use otb_launcher::panel::{PanelContent, render_offscreen};
use otb_theme::ThemeStyle;

struct Quiet;

impl otb_settings::model::Host for Quiet {
    fn changed(&self, _key: &str) {}
    fn action(&self, _name: &str, _value: i32) -> String {
        String::new()
    }
    fn state(&self, _name: &str) -> bool {
        false
    }
}

impl otb_settings::pages_b::Ask for Quiet {
    fn place(&self, _place: String, _reply: otb_settings::pages_b::Reply) {}
    fn update(&self, _betas: bool, _reply: otb_settings::pages_b::Reply) {}
}

fn shoot<C: PanelContent>(device: &GraphicsDevice, folder: &std::path::Path, name: &str, radius: f32, mut make: impl FnMut(bool) -> C) -> usize {
    let mut saved = 0;
    for (dark, tone) in [(false, "light"), (true, "dark")] {
        let look = ThemeStyle { dark, ..ThemeStyle::default() };
        for scale in [1.0f32, 2.0] {
            let path = folder.join(format!("{name}-{tone}-{}x.png", scale as u32));
            match render_offscreen(device, &mut make(dark), look, radius, scale, &path) {
                Ok(()) => saved += 1,
                Err(e) => eprintln!("{name} {tone} {scale}x: {e}"),
            }
        }
    }
    saved
}

pub fn run(args: &[String]) -> i32 {
    let Some(folder) = args.first().map(std::path::PathBuf::from) else {
        eprintln!("usage: otb-qa captures FOLDER");
        return 2;
    };
    let Ok(_com) = ComApartment::sta() else { return 1 };
    let Ok(device) = GraphicsDevice::new() else { return 1 };
    let store = otb_storage::DataStore::from_env;
    let mut saved = 0;
    saved += shoot(&device, &folder, "calendar", 30.0, |_| otb_launcher::Calendar::default());
    saved += shoot(&device, &folder, "quick", otb_launcher::quick::RADIUS, |_| otb_launcher::Quick::new(store(), otb_launcher::QuickServices::default()));
    saved += shoot(&device, &folder, "notices", otb_launcher::notice::RADIUS, |_| {
        let mut n = otb_launcher::Notices::new(otb_launcher::NoticeServices::default());
        n.probe_sample(false);
        n
    });
    saved += shoot(&device, &folder, "start", otb_launcher::start::RADIUS, |_| otb_launcher::start::Start::new(store()));
    saved += shoot(&device, &folder, "all-apps", otb_launcher::drawer::RADIUS, |_| otb_launcher::drawer::Drawer::new(store()));
    saved += shoot(&device, &folder, "search", otb_launcher::search::RADIUS, |_| otb_launcher::search::Search::new(store()));
    saved += shoot(&device, &folder, "gallery", otb_launcher::gallery::RADIUS, |_| {
        let mut g = otb_launcher::gallery::Gallery::new();
        g.prepare(1, 0, None);
        g
    });
    saved += shoot(&device, &folder, "app-picker", 28.0, |_| otb_launcher::app_picker::AppPicker::default());
    saved += shoot(&device, &folder, "settings", 28.0, |dark| {
        let mut s = otb_settings::window::Settings::new(otb_settings::window::SettingsServices { host: Box::new(Quiet), ask: std::rc::Rc::new(Quiet), classic: false });
        s.set_dark(dark);
        // The finished page, not its cards on their way in.
        s.set_motion(false);
        s
    });
    saved += shoot(&device, &folder, "icon-editor", 28.0, |dark| {
        let mut i = otb_settings::icon_studio::IconStudio::new(Box::new(|_| {}));
        i.set_dark(dark);
        i
    });
    // The Fluid look's plate (field and rim), by day and by night.
    for (day, tone) in [(true, "day"), (false, "night")] {
        let look = ThemeStyle { version: 100, fluid: true, day, dark: !day, ..ThemeStyle::default() };
        match render_offscreen(&device, &mut otb_launcher::Calendar::default(), look, 30.0, 2.0, &folder.join(format!("calendar-fluid-{tone}-2x.png"))) {
            Ok(()) => saved += 1,
            Err(e) => eprintln!("calendar fluid {tone}: {e}"),
        }
    }
    println!("captures: {saved} pictures in {}", folder.display());
    i32::from(saved == 0)
}
