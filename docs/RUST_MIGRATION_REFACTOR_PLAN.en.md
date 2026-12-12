# OneTaskBar: Full Rust Migration, Refactoring and Continuous-Curvature (G2 Squircle) Master Plan

- **Written**: 2026-12-10
- **Scope**: all of `native/src/` (367 files, 70,589 lines), `native/packaging/`, `native/tools/`, `.github/workflows/`, root `tools/`, the orphan root file `QuickWidgetChecks.cs`, and the legacy C# `src/` (392 files, 48,831 lines)
- **Curvature reference spec**: `c:\Users\choho\note-taking\docs\continuous-corner-curvature-plan.md`
- **Current environment**: `rustc 1.94.0` / `cargo 1.94.0` confirmed installed
- **Cross-check against the code (2026-12-10)**: about 470 `file:line` claims in this document were compared with `native/src`. Wrong numbers, wrong citation locations and overstated defect descriptions were corrected. **Items that static reading could not settle and that must be confirmed on a running build or by measurement before implementation**: clipping of the `"9+"` badge on the vertical dock and the top edge of the Island media rim (§2.2); how much memory `Trim()` really reclaims for hidden surfaces and every MiB/VRAM estimate (§4); the per-frame regeneration claims for Island, MediaCard, DetailPanel and SearchPanel (§5.2–5.3); parts of §6.2 #4 (thread vs. `SettingsWindow` lifetime), #12 (deadlock reproduction), #15 (destruction order), #16 and #17; most Takeover / app-bar / DPI / multi-monitor items in §6.3; the count of dead `SettingsPages` blocks in §7.2.

---

## 0. Overview and Quantitative Targets

### 0.1 Summary of the full codebase review

| Item | Current state (measured) | Notes |
| --- | --- | --- |
| Active native (C++) source | `native/src/` **367 files / 70,589 lines** (`MinGW-w64` C++20, Win32 + D3D11 + D2D1.1 + DirectWrite + WIC + DirectComposition + hand-written WinRT ABI) | Everything is compiled through `GLOB_RECURSE` at `CMakeLists.txt:25` |
| Legacy C# source | `src/` **392 files / 48,831 lines** (.NET Framework 4.8 WPF) | Still coupled in four places: `.github/workflows/signed-candidate.yml`, `Build-Package.ps1 -> tools/Setup.cs`, `Make-LocTables.pl -> src/Loc*.cs`, `Package.appxmanifest` |
| Test and probe code shipped in production | **21 Check/Probe files (~3,789 lines) + probes embedded in production classes/CLI (~900 lines) = about 4,700 lines** | Always compiled into the shipped binary `OneTaskBarNative.exe` |
| Corner-curvature API usage (`native/src`) | `FillRoundedRectangle` **113 (51 files)**, `DrawRoundedRectangle` **68 (21 files)**, `CreateRoundedRectangleGeometry` **23 (14 files)**, `D2D1::RoundedRect` **194 (54 files)** vs. `\bSquircle\(` **16 (10 files; includes declarations, `iconshape::` and `IconStudio::`; real calls of `otb::Squircle` number 7)** | Of 25 `Surface::SetGlassShape` calls, the 22 production ones all use `squircle=false` (**`squircle=true` appears only in the two probe/demo calls at `main.cpp:184,866`**; the remaining one is `SettingsProbe.cpp:118`) |
| Circle API usage (`native/src`) | `FillEllipse / DrawEllipse / CreateEllipseGeometry` **64 (24 files)** plus many true circles drawn with `FillRoundedRectangle` | Circular elements must not be turned into rounded squares by the G2 conversion |
| Memory baseline (`docs/HANDOFF.md` A1A4) | Fresh idle Private WS: **124 MiB (stable) / 162 MiB (beta)**<br>Used Private WS: **161 MiB (stable) / 221 MiB (beta)**<br>(Fresh has no media; Used is after a panel tour with media playing, so the two are not like-for-like. Main + guard combined, elevated helper excluded) | Main causes: 22 surfaces created at start, GPU swap chains not released on hide, many watchers, unbounded caches |

### 0.2 Four goals and quantitative criteria (KPIs)

1. **Unify on continuous curvature (G2 squircle) and keep every circle 100% round**
   - Replace today's mixed curvature (`n=2.0` arc, `n=2.6` Island Soft, `n=3.2` Island Tile, `n=5.0` `Shapes::Squircle`, `n=2.8` `IconShape`) with one G2 engine (`CornerShape::{ContinuousG2, Circle, Pill}`).
   - Every circular element (`w == h`, `r >= w/2`, `50%` / `Ellipse`) stays a true `Circle`, no exceptions.
   - Every nested container follows the concentric rule `inner = max(0, outer - padding)` and the flush-border inset rule.
2. **Lower memory use**
   - Fresh idle Private WS: **124–162 MiB → 45–65 MiB or less**
   - Used Private WS (after using every panel): **161–221 MiB → 80–100 MiB or less** (about 55–65% less)
3. **Remove the risks in the existing code**
   - Remove, through Rust ownership/typing and architectural fixes: **5** P0 security / privilege-boundary issues, **16** P0 memory-safety / UAF / buffer-overflow / deadlock / SEH-UB issues (18 reviewed; 2 turned out not to be defects when checked against the code), and **16+** P1 crash-recovery, data-integrity and functional bugs.
4. **Lower CPU/GPU use and smoother animation**
   - Remove constant idle polling (`PinnedTray` 1 Hz `PrintWindow`, `Dock` full repaint every 700 ms, `LiveSources` 1 s settings re-parse and 3 s taskbar UIA, `InputIndicator` 250 ms, `FullscreenMedia` 500 ms) → idle CPU **below 0.05%**.
   - Merge the stacked speed settings (`FluidSpeedPercent * FluidMotionSpeed`, up to 4×) into one speed setting, remove the per-tick step-vector copy in `FrameClock::Tick`, remove the message-less blocking in `RunMessageLoop`, and drive all animation from one VSync `FrameClock` plus DirectComposition GPU visual transforms.

---

## 1. Continuous-Curvature (G2) Conversion Design

The core ideas of the reference document `continuous-corner-curvature-plan.md` are adapted to the Windows Direct2D / DirectComposition / WIC architecture.

### 1.1 Interpreting and mapping the reference spec for Windows/Direct2D

- **Core principle**: an ordinary arc corner (`RoundedRect`, G1 tangent-continuous) jumps in curvature from `0` on the straight edge to `1/r` at the corner, which produces a visible seam. A continuous-curvature (G2, Apple-style squircle) corner joins the straight edge to the corner centre with curvature that rises and falls smoothly from 0, using cubic Béziers (or a G2 clothoid approximation).
- **Mapping of the spec's principles**:
  - **Single token ladder**: replace the dozens of hard-coded radii with one `RadiusToken` source.
  - **Small-radius rule (`< 8px`)**: for chips, progress bars and icon internals under 8 DIP the visual difference is negligible, so keep the existing lightweight form or clamp to the lowest standard G2 token, and add no extra layer overhead.
  - **Capsule / pill (`Pill`, `w != h` and `r >= min(w,h)/2`)**: the radius clamps to half the short side, so the semicircular end cap is kept.
  - **Circle (`Circle`, `w == h` and `r >= w/2`, or `Ellipse`)**: applying a squircle would turn a circle into a rounded square, so **never squircle it; keep it 100% circular**.
  - **Concentricity**: an inner element's radius always follows `max(0, outer_radius - padding)`.
  - **Clip, stroke, glass and refraction in one shape**: the `overflow:hidden` child clip, the outer border, the `HostBackdrop` glass clip and the `Refraction` SDF all share the same G2 path, which removes 1 px gaps and corner protrusion.

- **The mixed curvature (4+1 kinds) in the current C++ code**:
  1. `D2D1::RoundedRect` / `CreateRoundedRectangleGeometry` / `FluidLook::Membrane` (`ui/FluidLook.cpp:226`, `k = 0.5523f`): G1 arc (`n=2.0`). 194 uses in 54 files, plus all 22 production `Surface::SetGlassShape` calls.
  2. `ui/Shapes.cpp:37-54` (`Squircle(bounds, radius, exponent = 5)`): super-ellipse `n=5.0`, 49 points per corner (48 divisions) through `AddLines` (a 196-point polyline in total), a 392-byte `Table` copied by value on every call, and the path rebuilt every time. The `n=5.0` callers are only `main.cpp:188,870` (probe/demo), `gfx/Surface.cpp:314` (reached through `squircle=true` at `main.cpp:184,866`) and `Dock.cpp:728`.
  3. `island/IslandSquircle.cpp:39,49,67,79`: `kSoft = 2.6` and `kTile = 3.2` are mixed. In particular `Outline()` (`:44-51`) uses an arc (`n=2.0`) while `radius >= half - 0.5f` and switches abruptly to `n=2.6` as the radius shrinks, so the corner pops mid-morph (at `height ≈ 93`).
  4. `ui/IconShape.cpp:18,235-267`: `kExponent = 2.8` for app/folder icons only (96 cubic Béziers, cached).
  5. `system/NotificationImages.cpp:158-169`: a CPU arc SDF (`size * 0.2f`, `sqrt(dx*dx + dy*dy)`).

### 1.2 One G2 geometry engine (`otb-theme::geometry`)

The Rust `otb-theme` crate holds a **single geometry engine**.

```rust
pub enum CornerShape {
    /// G2 continuous curvature (default smoothing = 0.60, Apple-style continuous corner).
    /// Three cubic Béziers per corner (12 segments in total) join straight -> maximum curvature -> straight with G2 continuity.
    /// Also converges continuously to a capsule as radius approaches min(w,h)/2 - eps, so there is no morph pop.
    ContinuousG2 { radius: f32, smoothing: f32 },
    /// Circle: forces FillEllipse / DrawEllipse / CreateEllipseGeometry (never a squircle)
    Circle,
    /// Capsule / pill: w != h, r = min(w, h) / 2, keeps round end caps
    Pill,
    /// App-icon mask only (separated so the old iconshape::kExponent=2.8 or G2 can be chosen)
    IconSquircle,
}
```

- **Polyline → cubic Béziers + LRU geometry cache**:
  - Replace the 196-segment polyline in `Shapes.cpp` with three cubic Béziers per corner (`AddBezier`, 12 segments per rectangle). That cuts the vertex count 16× and gives a G2 curve without faceting even at high DPI (100%–300%).
  - `GeometryCache`: an LRU cache of `ID2D1PathGeometry` keyed by `(width_q, height_q, radius_q, shape_kind, groove_opt)` (for example 128 entries), so no geometry is regenerated per frame.
- **`RadiusToken` single token system**:
  - `micro = 2.0`, `media_xs = 4.0`, `chip = 8.0` (`--radius-chip`), `control_sm = 10.0`, `control = 12.0` (`--radius-control` / input boxes and combos), `card_sm = 16.0` (`--radius-tile`), `card = 22.0` (`--radius-panel`), `panel = 24.0–28.0`, `window = 28.0` (`--radius-dialog`), `launcher = 32.0`, `island_card = 38.0–46.0`.
  - Concentric helper: `pub fn concentric(outer: f32, inset: f32) -> f32 { (outer - inset).max(0.0) }`.
- **One stroke and SDF rule**:
  - `draw_g2_stroke(ctx, rect, shape, width, brush)` always computes `inset = width * 0.5` and `inner_radius = (radius - inset).max(0.0)`, which structurally prevents 0.125–0.4 DIP gaps, bleed outside the clip, and negative radii.
  - `Surface::set_glass_shape` (`gfx/Surface.cpp:303-325`): fix the bug that the `squircle` argument is neither stored in nor compared by the cache key (only `glassRadius` / `glassShape` are compared, `:305-307`), make `CornerShape` itself the cache key, and switch every rounded panel, popup and card surface to the G2 path as a DComp `ICompositionClip` by default (circular surfaces such as the Dock Start button state `CornerShape::Circle` explicitly, and the capsule dock bar states `CornerShape::Pill`).
  - `FluidLook::Membrane` (`ui/FluidLook.cpp:226-263`): build G2 corners plus the groove cut-out instead of the `k = 0.5523f` arc Béziers.
  - `Refraction` SDF (`ui/Refraction.cpp:36-51`): replace the arc SDF with a G2 SDF (or the same G2 distance function in a D2D/HLSL GPU shader) so the glass outer clip and the refraction rim match 100%.
  - `NotificationImages.cpp:158-169`: replace the CPU arc SDF (`size * 0.2f`) with a GPU G2 clip or a G2 SDF (including the +0.5 rounding/premultiply fix).

### 1.3 Per-area conversion matrix (G2 vs. keep circle vs. keep capsule)

#### A. `core` / `gfx` / `ui` (`native/src/gfx/*`, `native/src/ui/*`)

| File:line | Symbol / element | Current implementation and radius | Target class and change |
| --- | --- | --- | --- |
| `gfx/Surface.cpp:303-325` | `Surface::SetGlassShape` | Default arc with `squircle=false` (all 22 production calls); `squircle` argument not in the cache key | **Make `G2` the default** and put `CornerShape` in the cache key (explicit `Circle`/`Pill` support) |
| `ui/Shapes.cpp:37-54` | `Squircle` | `n=5.0`, 196-point polyline, 392 B `Table` copied every call | **Retire it; replace with the 12-Bézier G2 of `otb-theme::geometry` plus the cache** |
| `ui/IconShape.cpp:18,235-267` | `iconshape::Squircle` / `FillSquircle` | `kExponent=2.8`, 96 Béziers | Keep `CornerShape::IconSquircle` separate (or make it a G2 option) and share `otb-theme::geometry` |
| `ui/Material.cpp:32,78,89,106,113,124,193,204,216` | `Flat`, `LensRim`, `GlassPlate`, `Outline`, `Film`, `Rim` | Arc `RoundedRect`, missing `max(0)`, `LensRim` `.55` gap | **`G2`** + `concentric` + a uniform `width*0.5` flush inset |
| `ui/Material.cpp:154` | `DockPlateBody` | Arc `RoundedRect` | **`Pill`** (keep the dock-bar capsule) |
| `ui/Material.cpp:163-165` | `Card` (pre-9.5) | `min({r, 18, h/2})` (`w/2` missing) | **`G2`** + clamp `min(w/2, h/2)`; remove the hard cap of 18 or turn it into a token |
| `ui/DockLook.cpp:84,116,138,147` | `Fill` (`PaintDock` / `PaintStart`) | Arc `RoundedRect` | **`Pill`** for `PaintDock`, **`G2`** for `PaintStart` |
| `ui/Draw.cpp:68-69` | `draw::Cover` | `CreateRoundedRectangleGeometry` + `PushLayer` | **`G2`** path clip (separate `Circle` overload) |
| `ui/FluidLook.cpp:46,74,91,101,145,202,226,282,296,319` | `Fill`, `Field`, `Rim`, `Morph`, `Membrane`, `Ghost`, `Wipe`, `Sweep` | Arc `RoundedRect` / `Membrane(k=0.5523)` | **`G2`** (a `Rim` with `r >= min(w,h)/2` that is a true circle **must** branch to `Circle`) |
| `ui/FluidLook.cpp:165,167,176,307` | `Orb` (halo, ring, glint), `Wipe` light source | `FillEllipse` / `DrawEllipse` | **Keep `Circle` 100%** |
| `ui/FluidArrival.cpp:75,87,92,106` | `FluidArrival` glass / rim / clip | Arc, and `:87` bleeds 0.4 DIP outside the clip because it is not inset | **`G2`** + fix the `0.4 DIP` inset at `:87` |
| `ui/TileOptics.cpp:94-96` | `Pulse` | Inset `.55` but `radius` not reduced | **`G2`** + `radius - 0.55` (delete the unused `Tile/LiquidEdge/TileShadow/Flare`) |
| `ui/Refraction.cpp:36-51` | `Distance` SDF | Arc SDF | Replace with a **`G2` SDF** (or move to a GPU effect) |
| `ui/GlassMenu.cpp:55,71,139` | Menu outline (`24`/`18`) and row highlight (`12`) | Arc; row `12` vs. concentric `17` mismatch | **`G2`** (`Radius::Panel(24)` + row `concentric(24, 7) = 17`) |
| `ui/BatteryPill.cpp:63,85,150` | Battery capsule | `height/2` arc clip / fill | **Keep `Pill`** |
| `ui/PillSlider.cpp:50-131` | `DrawGlassSlider`, `DrawClassicSlider` | Track/fill `min(w,h)/2`; `:64/:80` inset `.65` and stroke `.65` → 0.325 gap; `:113` un-inset bleed | **Keep `Pill`** (small fill dot with `p<10` is a **`Circle`**); fix the inset/stroke gaps |
| `ui/ScrollView.cpp:50` | Scrollbar thumb | Hard-coded `2, 2` | **Keep `Pill`**, apply `min(w,h)/2` (covers `bar==17`) |
| `ui/MediaCard.cpp:320,395,665` | Outer card, poster cover (`20`, double clip) | Arc + duplicate layer | **`G2`** + remove the duplicate `CreateRoundedRectangleGeometry` |
| `ui/MediaCard.cpp:277,291` | `DrawWave` track / progress bar | Thin bars `1.6` / `1.8` | **Keep `Pill`** |
| `ui/MediaCard.cpp:297,300,302,515,520,560,681,697,700` | Wave glow / thumb / core, round transport buttons, shuffle (`13`), ring morph, ripple | `FillEllipse` / `FillRoundedRectangle(13)` | **Keep `Circle` 100%** (make shuffle at `:520` a `FillEllipse` too) |
| `ui/MediaCardClassic.cpp:43,50,61,75,80,83,103` | Idle bar (`43`), card (`28`), cover (`9`), seek bar (`3`), thumb (`4.5`), play (`18`) | Card/cover are arcs; `:77` not inset | Card/cover **`G2`**, bars/seek **`Pill`**, thumb/play **keep `Circle`** |
| `ui/Glyphs.cpp` | 24×24 icon SVG paths | Embedded circle / rounded-square artwork | Keep the vector icon artwork as is (but cache the parse result) |

#### B. `dock` / `island` / `activity` (`native/src/dock/*`, `native/src/island/*`, `native/src/activity/*`)

| File:line | Symbol / element | Current implementation and radius | Target class and change |
| --- | --- | --- | --- |
| `dock/Dock.cpp:377`, `DockSides.cpp:87` | Start button (`40x40, r=20`) | `SetGlassShape(..., 20, false)` + `Plate` | **Keep `Circle` 100%** |
| `dock/Dock.cpp:104,378,565,689,795,806`, `DockSides.cpp:88,122`, `DockDex.cpp:91` | Apps/Status bar (`44, r=22`), divider, progress bar, foreground dot (`12x4`), Dex Finder (`r=14`) | Capsule / pill | **Keep `Pill`** (fix the vertical-dock progress-bar bug) |
| `dock/Dock.cpp:722,777,783,785,806,817,1018`, `DockSides.cpp:191`, `DockOverflow.cpp:158`, `DuoStatus.cpp:69,75,121` | Attention flash glow, red/white unread dot, single-digit badge (`14x14`/`15x15`), three dots, background-app dot (`4x4`), four Duo charge-ring / volume dots | `FillEllipse` / true-circle `RoundedRect` | **Keep `Circle` 100%** (two-digit `"9+"` widens to a `Pill`; fix the vertical-dock clipping) |
| `dock/Dock.cpp:728` | Missing-icon placeholder (`30x30, r=9`) | `Squircle(box, 9)` (`n=5.0`) | **`G2`** (`Radius::IconTile = 9`) |
| `dock/DockOverflow.cpp:77-78` | Overflow glass panel (`r=24`) | Arc + rectangular scroll clip (`:145`) | **`G2`** (`Radius::Panel = 24`) + an inner G2 clip |
| `dock/PinnedTrayView.cpp:85` | Inline tray hover (`22x20, r=7`) | `FillRoundedRectangle` | **`G2`** (`Radius::ControlSm = 7`) |
| `dock/TrayPanel.cpp:113,195,219` | Tray panel (`r=28`), cell hover (`18*zoom`) | Arc; cell hover not concentric (`18 > 28-14`) | **`G2`** (`Radius::Panel = 28`, cell `concentric(28, 14) = 14*zoom`) |
| `dock/WindowDrop.cpp:37,40,119,140` | Drop-zone preview (`r=24`), cancel hint (`140x34, r=17`) | Arc | Drop zone **`G2`** (`Radius::Panel = 24`), hint **`Pill`** |
| `dock/WindowPreview.cpp:23,146,192,204,216,222,226` | Popup (`r=8`!), button (`r=8`), tile (`r=10`), thumbnail (`r=8`), close (`24x24, r=12`), DWM thumbnail | Outer 8 is too sharp, DWM thumbnail sticks out at right angles, close is a `RoundedRect` | Outer/tile/thumbnail **`G2`** (`20–24` / `12` / `8`) + a G2 well, the DWM thumbnail square and set inside the well's curve (a composited layer cannot be clipped; WGC left out for its cost, §9.1); close hover **keeps `Circle`** |
| `dock/TopBar.cpp:87,282,310,313,320..359,343` | TopBar capsules (`h=18/20`), media cover (`13x13, r=4`), notification "more" dot (`r=1.6`) | Capsule + non-concentric cover + charging `22 > 20` overflow | Capsule **`Pill`**, cover **`G2`** (`concentric(9, 2.5)=6.5`), dot **keeps `Circle`**, fix charging height to `<=20` |
| `island/Island.cpp:667,679,686,695` | Idle/Compact/Level pill, satellite circles (`12..24`), expanded card (`38`), notice (`29`) | Arc + satellite circles | Pill **`Pill`**, satellites **keep `Circle`**, card **`G2`** (`38` / `29`) |
| `island/IslandMac.cpp:27,33,55,82,89,108,124,182,193,244,267` | Compact/card cover (`3.5`/`5`), pause bars (`1.5`), activity round button (`36x36`), satellite cover (`0.62*half`), slider / EQ / seek bar | Arc + `DrawEllipse`/`FillEllipse` | Cover/pause bars **`G2`**, activity button and satellite cover **keep `Circle`**, slider/EQ/seek **`Pill`** |
| `island/IslandSquircle.cpp:39,49,67,74,79,283,307,345,370..398` | Card (`46`), compact cover/tile (`10`), repeat icon (`5`), seek knob / round transport buttons (`r=21`×3) / dot (`r=1.8`) | `n=2.0 -> 2.6` jump + mixed `kTile=3.2` | Card/cover/tile/icon unified to one **`G2`** (removes the morph jump and the top 0.1 clip), knob/transport buttons/dot **keep `Circle`**, seek bar **`Pill`** |

#### C. `launcher` (`native/src/launcher/*`, 56 files)

| File:line | Symbol / element | Current implementation and radius | Target class and change |
| --- | --- | --- | --- |
| `LauncherPanel.cpp:142,150,768,919` | Outer (`30/32`), `SolidPlate`, orb-to-element morph | Arc `SetGlassShape` + arc morph | **`G2`** (continuous morph from circular orb `Circle` to `G2` card); the orb (`:775..799`) **keeps `Circle`** |
| `FluidUnfold.cpp:91,99,171,182`, `LaunchBloom.cpp:21,93,134` | Unfold sheet, bloom (`24 -> 12`) | `Membrane(k=0.5523)` + landing radius 12 hard-coded | **`G2`** + pass the `fromSheet` start radius + land at 8 on Win11 / 0 when maximized; the orb **keeps `Circle`** |
| `StartMenu.cpp:33,219..484,359,377,430` | Outer (`32`), recent thumbnail (`6`), PhonePane (`27`!), phone bezel (`9/6`), pill buttons | Arc + PhonePane 27 not concentric | Outer/thumbnail/PhonePane (`concentric=14–16`)/bezel **`G2`**, pill buttons **`Pill`** |
| `AppDrawer.cpp:32,255,265`, `TileDrag.cpp:78`, `FolderIcon.cpp:12,24` | Outer (`32`), button (`16`), drag group (`18`), folder icon | Outer/group are arcs; folder mini-icons unclipped | Outer/group **`G2`**, button **`Pill`**, `FolderIcon` outer `IconSquircle` + add a clip for the mini-icons |
| `SearchPanel.cpp:32,46,269..440`, `LauncherField.cpp:43..51` | Outer (`32`), `kCard` (`28`), focus (`18`), `kWeb` (`41, r=18`), photo (`15`), `kClose` (`40x36`), search bar / chip | Arc + not concentric + 40x36 stadium (`r=18`) close button + strokes inset by 0.5 whose radius is not reduced (`:340,440`) | Card (`20–24`) / highlight (`14–16`) / photo (`14`) **`G2`**, `kClose` **`36x36 Circle`**, search bar/chip **`Pill`**, merge the `SearchPanel` input into `LauncherField` |
| `QuickPanel.cpp:55,287..621` | Outer (`30`), multi-row card (`32`!), mini media (`10`), one-row widget / battery / footer pills, toggle / app-volume circles | `32 > 30` inverted concentricity + arc | Multi-row card **`G2(<=20–22)`** + mini media **`G2`**, one-row / slider / footer **`Pill`**, toggle and app-volume circles **keep `Circle`** |
| `QuickClassic.cpp:112..196` | UI 8.5 action card (`34`!), connection / slider / wide pill, round toggle (`r=21.5/22`) | `34 > 30` inverted concentricity | Action card **`G2(<=24)`**, connection/slider/wide **`Pill`**, round toggle **keeps `Circle`** |
| `QuickEdit.cpp:116..209` | Edit border, picker (`26`), search (`19`), remove badge (`23x23`) and picker disc (`43x43`) | Arc + circles drawn with `FillRoundedRectangle` | Edit border / picker **`G2(22–24)`** with a matching inset radius, hint/search **`Pill`**, remove badge and disc replaced by **`FillEllipse(Circle)`** |
| `DetailPanel.cpp:37,47..72,445..676,791` | Outer (`30`), row card (`18/22/23`), `Row::Samsung` (`32`!), media cover (`9`), **password box (`r=0`)**, `DrawWash`, badge circle (`r=19.5/21.5`), scan arc | `32 > 30`, white box with `r=0`, `DrawWash` arc clip | Row card **`G2(<=22)`** + password box **`G2(10–12)`** + `DrawWash` G2 clip, badge and scan arc **keep `Circle`**, action / choice / slider **`Pill`** |
| `CalendarPanel.cpp:37,116,154-160` | Outer (`30`), `"오늘"` ("Today") button (`17`), today circle (`FillEllipse`), **selected day (`material::Card`)** | Once `Card` becomes G2 the selected day would turn into a squircle! | Outer **`G2`**, "Today" **`Pill`**, **keep both today and the selected day explicitly as `FillEllipse(Circle)`** |
| `NoticePanel.cpp:36,54,326,351,395,436,488-494,555..567`, `NoticeBanners.cpp:34,273,285,304,335,368`, `BudsPopup.cpp:30,261,300,307` | Outer (`30/31`), banners (`22/27/38`), expanded / media card (`28`), capsule (`40/64`), logo / hero image, DND button (`42x42`), Buds BT badge (`20x20`) | Unclipped images + `40 vs 64` mismatch + DND ON/OFF shapes differ | Card **`G2(<=22)`** + G2 (or round avatar) image clip, fold/button **`Pill`**, **DND button and Buds badge keep `Circle`** |
| `NowBar.cpp:34,549..854`, `ActivityChips.cpp:55..1237` | Resting capsule (`44, r=22`), expanded player (`400x466, r=22`), chip (`44`) / expanded bar (`68`), album art / ring / dot / 44x44 action button | Expanded card is an arc; glass/membrane differ between the two modules | Expanded card **`G2`**, base capsule / chip / EQ **`Pill`**, **album art, progress ring, stack dot, round icon and 44x44 action button keep `Circle`** |
| `Overview.cpp:191,417..511`, `Switcher.cpp:18,102..184` | Desktop / window card (`18/21`), preview well (`9/12`), footer button (`18`), **40x40 / 30x30 / 24x24 round buttons** | Arc + `Card/FillRoundedRectangle` used for the round buttons | Card/well **`G2`**, footer **`Pill`**, **replace the 40x40 / 30x30 / 24x24 buttons with `FillEllipse(Circle)`** |
| `Hud.cpp:136,142,157-158` | Volume / brightness HUD (`286x60/62`) | `r=30/31` | **Keep `Pill`** |

#### D. `desktop` / `custom` / `settings` (`native/src/desktop/*`, `custom/*`, `settings/*`)

| File:line | Symbol / element | Current implementation and radius | Target class and change |
| --- | --- | --- | --- |
| `WidgetPresent.cpp:110..352`, `WidgetExtraTiles.cpp:398`, `WidgetTiles.cpp:234` | Non-pill widget card (`28`), photo cover (`28`), calendar today cell (`12/5`), one-row wide pill (`44`) | Arc + 1 px double clip on photos + optics rim 0.65 inset without reducing the radius | Non-pill / photo / calendar cell **`G2`** (`28`/`12`/`5`) + a single photo clip + aligned rim radius; one-row widget / level bar **`Pill`** |
| `WidgetClockTiles.cpp:99..258`, `WidgetExtraTiles.cpp:50..316`, `WidgetActionTiles.cpp:47`, `WidgetTodoTile.cpp:89`, `WidgetWeatherTile.cpp:35` | Moon phase, battery / year / CPU / RAM / storage ring gauges, analog clock, 4×1 album art (`68x68`), Todo checkbox, sun | `FillEllipse` / `DrawEllipse` / `Arc` | **Keep `Circle` 100%** |
| `WidgetGallery.cpp:17,152,162,183..213`, `AppPicker.cpp:16,58,91..106` | Sheet (`28`), slot (`22`), tile (`28*fit`), row hover (`16`), pill search / button | Arc + gallery tiles have no clip | Sheet / slot / tile / row **`G2`** + add a G2 clip to gallery tiles, search/button **`Pill`** |
| `FullscreenMedia.cpp:30..487`, `FullscreenTiles.cpp:198..278`, `FullscreenCorners.cpp:88..113` | Collapsed bar (`380x84, r=42`), expanded card (`22*zoom`), poster (`22->20*zoom`), chooser (`28`), search (`12`), 1×1 / shortcut round buttons and beads (`36/38/66/88*fit`), `×` badge | Arc + `FullscreenTiles` tiles have no clip + `Corners` search `12` is inconsistent | Expanded / poster / chooser **`G2`** + G2 tile clip + search box unified to **`Pill(20)`**, collapsed bar / toolbar **`Pill`**, **round buttons / beads / orbs / `×` badge keep `Circle`** |
| `MediaFlight.cpp:63,374-385`, `ClipboardPanel.cpp:206,268`, `FirstRun.cpp:33,60` | Flight shape, clipboard / first-run sheet (`30`) and card (`20/22`) | 72-segment arc / sheet 30 inconsistent | **`G2`** (unify the sheet token at `28–30`; move `MediaFlight` to the GPU) |
| `SettingsWindow.cpp:346,437,447,517,534,547`, `SettingsMotion.cpp:28`, `SettingsNavigation.cpp:129..207` | Window (`28`), left/right card (`24`, exit `20`!), nav highlight (`17`), "Show/Hide" button (`16`), dropdown (`14` / row `10`), search / scrollbar, **close button (`36x36`)** | Arc + exit card 20 + missing left stroke + close is a `RoundedRect` | Window / card / highlight / dropdown **`G2`** (`28` / unify `24` / `16` / `14` / `8`), search/scrollbar **`Pill`**, **close button and sidebar icon (`r=14`) keep `Circle`** |
| `SettingsBlocks.cpp:74..604`, `SettingsArt.cpp:46..140` | Combo (`14`), desktop style (`14`), background preview (`12`), **input box (`4`!)**, switch thumb (`r=10`), **Glow "none" ring (`r=8`) and Expander badge (`18x18`)**, switch / chip / choice / slider, preview art | Arc + `r=4` input + circles drawn with `Stroke()` | Combo / style / preview / input (`10–12`) **`G2`**, track / chip / choice / slider **`Pill`**, **switch thumb, Glow dot / none ring, Expander badge, art dot / knob keep `Circle` (state `CircleStroke` explicitly!)** |
| `IconStudio.cpp:217..319` | Window (`24`), preview card (`18`), button / list (`14`), search (`12`), selected row (`10`), switch thumb (`r=8`), colour swatch + ring (`r=11`), slider thumb (`r=9`) | Arc + rectangular list clip + `n=2.8` icon (`ui/IconShape.cpp:18`) | Window (unify at `28`) / card / button / list / search / row **`G2`** + add a G2 list clip, **switch thumb, colour swatch + ring and slider thumb keep `Circle`**, track / slider **`Pill`** |

---

## 2. Full List of Legacy Design Details and Geometry / Visual Defects

Every visual awkwardness and defect found in the full review is listed here together with the fix rule.

### 2.1 Fixing inverted or misaligned concentric radii

| File:line | Now (outer / inset / inner) | Problem | Fix rule (Rust) |
| --- | --- | --- | --- |
| `QuickPanel.cpp:55,399` | Outer `30` / inset `18` / multi-row `32` | The inner card is rounder than the outer panel, so the corners disagree | Outer `30`, inner card **`20`** (cap `concentric` at `20–22`) |
| `QuickClassic.cpp:156` | Outer `30` / inset `18` / action card `34` | Inner radius `34` exceeds outer `30` | Action card **`22`** |
| `DetailPanel.cpp:37,564` | Outer `30` / inset `20` / `Row::Samsung` `32` | Inner card `32` > outer `30` | `Row::Samsung` **`22`** (same as the other row cards) |
| `StartMenu.cpp:33,377` | Outer `32` / inset `18` / `PhonePane` `27` | `27` is too large against the concentric `14` | `PhonePane` **`16`**, inner phone bezel `9`, thumbnail `6` |
| `SearchPanel.cpp:32,46,344,406` | Outer `32` / `kCard` `28` / `kWeb` `h=41, r=18` | `kCard` radius too large, `kWeb` 18 is in between | `kCard` **`22`**, item **`14`**, `kWeb` **`Pill(20.5)`** or `14` |
| `NoticePanel.cpp:36,326,348,436` | Outer `30` / expanded `28` / capsule `64` (non-Fluid), `40` (Fluid) | `ArriveCard(40)` vs. `PaintCard(64)` mismatch + radius too large | Expanded card **`22`**; fold-capsule cap `min(32, h/2)` for both modes |
| `TrayPanel.cpp:27,219` | Outer `28` (not zoomed) / inset `12*zoom + 2` / cell `18*zoom` | Cell hover is larger than the concentric value (`14*zoom`) | Cell hover **`14 * zoom`** |
| `GlassMenu.cpp:55,71` | Outer `24` / inset `7` / row `12` | Row radius too sharp against the concentric `17` | Row highlight **`17`** (**`11`** where pre-9.5 uses `18`) |
| `SettingsWindow.cpp:534,547` | Dropdown `14` / inset `6–7` / item `10` | Does not match the concentric `8` | Dropdown `16` / item **`10`** (or `14` / **`8`**) |
| `SettingsNavigation.cpp:129,145,192` | Version card `24` / view button `16`, exit card `20` | Only the view button next to the combo (`14`) is `16`, only the exit card is `20` | View button **`14`**, every left-hand card **`24`** + unify the Fluid stroke |
| `WindowPreview.cpp:23,216,226` | Outer `8` / tile hover `10` / thumbnail `8` (inset 4) | Outer is sharper than the inside, and hover vs. thumbnail is not concentric (`10-4=6`) | Outer **`20`**, tile hover **`14`**, thumbnail **`10`** |
| `TopBar.cpp:310-313` | Media chip `h=18, r=9` / inset `2.5` / cover `4` | `4` is not concentric | Cover **`6.5`** (`9 - 2.5`) |
| `WidgetGallery.cpp:17,152,213` | Sheet `28` / slot `22` / 4×4 mini `4.7` | A square-cornered 4.7 tile inside a 22 slot looks wrong | Raise the preview floor to **`8`** to fit the **`22`** slot |

### 2.2 Fixing missing clips, border gaps and legacy component defects

1. **Missing DWM-thumbnail and image clips**:
   - `WindowPreview.cpp:180-186`: `DwmUpdateThumbnailProperties` composites the thumbnail onto a rounded background **with square 90° corners**, so all four corners stick out → (decided) a DWM thumbnail is a layer DWM composites, out of reach of any clip, so it sits 3 DIPs inside the well and its square corners stay within the radius-8 curve. Rounding it through Windows.Graphics.Capture is left out for its VRAM and GPU cost (§9.1).
   - `FullscreenTiles.cpp:213-225` and `WidgetGallery.cpp:162-170`: unlike `WidgetPresent.cpp:146` there is no rounded clip layer, so the rectangular fills of `DrawPlayer` (2×2) and `DrawDual` poke through the corners → apply a shared `WidgetCardFrame` G2 clip.
   - `DockOverflow.cpp:145` and `IconStudio.cpp:232`: the `PushAxisAlignedClip` rectangular clip cuts the top and bottom corners of the rounded glass / list container with straight lines → use a G2 geometry `PushLayer` clip.
   - `NoticePanel.cpp:351,395`, `NoticeBanners.cpp:335,368`, `BudsPopup.cpp:300`, `FolderIcon.cpp:24`: logos, photos, hero images and mini icons are drawn unclipped as rectangles → apply a G2 (or round avatar) clip.
   - `WidgetExtraTiles.cpp:398`: the duplicate `r=28` clip in `DrawPhoto` forms a 1 px fringe against the outer `r=28` → merge into a single G2 clip.
2. **Border insets, negative radii and bleed**:
   - `Material.cpp:78` (`LensRim` `.55`/`.85` → 0.125 gap), `PillSlider.cpp:80` (`.65`/`.65` → 0.325 gap), `PillSlider.cpp:113`, `MediaCardClassic.cpp:77` and `FluidArrival.cpp:87` (no inset, 0.35–0.4 bleed), `TileOptics.cpp:77,94`, `WidgetPresent.cpp:225,243`, `SearchPanel.cpp:340,440`, `QuickEdit.cpp:180` and `Overview.cpp:447` (rectangle inset but radius not reduced), `NoticePanel.cpp:54` (rectangle not inset but radius `-0.5`), `IconStudio.cpp:218` (double 0.5 inset), `SettingsPaint.cpp:50-52` and `Material.cpp` (`radius - half` can go negative) → remove 100% of these with the single helper **`otb-theme::stroke_g2`**.
3. **Curvature, position and theme mismatches during morphs and transitions**:
   - `IslandSquircle.cpp:39,44-51,67,79,249-253`: remove the `n=2.0 -> 2.6` morph pop; fix the inner `n=3.2` tile (`:67,79`) swelling toward the outer `n=2.0` pill; fix the top clipping of the media rim (`current` expanded by 0.5 plus a stroke of 1.2 reaches 1.1 DIP outside; the clipped width depends on where `current.top` sits, so confirm on a running build).
   - `FluidUnfold.cpp:128` (pass the `fromSheet` start radius) and `LaunchBloom.cpp:134` (landing radius hard-coded to `12` → 8 on Win11 / 0 when maximized).
   - `SearchPanel.cpp:292 vs 304` (typing clip differs between `Fluid` and `FluidMotion`) and `:269-274` (`kClose` `40x36` stadium → `36x36` circle).
   - `DetailPanel.cpp:668-670`: a **0 px square opaque white `#FFFFFF` password box** inside a rounded glass card → theme-aware G2 input (`r=12`).
   - `SettingsBlocks.cpp:115,542-545,568`: old WPF-style `r=4` square input and a `#F4F8F5` background that ignores dark / Fluid mode → G2 `Radius::Control(12)` and dark/light palette tokens.
   - `SettingsBlocks.cpp:290`: the segmented `Choice` outline draws `palette.card` on top of the same `palette.card`, so the edge is invisible → split out a contrasting track colour token.
   - `TopBar.cpp:358-381`: when charging, `expandedHeight = 22` overflows the `h=20` capsule → keep the expansion within `<= 20`.
   - `Dock.cpp:793-799` and `DockSides.cpp:172,189-191`: fix the vertical-dock progress bar being filled 3 px wide horizontally, fix the clipped `"9+"` badge on the vertical dock, and fix the missing watt / bolt fade because the vertical dock passes `PillOptions=nullptr`.
   - `NoticePanel.cpp:488-494` (unify the DND button ON/OFF shape → `Circle`), `CalendarPanel.cpp:154-160` (both today and selected day `Circle`), `StartMenu.cpp:332` (`kRecentMore` missing `face`) and `DetailPanel.cpp:631` (`Row::Network` missing `face`).
   - `FullscreenTiles.cpp:227-231` (un-inset solid white selection outline → a blue tint like `WidgetPresent` plus a two-layer contrast ring), the `FullscreenTiles::Chooser` and `FullscreenCorners` pickers (opaque slate → `GlassPlate` + hover state + search box unified to `Pill(20)`), `QuickEdit.cpp:177` (dark picker that ignores Day mode → follow the palette), `ClipboardPanel` / `FirstRun` sheet radius `30 → 28`, give `ActivityChips` the same glass backdrop / membrane options as `NowBar`, `WidgetExtraTiles.cpp:95` (clamp `Bar()` so it cannot exceed `w`), `ScrollView.cpp:50` (`bar/2`), `SettingsArt.cpp:67` (make the UI-version preview show the real G2).

---

## 3. Rust Workspace Architecture and Full Modularization Design

### 3.1 Rust tech stack and the boilerplate it removes

- **Compiler**: `rustc 1.94.0` / `cargo 1.94.0` (Cargo workspace; release options LTO + `strip = "symbols"` + `panic = "abort"`).
- **Key crates**:
  - `windows` + `windows-core` (Win32, D3D11, D2D1.1, DirectWrite, WIC, DirectComposition, `Windows.Media.Control`, `Windows.UI.Notifications.Management`, `Windows.Devices.Radios`, `Windows.Devices.Geolocation`, `Windows.System.UserProfile.LockScreen`, UIA, CoreAudio, WLAN, TaskScheduler): **delete 450+ lines of hand-written WinRT ABI / vtable / IID code (`WinRt.h`, `WinComp.h`, `BackdropEffect::Effect`, `PinterfaceIid.ps1`, the `____FIReference_1_boolean_INTERFACE_DEFINED__` hack) and all of `core/Com.h`**.
  - `serde` + `serde_json`: delete `core/Json.*` (368 lines), stay lossless with the existing `*.json` schemas, and preserve unregistered keys with `#[serde(flatten)]`.
  - `tracing` + `tracing-appender`: delete `core/Log.*`; size-limited, rotating log.
  - `slotmap`: O(1) generational handles for `FrameClock` (rules out closure copies and UAF).
  - `quick-xml`: replaces the string-based XML parsing in `PackageLogo.cpp`.
  - `phf` + `aho-corasick`: replace `LocTables.cpp` / `LocNative.cpp` (3,394 lines).
  - `zeroize`, `sha2` (or Win32 CNG `bcrypt`), `parking_lot` + `std::thread` / `crossbeam-channel` (a small fixed set of workers and channels; no `tokio` runtime, because its resident threads and memory conflict with the §4 targets).
  - SQLite: keep loading the system `winsqlite3.dll` dynamically as today (`system/Sqlite.cpp:10`). A bundled `rusqlite` build only adds binary size and memory.
- **Target architecture policy**: the primary baseline target is Windows ARM64 (`aarch64-pc-windows-msvc`); builds, unit/integration tests, visual samples, and performance measurements all run natively on ARM64. To co-distribute for existing x64 users, `x86_64-pc-windows-msvc` compile compatibility is maintained on every verification pass with `cargo test --workspace`, `cargo check --workspace --target x86_64-pc-windows-msvc`, and `cargo clippy --workspace --all-targets -- -D warnings`. Avoid architecture-specific code (pointer sizes, struct alignment, hooks/injection, inline assembly, x64-only DLL loads), or gate both targets with `#[cfg(target_arch)]` where unavoidable.

### 3.2 Cargo workspace of 21 crates (17 libraries + 4 binaries) and dependency DAG

> **Note on executable names**: the current name `OneTaskBarNative.exe` is tied to the `Native` entry in `Package.appxmanifest:7` (`Native\OneTaskBarNative.exe`), to `tools/Measure-Runtime.ps1 -Native`, to `native/tools/Apply-*.ps1`, and to the control window class `OneTaskBar.Native.Control`. `OneTaskBar.exe` is also the name of the legacy C# app; the current native guard is not a separate exe but `OneTaskBarNative.exe --guard <pid>` (`shell/Takeover.cpp:255`), and `OneTaskBar.Guard.exe` is the name of the C# guard (`tools/Guard.cs`). The `OneTaskBar.exe` / `OneTaskBar.Guard.exe` below are the **final names for Phase 8**. Until then the Rust build keeps the `OneTaskBarNative.exe` name and `--guard` compatibility, and the rename is done once, together with the manifest, measurement and apply scripts.

```text
Layer 4 (Binaries)
  ├── otb-app          (OneTaskBar.exe: CLI, AppRuntime RAII, EventBus, Lazy Panel Registry)
  ├── otb-guard-bin    (OneTaskBar.Guard.exe: transactional recovery, emergency hotkey, out-of-process minidump)
  ├── otb-helper       (OneTaskBar.Helper.exe: admin helper over a Named Pipe with SID DACL + PID/path verification)
  └── otb-qa           (integration tests / probes / screenshot QA only — excluded from production!)

Layer 3 (UI Feature Crates)
  ├── otb-dock         (Dock, DockSides, DockDex, DockOverflow, TopBar, PinnedTrayView, TrayPanel, WindowDrop, WindowPreview)
  ├── otb-island       (Island Mac/Squircle state machine, G2 morph, animator)
  ├── otb-launcher     (LauncherPanel, shared FluidUnfold, LaunchBloom, StartMenu, AppDrawer, SearchPanel, QuickPanel/Classic/Edit, DetailPanel 4 pages, Calendar, NoticePanel/Banners, BudsPopup, shared NowBar+ActivityChips engine, Hud, Overview, Switcher, ClipboardPanel, FirstRun)
  ├── otb-desktop      (DesktopWidgets, WidgetCatalog, 6 kinds of Tiles, Editing/Selection/Gallery, FullscreenMedia/Tiles/Corners, MediaFlight on the GPU)
  └── otb-settings     (SettingsWindow, 13 declarative page modules, Layout/Render, Art, IconStudio)

Layer 2 (Graphics & Shared UI Engine)
  ├── otb-widgets      (Text, TextField, GlassMenu, BatteryPill, PillSlider, ScrollView, Marquee, TouchInput, OutsideClick, PowerMenu, SmoothScroller)
  ├── otb-theme        (G2 Continuous Corner Engine, RadiusToken, PaintCache, Material, FluidLook, IconShape, Glyphs, BudsSymbol, TrayArtwork, OutputKind, GPU Refraction)
  └── otb-gfx          (D3D11/D2D1.1/DWrite/WIC Device+Generation, WinComp Compositor, BackdropEffect, Lazy/Shrinkable Surface, SlotMap FrameClock, Non-blocking FramePacer)

Layer 1 (Platform, OS & Domain Backends)
  ├── otb-activity     (Activities, ClockApp Hive Parser, LiveSources split into 7 modules)
  ├── otb-shell        (AppWindows, Icons LRU, PackageLogo quick-xml, PackageIdentity, PhoneCompanion, StartKey, AppControl, DesktopMenuEntry, LogonTask, OutsideRun, Maintenance, AdminSupport IPC, Win32 GetUserDefaultUILanguage / GetDateFormatEx)
  ├── otb-system       (singleton Audio/Brightness/Wifi/DND/BudsWatcher/Bluetooth/DeviceLevels/PowerMode/SamsungPerf/PinnedTray/TrayIcons/Weather/YouTubeArtwork/SoftwareUpdate/SoundFile)
  ├── otb-winrt        (singleton MediaSession on the windows crate, NotificationFeed/Activation/Images, Radios, WallpaperPreset, Geolocator)
  ├── otb-guard        (atomic WindowLease: Takeover/OsdGate/ToastGate/Look/MediaFlight/FullscreenBand)
  └── otb-storage      (Atomic RMW+sync_all Store, Pins, StartData, AppCatalog, DataFolders, Safe SQLite Snapshot)

Layer 0 (Zero-Win32 Pure Rust — 100% unit-testable)
  ├── otb-search       (pre-folded Korean/English two-set-keyboard and initial-consonant SearchText, Catalog, History, Linear Web URL — WindowsIndex (ADO/COM) and Walker (file system) depend on Win32, so they sit behind a trait and are implemented in otb-shell)
  ├── otb-i18n         (Zero-Win32 pure Rust: UTF-8 embedded tables + phf + Aho-Corasick + date format pattern mapping)
  └── otb-core         (Settings schema, errors, logging, shared math/colour)
```

### 3.3 Map for splitting the un-modularized large files and dissolving `custom/`

| Existing C++ file (lines) | Mixed responsibilities (diagnosis) | Target Rust modules |
| --- | --- | --- |
| `main.cpp` (1,775) | Crash handler, 35+ CLI/probe branches, 22 panels created up front, 700-line lambda glue, 11 global callbacks | `otb-app/cli.rs`, `runtime.rs`, `bus.rs` (typed pub-sub), `registry.rs` (lazy creation); probes go to `otb-qa` |
| `PanelProbe.cpp` (1,093) | Screenshots, message pump, stress tests, panel probes | `crates/otb-qa/*` (excluded from production) |
| `dock/Dock.cpp` (1,942) | Settings reads, 4-side / Dex layout, Start/Apps/Status rendering, hit testing, shell hook, GDI luminance sampling, tips, menus | `otb-dock/state.rs`, `layout.rs`, `paint.rs` (merges `DockSides`), `input.rs`, `shell_sync.rs`, `adaptive_ink.rs` (shared with `TopBar`) |
| `launcher/ActivityChips.cpp` (1,801) | Overflow/layout, order persistence, accent analysis, chip/card rendering, dual spring, drag/reorder, SelfTest | `otb-launcher/now_bar/{common.rs, layout.rs, chips_render.rs, chips_input.rs}` (shares 10 common engines with `NowBar`) |
| `custom/LiveSources.cpp` (1,649) | Worker loop, privacy/calls, Discord UIA, Claude UIA, browser/Steam/Explorer downloads, taskbar UIA, focus/charge/DND, dummy generator | `otb-activity/sources/{coordinator.rs, privacy_calls.rs, discord.rs, claude.rs, downloads.rs, taskbar_alerts.rs, focus_transient.rs}` + `otb-qa` |
| `launcher/DetailPanel.cpp` (1,166) | Five screens mixed: Wi-Fi (+ password form), Bluetooth (+ pairing), Power (+ Samsung mode), Sound (+ wash / media / app volume) | `otb-launcher/detail/{host.rs, wifi.rs, bluetooth.rs, power.rs, sound.rs}` |
| `settings/SettingsPages.cpp` (1,141) | 13 pages of data + about 1,500 callback closures copied, dead `Gather` / `install` | `otb-settings/{schema.rs, store.rs, pages/{desktop..about}.rs}` (13 small modules) |
| `launcher/QuickPanel.cpp` (1,136) + `Classic` (220) + `Edit` (383) | Header/footer/power menu, board layout, rendering, owns 6 watchers directly, 50+ private fields | `otb-launcher/quick/{state.rs, layout.rs, render.rs, classic.rs, edit.rs}` + shared `otb-system` bus + shared `PowerMenu` |
| `launcher/LauncherPanel.cpp` (1,120) | Huge base with 24 virtual functions, placement, glass, 4 motion engines, Fluid Element / Orb / Focus effects (350 lines), LL hook | `otb-launcher/panel/{host.rs, placement.rs, fluid_elements.rs}` + shared `OutsideClick` |
| `launcher/NowBar.cpp` (1,047) | Multiple placements, album tone, membrane / capsule / player rendering, drag / rubber band, its own `AudioWatcher` | `otb-launcher/now_bar/{common.rs, bar_layout.rs, bar_render.rs, bar_input.rs}` |
| `launcher/NoticePanel.cpp` (858) + `NoticeSwipe.cpp` (131) | Foreground-app `WinEventHook`, grouping / morph, unbounded logo cache, media card, swipe | `otb-launcher/notice/{seen_tracker.rs, panel.rs, card_render.rs, swipe.rs}` |
| `settings/SettingsWindow.cpp` (807) + `Nav` (224) + `Motion` (66) | Window, DPI, scrolling, dropdown, an embedded 155-line old probe, sidebar, motion | `otb-settings/{window.rs, state.rs, navigation.rs, motion.rs, dropdown.rs}` |
| `island/Island.cpp` (721) + `Mac` / `Squircle` | Priority state machine, 2 styles, 4 timers mixed with FrameClock, host / hooks | `otb-island/{state.rs, geometry.rs, animator.rs, render_mac.rs, render_squircle.rs, host.rs}` |
| `ui/MediaCard.cpp` (709) + `Classic` (115) | Palette, seek / wave / ripple, app matching / launch, 3 renderers | `otb-widgets/media_card/{controller.rs, palette.rs, render_modern.rs, render_classic.rs}` + `otb-shell/app_matcher.rs` |
| `launcher/Overview.cpp` (692) | Virtual-desktop COM / registry + capture, packing, DWM thumbnails, rendering, async key injection | `otb-shell/virtual_desktops.rs` + `otb-launcher/overview/{packer.rs, thumbnails.rs, view.rs}` |
| `dock/TopBar.cpp` (691) | Left/right capsules, `MediaDrop`, IME polling, power, artwork | `otb-dock/topbar/{layout.rs, paint.rs, media_drop.rs, ime.rs, power.rs, artwork.rs}` |
| `launcher/StartMenu.cpp` (681) & `AppDrawer.cpp` (431) | Duplicated folder / drag hosting, duplicated power menu, phone panel | `otb-launcher/shared/folder_grid.rs`, `otb-launcher/start/{menu.rs, phone_pane.rs}`, `otb-launcher/drawer.rs` |
| `desktop/FullscreenMedia.cpp` (654) & `FullscreenTiles.cpp` (625) | Fullscreen morph + rendering + tile board + chooser + input | `otb-desktop/fullscreen/{media.rs, motion.rs, paint.rs, tiles_layout.rs, tiles_board.rs, tiles_input.rs}` |
| `system/MediaSession.cpp` (641) | Hand-written WinRT ABI, 3 detached threads, cover / sharpening | `otb-winrt/media_session.rs` (one singleton service + channel broadcast) |
| `launcher/SearchPanel.cpp` (638) | Search execution, per-frame layout, duplicate search field, duplicate scrolling | `otb-launcher/search/{panel.rs, layout.rs}` + `otb-widgets/{TextField, SmoothScroller}` |
| `settings/SettingsBlocks.cpp` (630) + `Paint` (103) + `Art` (171) | Double-pass layout, 16 kinds of widget drawing, preview | `otb-settings/{layout.rs, render.rs, art.rs}` + shared `otb-widgets` controls |
| `desktop/WidgetEditing.cpp` (582) + `ExtraTiles` (413) + `Present` (407) | JSON CRUD, placement / snapping, menus, system / network / storage / app / photo tiles, card presentation | `otb-desktop/widgets/{store.rs, placement.rs, menus.rs, primitives.rs, tiles_system.rs, tiles_media_photo.rs, present.rs, card_paint.rs}` |
| `activity/Activities.cpp` (581) + `ClockApp.cpp` (169) | Recording-folder scan, clock-app registry hive parser, worker | `otb-activity/{model.rs, recordings.rs, clock_hive.rs, service.rs}` |
| `launcher/NoticeBanners.cpp` (544) | Filter / policy, Galaxy Connect, sound cue, banner window pool | `otb-launcher/banners/{policy.rs, pool.rs, paint.rs}` |
| `settings/IconStudio.cpp` (543) | `icons.json` store, PNG/ICO export, window UI | `otb-settings/icon_studio/{store.rs, export.rs, window.rs}` |
| `desktop/MediaFlight.cpp` (539) | Flight-curve math, capture, crash lease, renderer | `otb-desktop/flight/{shape.rs, capture.rs, lease.rs, flight.rs}` |
| `ui/IconShape.cpp` (520) & `Glyphs.cpp` (516) | 64 px icon analysis / override / rendering; 350-line SVG string branching | `otb-theme/icon_shape/{analyze.rs, overrides.rs, render.rs}`, `otb-theme/glyphs.rs` (`GlyphId` enum + cache) |
| `ui/LocTables.cpp` (2,919) + `LocNative.cpp` (475) | 3,308 pairs as UTF-16 C++ arrays | `assets/i18n/*.json` + `otb-i18n` (UTF-8 `phf` + Aho-Corasick) |

- **Dissolve the `custom/` folder (18 files) completely**: `custom/` is a holding folder for custom builds, so it is dissolved entirely — `ClipboardPanel` → `otb-launcher` + `otb-system`, `FirstRun` → `otb-launcher` + `otb-shell`, `CrashLog` → `otb-core` / `otb-guard-bin`, `SeenStore` → `otb-storage`, `Rubber` → `otb-widgets`, `InputIndicator` → `otb-system`, `Look` → `otb-core` (settings) + `otb-guard` (browser window attributes) + `otb-shell` (ExplorerPlaces), `Power` → `otb-system/power_telemetry.rs`, `Widgets` → `otb-desktop` + `otb-system/device_icons.rs`, `LiveSources` → `otb-activity/sources/*`.
- **Introduce shared service buses**: reduce `AudioWatcher` (9 owning classes plus per-secondary-monitor Dock/NowBar copies → 1), `MediaSession` (8 → 1; only NowBar already shares one across monitors), `DoNotDisturb` (4 → 1), `WifiWatcher` (3 in Dock, TopBar and QuickPanel + one per network widget tile + one per secondary-monitor Dock → 1), `Brightness` (2 → 1), `Radios` (2 → 1), and the resident copies of the `LoadCatalog()` result `vector<CatalogApp>` (4 in SearchPanel, Overview, Switcher and AppPicker + 6 transient reloads → 1), so that OS/COM subscriptions and worker threads have a single owner.

---

## 4. Plan for a Large Memory Reduction (124–221 MiB → 45–65 MiB idle target)

The causes of the current `Measure-Runtime.ps1` figures (Fresh Private WS 124–162 MiB / Used 161–221 MiB) are traced to individual files and removed.

### 4.1 Releasing / shrinking the GPU backing store of hidden `Surface`s, and lazy creation

Today `main.cpp:886-1193` **creates 12–22 or more `Surface` windows immediately after boot** (including `start->Warm()` and `drawer->Warm()`). `Surface::Hide()` (`gfx/Surface.cpp:232-238`) only calls `ShowWindow(SW_HIDE)` and schedules a device `Trim()` four seconds later (`gfx/Graphics.cpp:50-70`: `Compositor::Trim()` + `IDXGIDevice3::Trim()`). **The `content.surface` and `plate.surface` (4 B/px each, 8 B/px in total) and the `HostBackdrop` effect graph objects themselves are not released until the destructor (`:89-93`).** (The code does not tell how much backing a hidden surface really gives back after `Trim()`, so check it panel by panel when taking the Phase 0 baseline.)

| Target surface (`file:line`) | Current footprint and problem | Rust fix and expected saving |
| --- | --- | --- |
| `Overview` (`main.cpp:1336`, `Overview.cpp:385`) | Holds a full-monitor-resolution × 2 layers (at 4K **about 66 MiB VRAM** + `HostBackdrop`) permanently | Lazy creation + release the swap chain, `pictures` (290 KB per desktop) and the `catalog` copy immediately on `Hide` (or after a 5 s grace period). The DWM thumbnails are already released at `Overview.cpp:292-296,384` |
| `LaunchBloom` (`main.cpp:1673`, `LaunchBloom.cpp:77,101`) | After one launch of a maximized app it keeps a full-monitor-height `FluidUnfold` glass (**30–66 MiB**) forever | Destroy the surface as soon as the one-off effect finishes + use the shared `FluidUnfold` |
| `WindowDrop` (`dock/WindowDrop.cpp:111,136,161`) | Keeps the half-screen drop preview (**16–33 MiB** at 4K) and the `hint` forever (`area.reset()` never called) | Destroy the `area` / `hint` surfaces when the drag ends |
| `FullscreenMedia` (`desktop/FullscreenMedia.cpp:75`) | Keeps a full-monitor DXGI swap chain (**about 33 MiB** at 4K) after it is closed | Destroy the surface after a grace period (10 s) once closed |
| `FullscreenBand` (`dock/FullscreenBand.cpp:37,79`), `DockDrag::ghost` (`DockDrag.cpp:42`), `WindowPreview` (`WindowPreview.cpp:67`), `DockOverflow` (`129`), `TrayPanel` (`181`), `BudsPopup` (`214`), `Switcher` (`main.cpp:1361`), `GlassMenu::spare[2]` (`GlassMenu.cpp:48`) | All of them keep a DComp `Surface` + `HostBackdrop` after first use even when hidden | Release the GPU backing of idle popups / ghosts / menus after a grace timer (15–30 s) once closed; remove the permanent static slots `GlassMenu::spare[2]` |
| `FluidUnfold` (`LauncherPanel.cpp:196`) in 8 panels (including `custom/ClipboardPanel`) + up to 3 `NoticeBanners` | Each panel owns its own `FluidUnfold` window; `NoticeBanners::retired` (`:166,505`) lingers for hours until the next notification | **One global shared `FluidUnfold`** (only one panel is open at a time) + drop `NoticeBanners::retired` as soon as it finishes |
| `Island` (`IslandParts.h:13`, `Island.cpp:110`) | Even in the idle pill state (`46x24`) it keeps a swap chain at the maximum card size (`380x200` DIP, **68× over-allocated**) | Shrink the backing to the idle / compact size and grow it only when needed |
| `NowBar` (`NowBar.cpp:535`) and `ActivityChips` (`ActivityChips.cpp:906`) | The swap chain is pinned to the union of the expanded-card sizes even when collapsed or hidden, and `NowBar` is duplicated per monitor | Resize to the bounds of the current active state, and shrink when hidden |
| `DockDex` (`DockDex.cpp:42-43`) | The two hidden `start` / `status` `Surface`s in Dex mode are not released | Release inactive dock surfaces immediately |
| `DockDisplays` (`DockDisplays.cpp:137-197`) | Every secondary monitor gets 3 dock `Surface`s + an `AudioWatcher` + a `WifiWatcher` + `WindowPreviews` + a `NowBar` copy | Share the watchers as global singletons; create popups / overflow lazily |

### 4.2 Bounded (LRU) caches and removing duplicated bitmaps / data

| Location (`file:line`) | Current leak / waste | Rust fix |
| --- | --- | --- |
| `ui/Text.cpp:30-47` | A `static map<Key, Com<IDWriteTextFormat>>` keyed by `int(size * 100)` with **no limit and no release** (hundreds of entries leak permanently on every `BatteryPill` 23→32 animation!) | `0.5pt` quantization + **window-owned LRU (64–128)** + `clear()` before exit |
| `launcher/NoticePanel.cpp:299-309` | `logos` (`IWICBitmapSource* -> ID2D1Bitmap`) **keeps accumulating for the whole session even after notifications are gone** | **Bounded LRU (32)** + evict immediately when a notification is removed / the panel is hidden |
| `shell/Icons.cpp:31,93,248,266` | `Cache` / `Prefetch` / `Thumb` / `misses` / `failed` are **unbounded maps/sets** (emptied only when `Icons::Clear()` `:317-330` is called, and even then `misses` / `failed` stay); only the packaged-app logo path (`:50-64`) ignores the requested `pixels` and **decodes at a fixed 160 px** (the shell and exe paths use the requested size) | **Bounded LRU (GPU 256 / WIC 128)** + decode at the requested size + TTL / cap for `failed` |
| `settings/IconStudio.h:62`, `IconStudio.cpp:225,344,530` | An `8192x8192` import is held un-shrunk at **up to 256 MB** and not released on `Hide()` | Downscale to at most `512px` on import + release all bitmaps and the app list on `Hide()` |
| `desktop/MediaFlight.h:104-109`, `MediaFlight.cpp:319-333,441` | The 4-level CPU mip pyramid (up to **about 44 MB** for a 4K window) stays resident after `Hide()` until the app is restored | Move to GPU textures / D2D mips + release as soon as the flight ends or is hidden |
| `desktop/WidgetGallery.cpp:81-84` | On `Hide()`, the 52 `WidgetTile`s, the per-monitor `Wallpaper` copies and the `WifiWatcher` created by network tiles (`WidgetExtraTiles.cpp:277`) all stay (until `tiles.clear()` at `:64` on the next `Open`) | Release `tiles`, `screens` and the `WifiWatcher` immediately on `Hide()` |
| `desktop/Wallpaper.cpp:67-141`, `WidgetTiles.h:126-127`, `WidgetExtraTiles.cpp:393-410` | `Wallpaper::Read` peaks at 25 MB; `Photo` widgets keep both an `IWICBitmap` and an `ID2D1Bitmap`; `WidgetTile::icons` is cleared only in `DropDrawing()` and never pruned when pins change | Lower the peak with streaming scaling, keep only the `ID2D1Bitmap` for `Photo`, prune `icons` when pins change |
| `system/MediaSession.cpp:152,212,235` | Each of 8 instances holds `cover` + `sharpCover` (up to 3.6 MB × 8 ≈ **20 MB+**) and `PixelHash` copies the full pixels into a `vector<BYTE>` | **One `MediaSession` service** holds a single image + a 64 px thumbnail / strided-sample hash |
| `system/TrayPixels.cpp:37,50` | `Frame` keeps a GDI DIBSection (1.1 MB) and a duplicate `vector<uint32_t>` copy at the same time | Read a single slice directly (remove the copy) |
| `launcher/{StartMenu,DetailPanel,LauncherPanel}` | `StartMenu::phoneImage` (`StartMenu.h:114`), `DetailPanel::coverBitmap` (`DetailPanel.h:152`) and `LauncherPanel::rimStill` (`LauncherPanel.h:198`) are not released on hide | Drop them right after a `Hide()` grace period |
| `launcher/{SearchPanel,Overview,Switcher}`, `desktop/AppPicker` | Four classes each keep a full `std::vector<CatalogApp>` | One shared `Arc<[CatalogApp]>` from `otb-storage::AppCatalog` |
| `launcher/ActivityChips.h:216,219`, `system/NotificationFeed.cpp:108`, `shell/PhoneCompanion.cpp:118`, `system/YouTubeArtwork.cpp:296`, `custom/LiveSources.cpp:53,750,820,863` | Unbounded `logos` / `accents` / `shapes` / `speeds` / `lastWords` caches; phone / YouTube images without a resolution cap (2 MB JPEG / unlimited PNG) | Give them all an LRU cap (16–64) and a dimension cap (e.g. 512 px, 256 px for `PhoneCompanion`) |
| `settings/SettingsArt.cpp:144`, `ui/DockLook.cpp:27-28`, `ui/IconShape.cpp:202` | A static `Com<ID2D1Bitmap>`, a background image and an always-on off-screen DC stay resident | Move to window / view-owned caches released on hide or device loss |
| `settings/SettingsPages.cpp:44-45` | Each `Open()` copies about **1,500 heap closures** (300+ blocks × 5 `std::function`) and the page tree is not released on `Hide()` | A statically declared `Block` schema + a light `&mut PrefsStore` (release view state on `Hide()`) |
| `ui/Refraction.cpp:111-191` | `Still()` allocates four full buffers at once (a spike of up to **24 MiB**) | Optional move to a GPU D2D/HLSL effect + cache the result on the GPU |
| `ui/LocTables.cpp` + `LocNative.cpp` + `Loc.cpp` | 307 KB of source / about 520 KB of UTF-16 `.rdata` + a runtime `unordered_map` + a 4096-entry `cache` + an $O(N \times M)$ scan | A UTF-8 binary / compile-time `phf` map + Aho-Corasick (more than 60% less memory and binary size) |
| `CMakeLists.txt:42-43` (38 link libraries) + 4,700 lines of tests | DLLs of rarely used features (`winhttp`, `xmllite`, `wlanapi`, `bthprops`, `pdh`, and so on) are loaded at boot (`uuid` / `wbemuuid` are static GUID libraries and load no DLL, so they are not targets) | Split the tests into the `otb-qa` binary + `delay-load` the heavy system DLLs |
| `ui/Draw.cpp`, `FluidLook.cpp`, `TileOptics.cpp`, `SettingsCache.cpp` | Many screens re-allocate brushes / gradients / text layouts / geometry every frame | Generalize the window-owned bounded-LRU pattern of `SettingsCache.cpp` into **`otb-theme::PaintCache`** for every window |

---

## 5. Animation Optimization and Smoother Animation Design

### 5.1 Redesign of `FrameClock` / `FramePacer` / the speed system

1. **Remove the per-frame closure copy and the `mutable`-lambda trap (`gfx/FrameClock.cpp:83-92`)**:
   - The existing `auto current = steps;` copies the `std::vector<Entry>` on every tick (60–240 Hz) (at least one heap allocation per tick, more for closures with large captures) and calls the steps of the copy, so state kept inside a closure does not survive to the next frame. No `mutable` lambda step exists today, so this is a latent trap rather than a live bug (recorded in `native/AGENTS.md` as "keep state in members", and in the comment at `LaunchBloom.cpp:142`).
   - **Rust fix**: iterate in place with `tick(dt)` over a `SlotMap<AnimId, Box<dyn AnimTask>>`, and handle completion / removal through a deferred ID queue (`pending_remove`) to reach **zero heap allocations per frame**.
2. **Clean up the stacked speed settings (`ui/Style.cpp:94,107-108`, `gfx/FrameClock.cpp:79`, `ui/FluidArrival.cpp:30` and the other 21 `style::Pace()` call sites)**:
   - Today `FrameClock::SetPace(fluidPace)` (`FluidMotionSpeed`) has already multiplied `seconds` by the speed, and 20 places — `SettingsWindow`, `FluidArrival`, `LauncherPanel`, `NowBar`, `ActivityChips`, `FullscreenMedia`, `WidgetPresent`, `LaunchBloom`, `NoticeBanners`, `NoticePanel`, `QuickPanel` and others — multiply by `style::Pace()` (`FluidSpeedPercent`, applied only from UI version 100) **a second time**, giving 0.25× to 4× (only `MediaCard.cpp:328` is single-applied because it is based on `GetTickCount64`; `ActivityChips.cpp:1016 vs 1524` disagree on whether it applies). The two keys have separate sliders in the settings window (`SettingsPages.cpp:516,687`) and a code comment (`ActivityChips.cpp:1411`) assumes the stacking, but it is duplication from features being added one after another rather than a layered design: (1) the descriptions of the two sliders overlap ("Fluid animation speed" vs. "speed of every animation in the app"); (2) the multiplication is unintuitive (150%×150%=225%, 50%×50%=25%); (3) even inside one window, open / close / card arrival multiply both values while toggles, scrolling and page transitions use only `FluidMotionSpeed`, so the tempo drifts apart; (4) with UI 9.5 + "always keep Fluid animation on", the `FluidSpeedPercent` slider has no effect. **Owner decision (2026-12-10): merge them into one.**
   - **Rust fix**: merge `FluidSpeedPercent` and `FluidMotionSpeed` into **one setting key, `FluidMotionSpeed` ("Animation speed", 50–200%)**.
     - Keep a single slider on the "Transitions and motion" page and remove the "Fluid animation speed" slider from the "Fluid UI" page. The same value applies to every animation regardless of UI version or Fluid mode.
     - One-time migration: when `FluidSpeedPercent` was actually in effect (UI version 100 or later), set `FluidMotionSpeed = clamp(FluidMotionSpeed × FluidSpeedPercent / 100, 50, 200)` to preserve the previous Fluid feel; otherwise leave `FluidMotionSpeed` as it is. Note in the release notes any case where the product was clipped to the range.
     - The `FluidSpeedPercent` key is neither deleted from the file nor read (it is preserved as an unregistered key, so rolling back to the C# app or an older native build that shares the same `settings.json` still works). Migration completion is recorded in a separate marker key so the product is never applied twice.
     - Delete `style::Pace()` and the `seconds * style::Pace()` at its 21 call sites; only `FrameClock` applies `pace`, clamping in the order `dt = min(raw_dt * pace, max_dt)` (which also fixes the reversed existing order `min(raw_dt, 0.1) * pace`).
3. **Remove the 60 Hz blocking of the UI thread (`gfx/FrameClock.cpp:155-165`, `gfx/FramePacer.cpp:50-57`, `ui/GlassMenu.cpp:341`)**:
   - The existing `RunMessageLoop()` pumps no Win32 messages at all during `while (clock.Early()) FramePacer::Wait();`, so on a 120–240 Hz monitor in 60 Hz-limited mode input could be delayed by up to 15 ms. The `GlassMenu` modal loop omits the 60 Hz limit entirely.
   - **Rust fix**: one unified event loop, with `DCompositionWaitForCompositorClock` combined with non-blocking deadline skipping and a message pump (`MsgWaitForMultipleObjectsEx`) to remove the extra input latency caused by pacing; cache `QueryPerformanceFrequency` once at boot (today it is called in every `Early()` / `RealSeconds()` / `Tick()`); clean up the raw owning pointer in `FramePacer`'s `State` (one allocation for the singleton, never freed); and handle GPU resets.
4. **Better spring and easing math (`ui/Spring.h:19-31`, `ui/Motion.h:21-44`, `ui/Style.cpp:128`)**:
   - `Spring`: a fixed 1 ms Euler loop (a huge or infinite `dt` makes the loop run long — today `FrameClock` caps `dt` at 0.4 s, so 400 iterations is the upper bound, and NaN passes through without integrating) → **closed-form damped harmonic oscillator** + guards for NaN and an upper limit on `dt`.
   - `KeySpline`: 40-iteration bisection → 5 Newton-Raphson iterations; `SpringPosition`: remove the 0.12% jump snap at the `progress == 1.0` endpoint.
   - `Style::LiquidBackdrop`: disable the heavy DWM blur even in Fluid mode when `LightEffects` is on or `Blur == false`.

### 5.2 Asynchronous `WM_TIMER` / multiple clocks → one VSync `FrameClock`

| File:line | Current asynchronous timer / problem | Rust fix |
| --- | --- | --- |
| `island/Island.cpp:237-254,614,655-661` | The `kBars(33ms)` + `kScroll(33ms)` `WM_TIMER`s fight with `FrameClock`; `Pace::~Pace()` resets the `kScroll` timer on every `Render()`; a 3.0 s spin while charging; every frame builds a `CommandList` + `GaussianBlur` + duplicate geometry + a triple wave mesh | Fold all motion into a single `FrameClock` task + cache the blur / geometry + stop immediately when charging finishes |
| `ui/MediaCard.cpp:118,568,574` | `SetTimer(33/16ms)` + `GetTickCount64()` mixed with `FrameClock::Paced()` — **two clocks in use**; rebuilds a triple Bézier wave every frame | Drive everything from `FrameClock` + use a GPU transform / cache path for just the wave phase |
| `ui/Marquee.cpp:21-35` | Uses `GetTickCount64()`, ignores `FrameClock`, and **calls `SystemParametersInfoW` + `GetSystemPowerStatus` every frame** | Drive from `FrameClock` + event-cache the power / animation-setting state |
| `dock/Dock.cpp:1047,1464` | `kBoltTimer(16ms)` re-registered inside `DrawStatus`; a flashing `50ms` (20 fps) timer + a `RadialGradient` allocated per icon every frame | Merge into the `FrameClock` VSync + cache the gradient |
| `launcher/DetailPanel.cpp:187` | On every `kSpinTimer(16ms)`, `DrawScanIndicator` path / brush and the whole `Lines()` are recomputed | Drive from `FrameClock` + repaint only the scan arc (or use a DComp rotation transform) |
| `launcher/NowBar.cpp:286,862`, `ActivityChips.cpp:538,1316` | `ActivityChips` timer 7 (`33ms`, `:1316`) is not released in the hide branch (`:538-550`), so it keeps waking at 30 Hz while hidden (the handler paints only when `shown`, so nothing is painted); the `NowBar` ring timer (1 s, `:746`) is also not released (a no-op while hidden). The `NowBar` 33 ms marquee timer is already released on hide (`:295`) | A unified `NowBarMarquee` + stop timers / animations immediately on `Hide` |
| `settings/SettingsArt.cpp:16,126`, `SettingsWindow.cpp:384-395,416,595` | `ChargePreview` spins on `GetTickCount64` for 3.9 s even after leaving the page; unnecessary full `Render()` during the close fade; a pop from the 1.1 s cut-off of card arrival; caret blinking repaints the whole 1000x740 | Move to `FrameClock` + stop at once when leaving the page + skip `Render()` during the close fade + compute the total arrival time dynamically + remove the caret / null-context double pass |
| `launcher/NoticeSwipe.cpp:84`, `desktop/MediaFlight.cpp:445`, `Overview.cpp:350`, `custom/Rubber.h:66` | None of the four applies the Fluid-only `style::Pace()`; only `MediaFlight` ignores the animations-off setting (`NoticeSwipe`, `Overview` and `Rubber` already check it). `dt` is already clamped at `FrameClock.cpp:79` | Merge into the shared `FrameClock` tick policy |

### 5.3 Remove constant idle polling; per-frame hot paths and the move to DComp GPU animation

- **Remove constant background polling / UI-thread blocking**:
  1. `system/PinnedTray.cpp:165,194` + `system/TrayPixels.cpp:37,49` (**top priority**): while the host window is visible, a worker thread runs `PrintWindow(Shell_TrayWnd)` + `GdiFlush()` + pixel hashing every second. The visibility gate (`:165`), the UIA structure-change event (`:113`) and the 30-second fallback scan that runs only while visible (`:117`) **already exist**, so the remaining improvement is to replace the 1-second pixel poll itself with events such as `EVENT_OBJECT_NAMECHANGE` plus debouncing.
  2. `dock/Dock.cpp:161,736,763,834,866,1067,1068`: **a full `DrawApps()` repaint on every 700 ms timer (while the apps bar is visible, `:1492`)** + `GetWindowTextW` during rendering + a synchronous `badge-seen.txt` disk write + timers that are not stopped while `concealed` (`kInputTimer 300ms`, `kInkTimer 1s`, `kWifiTimer`, `kClockTimer`) → event-driven updates (only on title / badge change events), a debounced background disk write, and pausing all timers while concealed / auto-hidden.
  3. `dock/DockDisplays.cpp:212-214`: a system-wide `EVENT_OBJECT_LOCATIONCHANGE` (fires on every window move, scroll and caret change! It is installed only when there are two or more monitors and secondary docks / open-windows-only mode is on, `:124`) → narrow it to `EVENT_SYSTEM_MOVESIZEEND` + `EVENT_OBJECT_CREATE/DESTROY`.
  4. `dock/TopBar.cpp:74,187`: a synchronous `SendMessageTimeoutW(WM_IME_CONTROL, 20ms)` on the UI thread every 700 ms + a timer not stopped while `concealed` → `EVENT_SYSTEM_FOREGROUND` + `WM_INPUTLANGCHANGE` + a worker query, stopped while hidden.
  5. `custom/InputIndicator.cpp:90-105`: a permanent 250 ms thread poll → merge into the same IME events.
  6. `desktop/FullscreenMedia.cpp:110,636`: an unconditional 500 ms fullscreen repaint (`DrawTodo` / `DrawDual` read the disk every 0.5 s!) + a double `Paint()` in `Rise` / `Step` → repaint only on minute change or state change + a single step.
  7. `desktop/DesktopWidgets.cpp:69-73,272-276` and `WidgetTiles.cpp:135`: a full 1 Hz repaint of the analog clock (only on AC power) + blur recomputation. When the desktop is covered, the `Live()` list (system, network, gauges, power-list, care, storage, clock-analog) already skips drawing, so what remains is to stop kinds outside the list (such as `clock-digital`) when covered too, plus a blur cache.
  8. `custom/LiveSources.cpp:746-1277`: a 1 s `settings.json` re-parse + UIA tree walks (taskbar `Shell_TrayWnd` up to 200 elements every 3 s unconditionally `:864`; Discord up to 2000 elements every 2 s only during a call `:875`; Claude up to 600 elements every 3 s only when `LiveClaude` is on and the window exists `:894-900`) → in-memory cached settings + event-driven queries only while the process is active / opted in.
  9. `shell/AppControl.cpp:29`: a permanent 1.5 s `Maintain()` → shell-event-driven + low-frequency verification.

- **Remove per-frame hot paths (immediately relieves CPU/GPU load)**:
  - `launcher/BudsPopup.cpp:252,260`: a GDI `readability::At` screen capture on every animation frame (60–240 Hz) → sample once when it opens.
  - `launcher/DetailPanel.cpp:765`: `SolidPlate()` reads `settings.json` every frame + `DrawWash` creates a `GaussianBlur` every frame → cache them.
  - `launcher/Overview.cpp:457`: uploads the desktop BGRA to a new `ID2D1Bitmap` every frame → upload once and reuse.
  - `launcher/LaunchBloom.cpp:166`: for up to 6 s of waiting it rebuilds a full-screen `Membrane` + 4 gradients + `SetGlassOutline` on every VSync → cache the sheet layer once and composite only the 11 px orb.
  - `launcher/SearchPanel.cpp:322,136-262`: an O(N²) `LayoutCards` + `vector::insert(begin)` + `IDWriteTextLayout` creation on every scroll / caret blink → compute only when the results or width change.
  - `desktop/MediaFlight.cpp:269,302,331,409`: per flight, 3× `DwmFlush` on the UI thread + CPU mip generation (not per frame); per frame, about 540–1,080 `DrawBitmap` calls, one per 2 px row (`:409-425`) → GPU D2D/DComp textures + a single transform draw.
  - `launcher/QuickPanel.cpp:620`, `island/IslandMac.cpp:297`, `settings/IconStudio.cpp:262`, `ui/Refraction.cpp:188`: a GPU bitmap upload / rasterization every frame → cache by version key.
  - `desktop/WidgetPresent.cpp:170-188`: re-runs `CLSID_D2D1GaussianBlur` on every `Paint()` → blur once and cache it, redoing it only when the position / background changes.
  - `launcher/TileDrag.cpp:273-294`: spins on every VSync even when stationary while dragging in `AppDrawer` → tick only while in the edge-scroll zone.

- **Win32 `SetWindowPos` → DirectComposition GPU visual animation**:
  - `DockAutoHide.cpp:166` (moves 3 HWNDs with `SetWindowPos` every frame), `NoticeBanners.cpp:489`, `BudsPopup.cpp:317`, `Rubber.h:95`, `WindowDrop.cpp:187` (resizes an external window every frame for 180 ms) → switch to DComp `Visual::SetOffsetX/Y`, `SetScale`, `SetOpacity` and GPU composition to remove the jitter from DWM tree synchronization.

---

## 6. Removing the Risks in the Existing Code (Security, Safety, Concurrency, Recovery)

### 6.1 P0 — security and privilege-boundary vulnerabilities (5)

| # | Location (`file:line`) | Risk | Rust fix |
| --- | --- | --- | --- |
| 1 | `shell/AdminSupport.cpp:80-88,225-248,293` | (1) The elevated helper uses `MSGFLT_ALLOW` to accept `kActivate` / `kMinimize` / `kQuit` from every non-privileged process; (2) the elevated `WH_KEYBOARD_LL` forwards elevated keystrokes to an arbitrary squatter window without a `FindWindowW` check (when `answer & 2`, every key could be hijacked!); (3) a synchronous `SendMessageTimeoutW(80ms)` inside the hook; (4) SID prefix comparison and `taskkill` with a reusable PID | `otb-helper`: a **Named Pipe with a SID DACL** + `GetNamedPipeClientProcessId` + signature / image-path verification + safe termination through `CreateProcess`; when forwarding keys, verify the receiving window's PID / class / signature and use an asynchronous queue |
| 2 | `shell/Maintenance.cpp:50-52,126` | Runs a user-writable `%LOCALAPPDATA%\OneTaskBar\App\Native\Register-Identity.ps1` elevated with `runas` (a local privilege-escalation vector) | Place it under an admin-only ACL path (`Program Files`), or call the WinRT/COM package-registration API directly from Rust with no external `.ps1` |
| 3 | `system/SoftwareUpdate.cpp:117,168,260` + `Maintenance.cpp:88-100` | A TOCTOU window between the SHA-256 check and `CreateProcessW` (a real risk). Side notes: hex is not strictly validated (harmless, since 64 characters and a matching hash are required), and the redirect policy is not stated explicitly but relies on the WinHTTP default (no HTTPS→HTTP) | Verify the hash by streaming while holding open a file handle that blocks writers (`FILE_SHARE_READ`; `sha2` + strict hex) and then run it; enforce `WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP` |
| 4 | `settings/IconStudio.cpp:191,339-347` | `imageName` is validated only by length (`size()==68`). The value comes from the user's own `icons.json` and is used only for a display load, so it crosses no privilege boundary — a hardening item rather than P0. Checking the 16 MB / 8192 px limits after the full decode (`:339`, at `:344`) (an OOM risk of 256 MB+) is the real problem | Strict `^[0-9a-f]{64}\.png$` validation + `canonicalize` + a size / resolution check on metadata before decoding |
| 5 | `system/WifiScan.cpp:194-210` | `SecureZeroMemory` clears only `xml`, so the `key` and `password` strings stay in the heap in plaintext | Apply `zeroize::Zeroizing<String>` throughout |

### 6.2 P0 — memory safety / UAF / buffer overflow / UB / deadlock (18 reviewed, 16 valid)

> After checking against the code, #5 and #10 were removed because they are not defects, and #7, #8, #13, #14, #17 and #18 were toned down to match the actual code. Numbers are kept so existing references still work.

| # | Location (`file:line`) | Bug / UB type | Rust fix |
| --- | --- | --- | --- |
| 1 | `dock/Dock.h:33,317`, `Dock.cpp:1091,1765..1818` | `StatusPart::kMediaLead = 10` is used as an index into `ButtonPress statusPress[10]` → when the media capsule sits inside the status pill (`lead > 0`, `:319`), hovering or pressing that area reads/writes **one element past the end of the array (buffer overflow)**. Fix it first in the current C++ by growing the array to 11 elements, independent of the Rust migration | Type-safe indexing with `enum StatusPart` + `EnumMap` / `[ButtonPress; StatusPart::COUNT]` |
| 2 | `dock/FullscreenBand.h:13-33`, `.cpp:62` | No destructor → if it is destroyed without `Hide()` within about 0.22 s after `Show` (the step's lifetime), the `FrameClock` lambda is a UAF (`Hide()` stops the step, `:83`) | Cancel the `SlotMap` handle automatically on `Drop` |
| 3 | `launcher/NoticePanel.cpp:90-94` + `NoticeSwipe.cpp:82`; `ActivityChips.cpp:190-196` | `~NoticePanel` is missing `Stop(&swipe)` and `~ActivityChips` is missing `Stop(&revealFrames)` → **UAF** | An `AnimHandle` RAII guard (released automatically on destruction, so forgetting is impossible) |
| 4 | `settings/SettingsActions.cpp:43,65,152,167,175,203` | Six detached threads capture a raw `SettingsWindow*` (including the 180 s `RemoveClassic`) → **UAF** + unchecked `CoInitializeEx` | Send channel messages through a `Weak` handle / generation token |
| 5 | `settings/IconStudio.h:50`, `.cpp:130` | **(Removed — not a defect)** `~Surface` sets `message = nullptr` and `GWLP_USERDATA = 0` before `DestroyWindow` (`gfx/Surface.cpp:81-94`), so no message reaches the owner during destruction | Keep the same invariant (release the callback → destroy the window) in the Rust `Surface::drop` |
| 6 | `desktop/WidgetEditing.cpp:222-273` | If `Rebuild()` happens during the modal `glass_menu::Run()`, the `Widget&` reference is invalidated — **UAF** | Look up by ID (`WidgetId`) (hold no reference across the modal call) |
| 7 | `ui/TouchInput.cpp:55-77,114,165` | If the synchronous `SendMessageW` triggers a window-destroy callback, `this` is a UAF right after it returns (coordinates are passed after `ScreenToClient`, and Win32 mouse messages carry 16-bit signed coordinates by design, so truncation is not the issue) | A deferred event queue (`VecDeque<PointerEvent>`) |
| 8 | `launcher/SearchPanel.cpp:459-472`; `settings/SettingsPages.cpp:184,817,838,871,1018` | Unchecked vector / string indexing — the indexes come from hit-test ids and pickers built from the same containers, so no out-of-range path has been confirmed (a lack of defence against stale ids; a P1 hardening item) | Remove panics / out-of-bounds at the root with `.get()` slices / enum mapping |
| 9 | `custom/CrashLog.cpp:17-92` | Heap allocation inside `SIGABRT` / SEH, loader lock, `_wfopen`, UB from dereferencing `RSP` unchecked, truncation of non-ASCII paths | No in-process heap / CRT use at crash time — `otb-guard-bin` writes an **out-of-process dump** with `MiniDumpWriteDump` |
| 10 | `custom/LiveSources.cpp:95,102` | **(Removed — not a defect)** `replace(find(L"%t"))` has no `npos` check, but all four literals returned by `loc::Say` contain `%t`, so `npos` cannot occur | A safe `str::replace("%t", ...)` |
| 11 | `gfx/BackdropEffect.cpp:165-169` | Risk of a raw pointer to a stack `float matrix[20]` escaping + manual `new` / `Release` | Use the official `windows::UI::Composition` builder (delete the custom COM class) |
| 12 | `system/MediaSession.cpp:547-559`, `NotificationFeed.cpp:360-367`, `Radios.cpp:134-141` | WinRT `remove_*` is called while holding the `shared->gate` mutex → **AB-BA deadlock** | Run the event-token `remove_*` after releasing the lock |
| 13 | `MediaSession.cpp` (9), `NotificationFeed.cpp` (11), `Radios.cpp` (2), `gfx/WinComp.cpp:103,120`, 12 `ID2D1Bitmap1**` sites | 22 `reinterpret_cast`s without a QI (these are out-params whose type the WinRT ABI fixes, so not known UB) and 12 `ID2D1Bitmap1**` casts — type-safety debt. The GCC devirtualization problem with COM in an anonymous namespace is unverified | 100% compile-time checking with the `windows` crate's `cast::<T>()` / `Interface` trait |
| 14 | `custom/LiveSources.cpp:326`, `system/YouTubeArtwork.cpp:146-150` (fallback only when locked) | Reads a running browser's SQLite DB directly with `?mode=ro&nolock=1` — it is read-only, so the browser's file is not damaged, but reading a mid-write inconsistent snapshot can give query errors or stale rows. (`NotificationActivation.cpp:173` is a read-only open with normal locking and a 30 ms `busy` timeout, so it does not apply) | The severity is low, but reading while Chrome/Edge is writing can occasionally give `SQLITE_CORRUPT` or torn reads, so the safeguard stays: copy to a temporary snapshot file (size cap, retries) and open that read-only; if it fails, silently skip that round |
| 15 | `main.cpp:433-748,894,1721-1772`, `GlassMenu.cpp:48`, `DockLook.cpp:27`, `Glyphs.cpp:19`, `Text.cpp:32`, `SettingsArt.cpp:144`, `FramePacer.cpp:28` | Static COM destruction crashes after `RoUninitialize()`; 13 test branches (`main.cpp:439-746`) miss `Compositor::Release()`; destruction-order UAF in `main.cpp` | The **principle of zero global static COM** + a strictly ordered `Drop` of a single `AppRuntime` RAII |
| 16 | `custom/LiveSources.cpp:1089,1518,1642` | A race on the unlocked `static unique_ptr<DoNotDisturb> quiet` + `CoInitializeEx(MTA)` on the UI thread + an unbounded hang in the UIA `worker.join()` at shutdown | One `otb-system` DND/Audio service + workers that can time out / be cancelled |
| 17 | `custom/Power.cpp:157,203,224`, `InputIndicator.cpp:92`, `shell/Icons.cpp:54,156,280,293`, `DeviceLevels.cpp:175`, `NotificationImages.cpp:219`, `PowerMode.cpp:37`, `Weather.cpp:294`, `ui/Draw.cpp:78` | UAF at detached-thread exit, races on unlocked `static` maps and sets, the `nvidia-smi` pipe being read after a 2.5 s `Wait` so that a full pipe stalls the worker for 2.5 s and loses output (not a deadlock), a `Wic()` STA→MTA violation (unverified), a thread spawned without limit per uncached thumbnail (`Icons.cpp:293`) | A shared bounded worker pool + `CancellationToken` + a worker-only WIC factory + `Read` before `Wait` |
| 18 | `ui/OutsideClick.h:13-59`, `LauncherPanel.cpp:24`, `NowBar.cpp:36`, `ActivityChips.cpp:44`, `Switcher.cpp:19`, `DockOverflow.cpp:21`, `TrayPanel.cpp:28`, `Island.cpp:28` | `OutsideClick` has copy / move not deleted, and if a `keep` callback arms / disarms, the list changes during iteration. Seven modules each re-implement a file-local `hooked` pointer and their own hook (no overwriting across modules; a clash is possible only when a class has two or more instances) | A single snapshot dispatcher `otb-widgets::OutsideClickManager` + RAII registration tokens |

**FFI rule — by-value arguments of `#[implement]` COM callbacks**: before implementing a COM callback with `#[implement]`, check whether the generated `*_Vtbl::new` shim takes any argument by value whose type has `Drop` (`VARIANT`, `PROPVARIANT`, `BSTR`, interfaces, ...). The shim drops it, freeing a second time an `[in]` value the caller owns. If there is one, do not use that callback, or restrict it to cases where the argument holds no heap value (for example watching scalar properties only) and pin that with a regression test. Do not work around it by overwriting the received value with `VT_EMPTY`: that mutates through a shared reference (UB). How to check: find the signature with `rg 'unsafe extern "system" fn <Method>' windows-0.62*/src/Windows` and see whether the by-value argument's type has an `impl Drop` in `windows/src/extensions`. Case: `IUIAutomationPropertyChangedEventHandler`'s `VARIANT newValue` freed BoundingRectangle (SAFEARRAY) and Name (BSTR) twice, giving `STATUS_HEAP_CORRUPTION` as an auto-hidden taskbar slid in (fixed in 58adbda by watching IsOffscreen only, `watched_properties_carry_no_heap_values`). The other five `#[implement]` uses checked (`otb-gfx` backdrop and wincomp, `otb-system` audio's `IAudioEndpointVolumeCallback` and `IMMNotificationClient`, the UIA structure event) take no by-value argument with `Drop`.

### 6.3 P1 — crash recovery, data integrity, locale, multi-monitor and detail bugs (16+)

- **Transactional crash recovery (`otb-guard`)**:
  - `OsdGate.cpp:85` / `ToastGate.cpp:86`: non-atomic `_wfopen` leases → an atomic lease with `write -> sync_all -> rename`.
  - `ToastGate.cpp:40` / `NotificationCenterRoute.cpp:38,106`: hard-coded Korean / English window titles (`"새 알림"`, `"Notification Center"`) → locale-independent identification by process / class / Band / UIA `AutomationId` (supports Japanese, Chinese and other-language Windows).
  - `Takeover.cpp:276` (the taskbar is not restored when restarted without `--replace`), the `ABM_NEW` app-bar leak in `Dock` / `TopBar` / `Island`, `custom/Look.cpp` never restoring changes to third-party browser window attributes, and the `MediaFlight` DWM-transition-disable lease (PID + CreationTime verification) → all folded into the `otb-guard` unified lease registry.
- **Data integrity and IPC**:
  - `shell/DataStore.cpp:57-109`: the atomic replace with a temporary file + `ReplaceFileW` / `MoveFileExW(MOVEFILE_WRITE_THROUGH)`, with retries and backup restore, **already exists**. What is missing is a cross-thread / cross-process read-modify-write mutex and a `FlushFileBuffers` (`sync_all`) of the temporary file before the replace; remove the double file read at the same time.
  - `shell/LogonTask.cpp:126`: the single task name `OneTaskBar.Native.Once` collides → a unique task name (UUID / PID). (The 256 B `TokenUser` buffer at `:28` is comfortably larger than `TOKEN_USER` plus the maximum SID of 68 B, so it is not a problem.)
  - `shell/OutsideRun.cpp:16`: a predictable event name and the `ASFW_ANY` restriction.
- **Bulk fixes of reviewed functional, locale and multi-monitor bugs**:
  - `QuickPanel.cpp:592`: `appsKey` is reset by every `DrawSlider` call (including brightness), so it is lost in layouts where the brightness slider is drawn after volume — fix this.
  - `FullscreenTiles.cpp:372`: change the drag reorder from `std::swap` to a `slice::rotate_*` move.
  - `ClipboardPanel.cpp:53`: remove the hard-coded `bool open = true;` (read / close only when `OpenClipboard` really succeeds, paste after an asynchronous focus check, release the listener / hook at exit).
  - `activity/ClockApp.cpp:38,53`: fix the `kUInt32` sign-extension error and remove the `4096B / 64 entries` cap + mount the hive only when the file's `mtime` changes.
  - `Dock.cpp:400` (check `GetMonitorInfoW` failure), `DockAutoHide.cpp:94` (fix the auto-hide area calculation for vertical / Dex), `WindowDrop.cpp:115` (reposition the cancel hint when moving between monitors), `WindowPreview.cpp:59` (fix a closed preview reopening because `kRebuildTimer` is not released), `TrayPanel.cpp:171` (fix `kClickTimer` not being released).
  - Unify `DockMonitor()` → `PanelMonitor()` in the four `LauncherPanel`-family panels (`QuickPanel`, `DetailPanel`, `CalendarPanel`, `NoticePanel`) and apply `UseMonitorDpi` to `FluidUnfold` / `TileDrag` / `NoticeBanners` / `BudsPopup` / `Switcher`.
  - `WidgetSelection.cpp:168` (fix distortion in cross-DPI group drags), `WidgetScreens.cpp:53` (an out-of-bounds guard for an empty `screens`), `DesktopWidgets.cpp:153,368` (validate span numbers + reset user data on `WM_DESTROY`), `WidgetExtraTiles.cpp:389` (move the synchronous photo-folder walk to a worker thread).
  - `SearchData.cpp:197,235,116` (use `FOLDERID_Downloads`; replace the `std::wregex` URL check with a linear URL parser — the pattern is anchored and separates repeats with a literal `.`, so the problem is slowness and locale dependence, not ReDoS; `i64` ticks), `SearchText.cpp:182,263` (C-locale `towlower` → Unicode case folding + pre-fold once at load), `WindowsIndex.cpp:97-118` (it is already off the UI thread and has a cancel flag; only improve the fact that the ADO `Execute` itself cannot be interrupted for up to 2 s).
  - `IconStudio.cpp:438-474` (remove the 9 presents on the live swap chain → off-screen-only ICO encoding and rejection of failed frames), `SettingsWindow.cpp:622` (prevent a double commit on Enter), `core/Json.cpp:49,119,281` (C-locale dependence and `nan/inf` problems → `serde_json`), `core/Log.cpp:32,50` (64 KB stack buffer and unlimited log → `tracing`), `BudsWatcher.cpp:129` (validate `dbch_size`), `SoundFile.cpp:15` (MCI leak → WASAPI / `rodio`), `BudsModel` vs. `DeviceLevels.cpp:35` (unify the missing Korean `"버즈"`), move the synchronous `OpenProcess` / disk write in `NoticePanel` `FrontChanged` to a worker, and replace every ABA raw-pointer comparison (`toneOf`, `logos`, `paletteOf`, `ID2D1Device*`, `ID2D1DeviceContext*`, `HWND`) with `DeviceGeneration`, `Arc` and `(HWND, pid, start_time)` keys.

---

## 7. Full List of Excess and Dead Code to Clean Up and Delete

### 7.1 Test and probe code to move out of the production binary (~4,700 lines → `crates/otb-qa`)

Because of `file(GLOB_RECURSE SOURCES ... src/*.cpp)` at `native/CMakeLists.txt:25`, the code below is always compiled into the shipped `OneTaskBarNative.exe`. In Rust all of it is isolated in `crates/otb-qa` or `#[cfg(test)]` and excluded 100% from the production binary.

- **21 dedicated Check / Probe files (~3,789 lines)**:
  - Root: `PanelProbe.h` (53L), `PanelProbe.cpp` (1,093L)
  - `desktop/`: `WidgetChecks.cpp` (224L), `WidgetBudsChecks.cpp` (107L)
  - `dock/`: `PinnedTrayChecks.cpp` (347L), `TopBarArtworkChecks.cpp` (145L), `TopBarPowerChecks.cpp` (189L)
  - `launcher/`: `BudsPopupChecks.cpp` (132L), `NoticeChecks.cpp` (48L), `StartMenuChecks.cpp` (95L)
  - `settings/`: `ServiceChecks.cpp` (81L), `SettingsChecks.h/.cpp` (271L), `SettingsMotionChecks.cpp` (148L), `SettingsNavigationChecks.cpp` (95L), `SettingsProbe.h/.cpp` (187L), `SettingsWindowChecks.cpp` (134L)
  - `ui/`: `IconShapeChecks.cpp` (232L), `TouchChecks.h/.cpp` (205L)
- **Test and probe code inside production files (~900+ lines)**:
  - `main.cpp:95-248, 349-811, 854-885, 1691-1702` (about 650 lines of CLI test / probe branches and `RunProbe` / `RunDockProbe`)
  - `settings/SettingsWindow.cpp:170-324` (`ProbePage`, `ProbeControls`, 155 lines — already broken code that disagrees with the `BuildSections()` order) + `SettingsPaint.cpp:10-23` (`PaintStats` / `MadePaint*`) + `SettingsModel.h:108-109`
  - `dock/`: `DockDisplays.cpp:238-281`, `DockSides.cpp:223-236`, `DockDrag.cpp:171-185`, `DockOverflowRow.cpp:53-59`, `TopBar.cpp:497-510`, `WindowPreview.cpp:70-76`, and the `friend class PinnedTrayChecks` in each header
  - `island/`: `Island.cpp:403-414` (`ProbeMedia`), `Island.h:49` (`ProbeSwitch`)
  - `activity/`: `Activities.cpp:339-350,509-578`, `ClockApp.cpp:139-166` (`WriteSample`)
  - `launcher/`: `ActivityChips.cpp:168-181`, `StartMenu.h:32-41`, `AppDrawer.h:31-35`, `QuickPanel.h:35,49-51`, `DetailPanel.h:34-41`, `NoticePanel.h:38,48-54`, `NoticeBanners.h:42`, `BudsPopup.h:37-38`, `NowBar.h:106`, `Overview.h:36`, `Switcher.h:36`, `LaunchBloom.h:22`, `TileDrag.h:50`
  - `desktop/` and `custom/`: `WidgetEditing.cpp:456-520`, `FullscreenTiles.cpp:480-518`, `DesktopWidgets.h:33..104`, `MediaFlight.h:62,67`, `LiveSources.cpp:594-625,1189-1253,1324-1325` (`NowBarDummy` — not probe-only: it is a feature exposed to users through the settings slider "Test dummy Now Bar" (`SettingsPages.cpp:572`), so removing it means removing the slider too and noting it in the release notes)
  - `ui/` and `gfx/`: `MediaCard.cpp:583-609`, `Loc.cpp:168-189`, `BackdropEffect.cpp:195-197`

### 7.2 Complete list of confirmed dead code, files and symbols to delete

| File:line | Symbol / code | Reason (to delete) |
| --- | --- | --- |
| Root `QuickWidgetChecks.cs` | 0-byte empty file | An orphan added empty in commit `aa3562a` (the real class is `src/QuickWidgetChecks.cs`) → delete immediately |
| `ui/TileOptics.cpp:49-73,100-151` | `Tile`, `LiquidEdge`, `TileShadow`, `Flare`, `kFlareSeconds` | Zero external callers (about 120 of 153 lines fully dead) |
| `ui/Material.cpp:38-64` | `FluidEdge`, `Light` | Not declared in the header, zero callers |
| `ui/FluidLook.cpp:118,181-187,195-215` | `Hollow`, the `Morph(..., hide=true)` branch, unused `middle` | Zero callers |
| `ui/Style.h:21`, `Style.cpp:132` | `style::FluidPace()`, the ternary with identical arms `fluid ? 1.35f : 1.35f` | Zero callers / a meaningless branch |
| `gfx/WinComp.h:60-63`, `Surface.cpp:142` | `ICompositionPathGeometry`, `auto interop = ...` | Zero callers / unused variable |
| `PanelProbe.cpp:165-169`, `TextField.cpp:175,224` | `RunBudsProbe`, the `before` variable | Zero callers / unused variable |
| `dock/Dock.cpp:24,30,96,119,123,132,545..1012,1869,1904,1911` | `White`, `Hex`, `TextWidth`, `DrawBattery`, dead `quickTaken` / `clockTaken` branches, duplicate `#include`, double `style::Reload()`, double `Refresh()+Draw*()` | Fully unused / remove duplicate execution |
| `island/IslandSquircle.cpp:104` | `TileColour(kind)` | A one-line pass-through |
| `launcher/StartMenu.cpp:198-199` | `CreateSolidColorBrush(material::Text(), ...)` | Created every frame and never used! |
| `launcher/NowBar.cpp:146,164-168` | The `name` variable, and `TextWidth(...)` computed then discarded with `(void)textWidth` | Wastes a DirectWrite layout on every `FitAlone()` |
| `launcher/ActivityChips.h:177`, `.cpp:1249,1289` | `custom::Rubber rubber;`, `(void)red;` | Unused member / variable |
| `launcher/QuickPanel.h:97,160`, `.cpp:492,790-791` | `kPickClose`, `bool probing = false`, `tall ? rect.top : rect.top` | An ID that is never emitted (delete the dead handler branch at `:790` too) / a flag that is never read / a ternary with identical arms |
| `launcher/Overview.h:79`, `LauncherField.h:33`, `FluidUnfold.cpp:79` | `strip`, `scrollStrip`, `owner`, `base` | Unused members / locals |
| `launcher/DetailPanel.cpp:110-111,359` | The un-migrated stub branches for `"집중 타이머"` (focus timer) and `"디스플레이"` (display) | Sort out whether they are reachable or used |
| `launcher/{NoticePanel:834, NowBar:1021}` | `case AudioWatcher::kVolumeMessage: return true;` | A full `AudioWatcher` is created just to discard volume events (replace with the shared service) |
| `custom/ClipboardPanel.cpp:4,82-100` | `#include <mutex>`, `ReadNow()` | Zero callers |
| `custom/FirstRun.h:23`, `.cpp:39-40,80,103,144` | `EnableApprovalMode()`, `approvalAsked`, `note`, `rebootPending` | Zero callers / always-false or empty branches |
| `custom/LiveSources.cpp:106-117,1201` | `BudsLevels()`, `GetWindowsDirectoryW` | Dummy-only / result entirely unused |
| `desktop/WidgetClockTiles.cpp:198-200` | `Com<ID2D1SolidColorBrush> ink` | Created and never used |
| `shell/DataStore.cpp:243`, `Maintenance.cpp:85` | `data::SetStatusItem`, `maintenance::CanInstallUpdate` | Zero callers |
| `settings/SettingsPages.cpp:414..1108` | The permanently hidden `install` block (`visible = false`), the dead `"미구현 기능"` (unimplemented features) `Gather` router, 8 slider `detail`s that are never shown, 2 unused `Chips::bottom`, the duplicate `ShowNowBar` | Remove dead UI / settings routers |
| `settings/SettingsModel.h:56`, `SettingsLayout.h:7`, `SettingsArt.cpp:67`, `IconStudio.cpp:532` | `int field = -1`, `kCard = 30`, `fluidUi ? 12 : 12`, the `WM_TIMER` → `Render()` handler | Unused field / constants. The `WM_TIMER` handler is not empty: IconStudio has no `SetTimer` of its own, but delete it only after confirming whether the `Surface` resample timer (`gfx/Surface.cpp:171`) reaches it |
| `search/SearchData.cpp:61-68`, `SearchText.cpp:167,172` | `Escape()`, duplicate aliases (`"파워쉘"`, `"왓츠앱"`) | Unused function / duplicate words |
| `ui/BudsSymbol.cpp:4-5`, `ui/GlassMenu.cpp:95-103` | Unused `<regex>` / `<cwctype>`, a dynamic `GetProcAddress` for the already-linked `shcore` | Remove the unnecessary headers / loading |

### 7.3 Excess boilerplate and duplicated code to merge

1. **Remove hand-written WinRT / COM / JSON / Regex code**:
   - `system/WinRt.h`, `gfx/WinComp.h/.cpp`, `gfx/BackdropEffect::Effect`, `native/tools/PinterfaceIid.ps1`, `core/Com.h`, `core/Json.*` → `windows` + `serde_json`.
   - `ui/OutputKind.h` (included by two TUs, `Hud.cpp` and `QuickPanel.cpp`; its three `static` `wregex` objects are built once per process, so the cost is `<regex>` compile time and code size), `custom/Widgets.cpp:8-24` (recompiles 8 regexes per call), `launcher/BudsPopup.cpp:48` (recompiles 2 regexes per notification) → replace them all with simple case-insensitive substring matching.
2. **Merge duplicated UI, motion and utility code**:
   - The 10 engines shared by `NowBar` ↔ `ActivityChips` (`Smooth`, `FluidPourSpring`, `FrameCoalescer`, `ProgressRing`, `StackDots`, `FluidFoldOrb`, `LeaveTween`, marquee, `OutsideClick`, and 16 callbacks of glue).
   - The folder / drag host `StartMenu` ↔ `AppDrawer` (`FolderGridHost`), and the `PowerMenu` of `StartMenu` ↔ `QuickPanel`.
   - The search bar `SearchPanel` ↔ `LauncherField`, and the `SmoothScroller` of `AppDrawer` ↔ `SearchPanel`.
   - The status-bar renderer `Dock` ↔ `DockSides`, and the screen-luminance sampler `Dock` ↔ `TopBar` (`adaptive_ink.rs`).
   - Sliders (3 copies), switches (2), `ScrollView` (2) and `DropDown` / `GlassMenu` (2) across `SettingsBlocks` ↔ `IconStudio` ↔ `ui/PillSlider`.
   - `WidgetCatalog` ↔ `FullscreenTiles::FullscreenFamilies`, and the app pickers `AppPicker` ↔ `FullscreenCorners`.
   - `SystemDark` / `WindowsDark`, two `KnownFolder`s, `PaintCache` vs. `draw::Label` / `SettingsPaint`, `Argb()` (16 file-local definitions; 18 including two with different signatures), linear-gradient helpers (2 `Linear()` + 2 `Gradient()`), `HitTest` (5), `TME_LEAVE` (4), hand-rolled `WH_MOUSE_LL` (7 outside-click hooks + `GlassMenu.cpp:336` → one `OutsideClickManager` that grows out of the existing `ui/OutsideClick.h` helper), tooltip creation (3), battery / AC helpers (5).
3. **Merge duplicated settings keys**:
   - `FluidSpeedPercent` (`Style.cpp:94`) + `FluidMotionSpeed` (`Style.cpp:107`) → merged into the single key `FluidMotionSpeed` (decided; migration rules in §5.1-2; the slider count drops from two to one, a user-visible change, so note it in the release notes).
   - `DockSolidBackground` + `DockBackgroundKind` (`SettingsPages.cpp:445-467`) → synchronize into a single state model.

---

## 8. Plan for Retiring the Legacy C# (`src/`) and Cleaning Up Packaging and CI

The legacy C# (`src/`, 392 files, 48,831 lines) has already been replaced by `native/`, but it can be deleted safely only after the following **four active coupling points** are separated.

1. **Switch `.github/workflows/signed-candidate.yml`**:
   - It still builds and signs the legacy C# (`./Build.ps1 -SkipTests`, `dist/OneTaskBar.exe`, `tools/BuildInstaller.ps1`, `tools/signpath-*.xml`) → replace it with a Rust workspace (`cargo build --release --workspace`) + a signing workflow for the `native/packaging/` output.
   - The native C++ CI `.github/workflows/windows-build.yml` (a hash-pinned WinLibs toolchain → `Build-Native.ps1` → `Build-Package.ps1`, two channels: stable / beta) must also move to the Rust toolchain (a version-pinned `rust-toolchain.toml` + `Cargo.lock` with `--locked`). During the transition, run the C++ build and the Rust build side by side.
2. **Separate the `tools/Setup.cs` dependency at `native/packaging/Build-Package.ps1:78-84`**:
   - It currently compiles the root `tools/Setup.cs` (`/define:NATIVE_APP`) with the .NET 4.0 `csc.exe` to produce the installer → replace it with a lightweight Rust native setup binary (`otb-setup`, the 22nd crate), or make `Build-Package.ps1` independent.
   - `Build-Package.ps1` also puts the root `Package.appxmanifest`, `OneTaskBar.manifest`, `LICENSE`, `THIRD_PARTY_NOTICES.txt` and `assets/*` (`:33-40,83`) into the package, so these files are not legacy — exclude them from the deletion list or move them into `native/` (later the Rust workspace).
3. **End the scraping of `src/Loc*.cs` by `native/tools/Make-LocTables.pl`**:
   - It currently extracts the translation tables from `src/LocEnglish.cs`, `src/LocJapanese.cs` and `src/LocChinese.cs` to generate `LocTables.cpp` → extract and freeze neutral UTF-8 translation files (`assets/i18n/{ko,en,ja,zh}.json`) as the single source of truth (SSOT), and have `otb-i18n` embed them as a compile-time `phf` table.
4. **Keep `Package.appxmanifest:3,7` and `data::CSharpRunning()` continuous**:
   - Keep the Windows notification-identity version floor (`:3`, `Identity Version`) and the existing MSIX app-ID mapping (`Id="Native"` → `Native\OneTaskBarNative.exe` at `:7`) so existing users' notification consent is not reset. If the executable name changes, this entry must change with it (see the note in §3.2).
   - `data::CSharpRunning()` (`shell/DataStore.cpp:44`) looks at the C# app's mutex `Local\OneTaskBar.Desktop`, not at an exe name. While the C# app may still be on users' PCs, keep only this mutex check (do not write the C# data files while the C# app is running) for minimal compatibility, and clean up everything else.
5. **Split ARM64 and x64 architecture packages (Phase 8)**:
   - Split the current single `ProcessorArchitecture="x64"` `Package.appxmanifest` and the installer/signing scripts into separate `aarch64-pc-windows-msvc` (ARM64) and `x86_64-pc-windows-msvc` (x64) packages in Phase 8. Leave the existing manifest and install scripts untouched during Phases 0–7.

- **Final cleanup targets (executed in Phase 8)**:
  - `src/` (392 C# files), `Build.ps1`, `OneTaskBar.exe.config`, `Enable-Notifications.ps1`, `Read-Apps.ps1`, `Install.ps1`, `Uninstall.ps1`, `Uninstall.cmd`, `tools-package.py`, `QuickWidgetChecks.cs` (0 B), and the legacy-only `tools/*.{cs,ps1}` (`Guard.cs`, `BuildInstaller.ps1`, `Publish-Release.ps1`, `Test-UI.ps1`, and so on) — delete them after creating a separate archive tag.
  - **Do not delete**: `tools/Measure-Runtime.ps1` (its `-Native` mode measures the native main + guard and is used as is for the §10 KPI measurements; the process name `OneTaskBarNative.exe` and the window class `OneTaskBar.Native.Control` are baked in, so update it together with any rename), `tools/Setup.cs` (until `otb-setup` replaces it), and the root `OneTaskBar.manifest`, `Package.appxmanifest`, `assets/`, `LICENSE` and `THIRD_PARTY_NOTICES.txt`.
  - The root `AGENTS.md` is still written for the C#/WPF app, so rewrite it for the Rust workspace in Phase 8 together with `native/AGENTS.md`.
  - `native/tools/PinterfaceIid.ps1` — delete, since it is unnecessary after moving to the Rust `windows` crate.

---

## 9. Phased Rust Migration and Refactoring Roadmap (Phase 0 – Phase 8)

Every phase keeps the existing `%LOCALAPPDATA%\OneTaskBar\Data\*.json` data 100% compatible and is verified one vertical slice at a time.

| Phase | Core work | Deliverables and exit criteria |
| --- | --- | --- |
| **Phase 0**<br>Groundwork and baseline freeze | 1. Create the Cargo workspace (`Cargo.toml`) and the skeletons of 21 crates<br>1-1. Immediate fix in the current C++, independent of Rust: the `statusPress[10]` overflow (§6.2 #1)<br>2. Delete the root 0 B `QuickWidgetChecks.cs`, split the translation data into `assets/i18n/*.json`<br>3. Implement `otb-core`, `otb-i18n`, `otb-storage` (existing JSON schemas + preservation of unregistered keys + atomic `sync_all` + `ReplaceFileW`)<br>4. Freeze the current C++ A1A4 `Measure-Runtime.ps1` figures and the panel screenshot baseline (`.qa-data/baseline`) | `cargo test -p otb-core -p otb-i18n -p otb-storage` passes 100%, and the existing-data round-trip tests pass |
| **Phase 1**<br>Graphics, continuous curvature and animation core | 1. `otb-gfx`: `ComApartment` + `Device` (+ generation counter), `windows::UI::Composition` `Compositor` / `BackdropEffect`, a `Surface` whose backing can be released/rebound across device loss (including `CornerShape` in glass cache key), `SlotMap FrameClock` + non-blocking `FramePacer`, analytical `Spring` / `KeySpline` / `Tween` / `ButtonPress` / `DockPress`<br>2. `otb-theme`: the **single G2 continuous-curvature engine (`CornerShape::{ContinuousG2, Circle, Pill, IconSquircle}`)**, `RadiusToken`, `concentric()`, flush `stroke_g2_with_brush()`, `PaintCache`, `Material` / `FluidLook` (G2 membrane), `Glyphs` / `IconShape` geometry and cache layers<br>3. `otb-widgets`: `Text` (LRU), `TextField`, `GlassMenu`, `BatteryPill`, `PillSlider`, `ScrollView`, `Marquee`, a deferred-queue `TouchInput`, `OutsideClickManager` | Unit tests for G2 curvature / circle / pill geometry + a 120 Hz `FrameClock` allocation-free, jitter-free smoke test + visual sample checks of G2 vs. Circle |
| **Phase 2**<br>OS / WinRT / security / recovery backends | 1. `otb-guard` + `otb-guard-bin`: atomic `WindowLease`, locale-independent window identification, an out-of-process `MiniDumpWriteDump` crash reporter in `otb-guard-bin`<br>2. `otb-winrt`: a singleton `MediaSession` on the `windows` crate, `NotificationFeed` / `Activation` / `Images` (G2 clip + rounding), `Radios`, `WallpaperPreset`, `Geolocator`<br>3. `otb-system`: singleton `Audio` / `Brightness` / `Wifi` / `DND`, event-driven `PinnedTray` / `TrayIcons`, `BudsWatcher`, a safe `SoftwareUpdate` (hash verification while holding the handle), `WifiScan` (`zeroize`), `SoundFile` (WASAPI)<br>4. `otb-shell` + `otb-helper`: a Named Pipe `AdminHelper` with SID DACL + PID / path verification, LRU `Icons`, `quick-xml` `PackageLogo`, `StartKey`<br>5. `otb-search` + `otb-activity`: pre-folded search, `LiveSources` split into 7 modules, an mtime-driven `ClockApp` parser | Unit tests for `otb-search` / `ClockApp` + an `AdminHelper` spoofing-rejection test + `otb-guard` crash-recovery verification + idle background-thread / polling verification |
| **Phase 3**<br>Always-on surfaces (Dock, TopBar, Island) | 1. `otb-dock`: merge `Dock` + `DockSides`, remove `statusPress[10]`, remove the 700 ms permanent repaint, the global `LOCATIONCHANGE` and the 700 ms UI-thread IME blocking, vertical-dock progress bar / `9+` badge, TopBar charging height, WindowPreview DWM G2 clip, DockOverflow G2 scroll clip, DComp auto-hide<br>   - Replace-mode done criterion: the pinned tray fills and clicks reach it. Auto-hide or moving the taskbar off screen removes the UIA tray elements (measured: no buttons while hidden), so Explorer's taskbar stays in place and the dock covers it, or it is DWM-cloaked/transparent; check with the same diagnostic test that a cloaked taskbar keeps its UIA tree (on device: masking in place keeps buttons, tray and capture). For users with Windows auto-hide on, the default keeps auto-hide (screen space first, the tray shows the last list); the new Rust-only setting key `DockReplaceLiveTray` (default false) holds auto-hide off during the run for a live tray. Exposed in the Phase 6 settings UI<br>2. `otb-island`: a single G2 morph (remove the n=2.0↔2.6 jump), `FrameClock` integration, shrink the idle swap chain, strictly keep the satellite and transport buttons as `Circle`<br>3. **Deferred Phase 1 Win32 / window / widget bindings**: `OutsideClickManager` `WH_MOUSE_LL` hook, `TouchInput` `WM_POINTER` bridge, `TextField` IMM32 / clipboard integration, `GlassMenu` window host and glyph rendering, `Surface::{use_monitor_dpi, resample, set_glass_outline, set_dpi_changed_handler}`<br>4. **Phase 3–4 (implemented with first consumer)**: GPU Refraction and G2 SDF, remaining `FluidLook` effects, `PaintCache` gradient cache, `GlyphId` and remaining glyphs, `IconShape` pixel analysis<br>5. **`otb-system::pinned_tray` collection backend**: wire a UIA tree reader (including `automation_id`) into `TrayMonitor` with `PinnedTrayView` as its first consumer, tidy `next_deadline`, and make the guard's NotificationCenter branch reachable through `automation_id`. The tray overflow panel is ported together with the taskbar-masking layer<br>6. **Phase 2.6 leftovers**: hook up `start_key` and send the synthetic Win-up for `release_win_vk` with `SendInput`, the `service.rs` `worker_running` counter, helper `ConnectNamedPipe` backoff and idle exit | Screenshot comparison of the 4-side / Dex dock + TopBar + Island (Mac/Squircle) at 1× / 2× DPI, zero memory-safety warnings, and **before the first live surface run** an on-device `otb-guard` check (`Ctrl+Shift+Tab+1` kill → recovery, `restore_window` styles and DWM border restored) |
| **Phase 4**<br>Launcher, quick settings, notifications, Now Bar | 1. `otb-launcher`: a lazy panel registry + **one shared `FluidUnfold`** + grace-period `Surface` release on hide<br>2. Merge the `NowBar` + `ActivityChips` shared engine, split `DetailPanel` into 4 pages + a G2 password input, concentric radii (<=22) and the `appsKey` fix for `QuickPanel` / `Classic` / `Edit`, `StartMenu` / `AppDrawer` / `SearchPanel` (remove the O(N²) layout, make `kClose` a true circle), `CalendarPanel` / `NoticePanel` / `NoticeBanners` / `BudsPopup` (remove per-frame `readability`, logo LRU), `Overview` / `Switcher` (free ~66 MiB on hide)<br>3. Verify that every round element in every panel (the UI 8.5 round toggle, the calendar selected day, DND, the 44x44 action button, and so on) stays 100% `Circle`<br>4. **Phase 3–4 (implemented with first consumer)**: GPU Refraction / G2 SDF, remaining `FluidLook` effects, `PaintCache` gradient cache, `GlyphId` + remaining glyphs, `IconShape` pixel analysis<br>5. `Hud` + `OsdGate` (replace mode's own volume and brightness bar, Windows' OSD made transparent; C++ `main.cpp:1396-1403`): the takeover's lease rules (lease first, no change on failure, guard recovery), the island taking brightness (`ShowBrightness`). With the island alone, Windows' OSD shows with it, as in C++ | Functional, visual, animation and DPI parity for every launcher panel + confirmation that VRAM / Private WS is returned after hiding |
| **Phase 5**<br>Desktop widgets, fullscreen, flight | `otb-desktop`: blur-backdrop cache, add the missing G2 clips to `WidgetGallery` / `FullscreenTiles`, full release in `WidgetGallery::Hide()`, the `FullscreenTiles` `rotate` fix + a better selection outline, remove the `FullscreenMedia` 500 ms fullscreen repaint, move `MediaFlight` to the GPU (remove the 44 MB CPU mips), remove the `WidgetEditing` modal UAF | Frame-capture verification of all 20 widget kinds + editing + gallery + fullscreen + flight |
| **Phase 6**<br>Settings window and IconStudio | `otb-settings`: strongly typed `SectionId` / `Block`, 13 declarative page modules, merge `FluidSpeedPercent` / `FluidMotionSpeed` into a single `FluidMotionSpeed` slider + the one-time migration (§5.1-2), remove the 6 UAFs, change the `r=4` input to G2 `12` and fix segmented contrast / left-card strokes / the double pass, `IconStudio` off-screen ICO export + 512 px downscale on import + path validation + a G2 list clip<br>**Bring in `otb-shell::Maintenance`** (first consumers: the notification-link and old-version-removal settings rows, plus the `--link-notifications` / `--install-update` / `--remove-classic` command paths): apply §6.1 P0 #2 (no elevated run of a user-writable `.ps1`) and #3 (run only through the handle held during hash verification), delete the uncalled `CanInstallUpdate` | Navigation / search / input / save / preview of all 13 settings pages + PNG / ICO export verification for `IconStudio` |
| **Phase 7**<br>Full QA, curvature audit and optimization pass | 1. Screenshot comparison of every screen at 1× / 2× DPI with the dedicated `otb-qa` binary<br>2. An automatic audit of G2 curvature vs. Circle (zero squircled circles, zero inset gaps)<br>3. Measure Fresh / Used idle CPU, Private WS and frame time with `Measure-Runtime.ps1`, and tune to the targets (<65 MiB / <100 MiB) | Every KPI met, `clippy -D warnings` passes, zero regressions |
| **Phase 8**<br>Release switch-over and retiring the legacy | 1. Fully switch `.github/workflows/signed-candidate.yml`, `windows-build.yml` and `native/packaging/Build-Package.ps1` to Rust artifacts; if the executable is renamed, change `Package.appxmanifest`, `Measure-Runtime.ps1` and the apply scripts at the same time, and split packaging into ARM64 and x64 dual-architecture packages<br>2. Create an archive tag, then delete `native/` (C++), the legacy `src/` (C#) and the root legacy scripts<br>3. Update `README.md` / `README-ko.md` / `docs/` / `AGENTS.md` / `native/AGENTS.md` | The release-package (ARM64/x64) build, install, recovery and update pipeline is verified |

---

### 9.1 Behaviour deliberately changed from C++

Kept in one place so these are not mistaken for parity gaps when the C++ build is retired.

| Area | C++ | Rust | Why |
| --- | --- | --- | --- |
| Vertical dock auto-hide "in use" area | `Dock::InUse` reuses the horizontal formula (status top −12 to +56) | the start-to-status column ±12 (`auto_hide::near`) | with the C++ formula a vertical dock hides 900 ms after use even with the pointer over its apps (bug) |
| Side dock position along the height (not replacing) | the monitor's height (the work area corrects x only) | the work area's height and top (`DockSurfaces::boxes`) | a shown bottom taskbar would cover the status column and its clicks |
| Side dock + replace mode + `DockReplaceLiveTray` | (no such key; new in Rust) | ignored: Windows auto-hide stays, the tray is reached through Reveal | with auto-hide off the transparent bottom taskbar keeps an empty band under windows |
| Side dock + replace mode + user auto-hide off | reserves a side band | no side reservation | limit: the transparent bottom taskbar keeps its bottom band (from the user's setting); side replace mode assumes Windows auto-hide is on |
| Dock plate in dark mode | a dark app makes the dock dark glass (30 % dark tint) | the pale frosted glass stays the default in dark mode; a dark dock only through `SeparateDockTheme` + `DockTheme` (2, or 0 following a dark Windows) | user request (2026-12-11): keep the pale dock of the original screenshots in dark mode |
| Window preview thumbnail corners | a square thumbnail over the well | the thumbnail sits 3 DIPs inside the well, so its square stays within the radius-8 curve (a DWM layer cannot be clipped) | rounding it with Windows.Graphics.Capture would add a capture session and frame copies per window (VRAM, GPU) |
| Closing the hidden apps panel | a global low-level mouse hook (`WH_MOUSE_LL`) for outside clicks | closes 330 ms after the pointer leaves key and panel, and when the foreground changes | the same result without a standing global hook (cost, stability) |
| Hidden panels | kept their window and surfaces | surfaces and caches go 30 s after hiding (`RELEASE_AFTER`); the outside-press hook rests, panels hand one hook over, and it ends 30 s after the last. Calendar (2x): before 35.8/32.1 MiB (private WS/VRAM), closed with surfaces 49.8/53.6, released 46.1/49.4, panel dropped altogether 46.0/49.4: the release returns all the panel holds; the ~10/17 MiB left is device and font state shared from the first drawing | §4.1 release after a grace period |
| Activity watch | reads the Clock hive every 2 or 6 s at all times | two re-reads only after a notice from its folder (2 s and 6 s on), every second only while a recording runs; the thread exists only while the island shows (4 wakes in a 12 s run: the first read and folder notices) | no standing polling (§5.3) |
| TopBar ink | samples the band itself (nearly clear capsules included) | samples the 2 px strip just below the bar | the bar never mixes in; the capture-exclusion affinity (WDA_EXCLUDEFROMCAPTURE) is not used, as it would also drop the bar from users' screenshots, recordings and screen sharing |
| Starting `.exe` pins | started without a working folder | the program's folder is the working folder (`actions::program_folder`) | apps that rely on it behave as when started from Explorer |
| Pinned tray UIA property watch | property events such as bounds and name | only scalar properties with no heap value (IsOffscreen) | the windows-rs 0.62 `#[implement]` shim frees a VARIANT twice (§6.2 FFI rule) |
| Pinned tray scans | 1 s `PrintWindow` pixel polling while visible | rescans on UIA structure and property events only | no idle polling (§5.3) |

### 9.2 Phase 3 status (2026-12-11)

Ported: docks on all four edges and Dex, replace mode (masks, auto-hide kept with Reveal, lease), dock auto-hide, full-screen hiding per monitor, the hidden apps panel, tooltips, window previews, several monitors (re-placed in place), the dock plate following the theme, ink with transparency effects off, the top bar (pinned tray, top band), the Dynamic Island (Mac and squircle, media card with cover, activities, notices, top band). None of it draws or wakes at rest and none polls (the activity watch re-reads 2 and 6 s after a folder notice and every second only while recording; no standing period).

Left against the done criteria:
- **1x/2x DPI screenshot comparison** of the docks, top bar and island: only 2x captures so far. The 1x pairs (an otb-qa offscreen path or Surface zoom 0.5) and the side-by-side with C++ come together in the Phase 7 audit (each surface's painting is tied to its live window, so an offscreen path has to be laid for each).
- Adaptive ink stage 2 (event sampling with transparency on), dock_look (the user's dock background, picture, blur), dock progress bars and `9+` badge, the top bar's media chip and the NowBar, notification app icons, the previews' FluidArrival, the island's title marquee, pressed look, ShareX folder and OBS/Snipping Tool stop.
- Phase 3 #3's remaining hosts (TouchInput WM_POINTER, TextField IMM32, GlassMenu window host) and #4 (FluidLook, GPU refraction) come with their first users in Phase 4.

On-device checks (need the user's consent; asked for together):
- Side docks (clicks, drag, auto-hide slide), side replace mode, Dex (Start, desktops, task view, finder, legibility).
- Hidden apps panel (opens at 220 ms, closes at 330 ms, wheel, clicks), tooltip placement, window previews (switch on click, close key), two monitors and moving windows.
- Replace mode with the top bar or the island: top 26 px reserved, released after End task or --stop.
- Island: real playback (cover, card keys, seek), no mouse stutter in other apps with the card open, Clock timer and stopwatch, Game Bar recording (Win+Alt+R; after the island's or a chip's stop key **no new recording starts**), real notices shown and opened, squircle style.
- Transparency effects on: the dock plate and ink.
- The calendar (top bar clock, quick settings clock) and quick settings (the dock status key): open, close, Escape, a press outside, slider drags and the wheel, unfolding the group. Toggles that change the system are each **switched and then switched back**: do-not-disturb, the Wi-Fi radio, the Bluetooth radio, mute, keep awake, dark mode (the app setting), one settings switch.
- The notification centre (the dock clock, quick settings' "알림 ›"): unfold and fold a group, show a long one whole, press one to open its app, **swipe a single notification away**. "모두 지우기" removes real Windows notifications for good: only when the user wants it. Without access, the "Windows 알림 연결" key (asks only when pressed).

## 10. Verification Strategy and Done Criteria

1. **Verifying continuous curvature (G2) and circle preservation** (per §6 of `continuous-corner-curvature-plan.md`):
   - **Visual zoom check**: take before / after screenshots of Dock, Island (Mac/Squircle), Start, Quick, Detail, Notice, NowBar, Settings, Widgets, IconStudio and WindowPreview at 1× and 2× DPI, enlarge them 200–400%, and confirm there is no tangent seam between edge and corner and that concentric radii are consistent.
   - **100% circle preservation audit**: verify that every element tagged `Circle` in §1.3 of this document (Dock Start, notification dots / badges, Island satellite and transport buttons, the UI 8.5 round toggle, the calendar today / selected day, the DND button, the analog clock and gauge rings, the settings switch thumb, Glow dot / ring and close button, and so on) is drawn with an `Ellipse` primitive without exception, with **zero** squircled circles.
   - **Clip / stroke / refraction audit**: confirm **zero** 1 px gaps or corner protrusions in the `WindowPreview` DWM thumbnail, `FullscreenTiles` / `WidgetGallery` tiles, `DockOverflow` / `IconStudio` scroll clips, `NoticePanel` / `BudsPopup` images, and the `Material` / `FluidArrival` strokes.
2. **Verifying memory, CPU and animation performance** (following the measurement rules in `AGENTS.md` — no forced GC or working-set trimming):
   - Measure 30-second Fresh / Used (after touring every panel) samples with `tools/Measure-Runtime.ps1 -Native`. Measure under the same conditions as the baseline (§0.1): Fresh has no media, Used has media playing, main + guard combined. Do not compare samples taken under different conditions:
     - Fresh idle Private WS **< 65 MiB** (vs. the old 124–162 MiB)
     - Used Private WS **< 100 MiB** (vs. the old 161–221 MiB)
     - Idle CPU **< 0.05%** (confirms the constant polling is gone)
   - Pass an automatic assertion (`otb-qa`) that, once the grace period after hiding a panel has elapsed, active GPU `Surface`s, timers and `FrameClock` slots are returned to zero.
   - Animation frame time P99 < 4 ms at 120 Hz, and confirm that even in 60 Hz-limited mode Win32 messages are not held up while waiting for pacing (extra input latency under 1 ms).
3. **Verifying safety, security and compatibility**:
   - `cargo test --workspace` and `cargo clippy --all-targets -- -D warnings` pass, and every `unsafe` FFI block documents its invariant with `// SAFETY:`.
   - Confirm a lossless round trip of the existing C++/C# `settings.json`, `pins.json`, `start-pins.json`, `desktop-widgets.json`, `icons.json` and `layout.json` on an `otb-qa` copy of the data (`ONETASKBAR_DATA_FOLDER`).
   - Verify **100% recovery** by `otb-guard-bin` of the taskbar, OSD, toast, AppBar, browser window attributes and the MediaFlight DWM transition when the main app is force-terminated.
   - The `otb-helper` test that blocks spoofing and message injection from unprivileged processes passes.
4. **Done When**:
   - The production binary (`OneTaskBar.exe`) contains 0 lines of test / probe code.
   - Functional, data, and visual parity of the 367 C++ files in `native/src/` and the 392 C# files in `src/` is confirmed, every P0 / P1 item in this plan is resolved, and the Phase 8 cleanup is complete.
