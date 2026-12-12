//! Shared UI controls: `Text`, `TextField`, `GlassMenu`, `BatteryPill`, `PillSlider`, `ScrollView`, `Marquee`, `TouchInput`, `OutsideClick`.

pub mod battery_pill;
pub mod glass_menu;
pub mod glass_menu_host;
pub mod marquee;
pub mod outside_click;
pub mod outside_click_hook;
pub mod outside_press;
pub mod pill_slider;
pub mod scroll_view;
pub mod text;
pub mod text_field;
pub mod text_field_host;
pub mod touch_bridge;
pub mod touch_input;

pub use battery_pill::{
    BatteryCharge, BatteryPillLayout, DEFAULT_CHARGE_END_PHASE, PillOptions, charge_at,
    compute_battery_pill_layout, draw_battery_pill, system_battery_level,
};
pub use glass_menu::{
    GlassMenuItem, GlassMenuLayout, MENU_GLASS95_RADIUS, MENU_PADDING, MENU_ROW_HEIGHT,
    draw_glass_menu, measure_glass_menu,
};
pub use glass_menu_host::{GlassMenuHost, MenuSession};
pub use marquee::{Marquee, MarqueeEnvironment};
pub use outside_click::{OutsideClickManager, OutsideClickToken};
pub use outside_click_hook::OutsideClickHook;
pub use outside_press::OutsidePress;
pub use pill_slider::{
    PillSliderFill, PillSliderLayout, compute_classic_slider_layout, compute_glass_slider_layout,
    draw_classic_slider, draw_glass_slider,
};
pub use scroll_view::{ScrollPointerKind, ScrollView};
pub use text::{
    DEFAULT_TEXT_FORMAT_CAP, FontKind, TextAlign, TextFormatCache, draw_text, measure_text_width,
    quantize_half_pt, quantized_pt,
};
pub use text_field::TextField;
pub use touch_bridge::{WindowMessage, handle_window_message, sample_from_message};
pub use touch_input::{
    CONTEXT_HOLD_MS, EmittedMouseEvent, HOLD_MS, PointerEventKind, PointerSample, TouchInput,
    TouchScroll, WHEEL_DELTA,
};
