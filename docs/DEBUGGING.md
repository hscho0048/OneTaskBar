# Focused debugging

Use this routing table before reading source. Every fixture runs with its own data folder (`ONETASKBAR_DATA_FOLDER`
under `.qa-data`), never the user's data, and none takes over the taskbar or changes Windows settings. The runner prints
one result per fixture, then the location of `summary.json`; open the failing fixture's `output.txt` and its PNGs.
A passing fixture does not prove behaviour on hardware that was absent.

```powershell
./Build.ps1 -SkipTests
./tools/Test-UI.ps1 -List
./tools/Test-UI.ps1 -Area Panels
# Everything, as CI's local counterpart:
./tools/Test-UI.ps1 -Area All
```

Single tools (`target\debug\otb-qa.exe`, built by `cargo build -p otb-qa`):

| Command | What it shows |
| --- | --- |
| `otb-qa dock-preview --self-test` | Dock layout, drag reorder, no repaint from pointer moves inside one app |
| `otb-qa dock-preview 60 --release-table` (`OTB_QA_ONLY`, `OTB_QA_REPEAT`) | Each panel opened, closed, released after 30 s and dropped: private WS, commit and VRAM at each step |
| `otb-qa captures FOLDER` | Launcher panels, settings and the icon editor drawn off screen at 1x and 2x, light and dark |
| `otb-qa widget-pictures FOLDER [--scale 1]` | Every widget kind on its card over this PC's wallpaper |
| `otb-qa widget-host FOLDER` | Widget host start/stop cycles, editing, sleep while covered |
| `otb-qa flight-check FOLDER` | Media window flight on its own windows: guard lease entries and VRAM per round |
| `otb-qa phase1-samples --out DIR` | G2 corners next to circles at 1x and 2x |

Idle CPU and memory of a running copy: `tools\Measure-Runtime.ps1 -Rust -IsolatedFixture -Executable target\release\OneTaskBarNative.exe -DataDirectory <isolated folder>`; start the app with the same `ONETASKBAR_DATA_FOLDER`, and open panels by name with `OneTaskBarNative.exe --open-panel <name>` (names in `crates/otb-app/src/control.rs`).

| Symptom | Read first | Check with |
| --- | --- | --- |
| Dock layout, pins, running dots, previews, auto-hide, clock | `otb-dock` (`dock.rs` owns state and frames, `layout.rs`, `surfaces.rs`, `paint.rs`, `status.rs`) | `dock-preview --self-test` |
| Taskbar takeover, restore after a crash | `otb-dock/src/takeover.rs`, `otb-guard` (lease), `otb-guard-bin` | guard lease file; `--restore` |
| A panel (calendar, quick settings, notices, Start, all apps, search, overview, switcher) | `otb-launcher/src/panel.rs` (open/close, release after 30 s, hit-testing), then the panel's module | `captures`, `--release-table` |
| Quick settings tiles and toggles | `otb-launcher/src/quick.rs`, `quick_model.rs` (catalog, saved keys) | `captures` |
| Dynamic Island, Now Bar, activity chips | `otb-island`, `otb-launcher/src/now_bar.rs`, `activity_chips.rs`, `otb-activity` | dock-preview with the island on |
| Desktop widgets, gallery, full-screen media, media window flight | `otb-desktop` (`widgets.rs` host, `tiles*.rs`, `card.rs`, `flight.rs`), `otb-launcher/src/gallery.rs`, `fullscreen.rs` | `widget-host`, `widget-pictures`, `flight-check` |
| Settings pages, writes, search | `otb-settings` (`pages_a.rs`, `pages_b.rs`, `blocks.rs`, `window.rs`), actions in `otb-app/src/settings_host.rs` | `captures` |
| App icons, squircle theme, icon editor | `otb-shell/src/icon_theme.rs`, `icons.rs`, `otb-settings/src/icon_studio.rs` | `captures` (icon editor) |
| Corners, glass, colours | `otb-theme` (`geometry.rs` G2/circle/pill, `material.rs`, `fluid_look.rs`) | `phase1-samples` |
| Audio, Wi-Fi, brightness, battery, weather, updates | `otb-system`, `otb-winrt` | crate tests |
| Notifications, banners, Windows popups hidden | `otb-winrt/src/notification_feed.rs`, `otb-launcher/src/notice.rs`, `banners.rs` | real device |
| Settings file, pins, data folder, the C# app running | `otb-storage` (`store.rs`, `schemas.rs`) | crate tests |
| Sign-in start, desktop menu entry, notification link, update install | `otb-shell` (`logon.rs`, `menu_entry.rs`, `outside.rs`, `maintenance.rs`) | crate tests (nothing is registered) |
| Idle wake-ups | the owner loop's `next_wake` chain in `otb-app/src/main.rs` | `Measure-Runtime.ps1 -Rust` |
