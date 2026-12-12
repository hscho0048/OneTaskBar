//! Shared activity item types, ordering (`ActivityKind`), and time formatting
//! (`native/src/activity/Activities.h`, `Activities.cpp`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActivityKind {
    Recording = 0,
    Timer = 1,
    Stopwatch = 2,
    Call = 3,
    Phone = 4,
    Claude = 5,
    Transfer = 6,
    Steam = 7,
    Privacy = 8,
    Focus = 9,
    Charging = 10,
    Buds = 11,
    Quiet = 12,
}

impl ActivityKind {
    pub fn is_live_source(self) -> bool {
        self >= Self::Call
    }

    pub fn can_keep(self) -> bool {
        matches!(self, Self::Charging | Self::Buds)
    }

    pub fn accent_color_rgb(self) -> u32 {
        match self {
            Self::Recording => 0xE53935,
            Self::Timer => 0xFF9F0A,
            Self::Stopwatch => 0x30D158,
            Self::Call => 0x5865F2,
            Self::Phone => 0x34C759,
            Self::Claude => 0xD97757,
            Self::Transfer => 0x0A84FF,
            Self::Steam => 0x66C0F4,
            Self::Privacy => 0xFF9F0A,
            Self::Focus => 0x5E5CE6,
            Self::Charging => 0x30D158,
            Self::Buds => 0x64D2FF,
            Self::Quiet => 0x5E5CE6,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActivityItem {
    pub kind: ActivityKind,
    pub running: bool,
    pub seconds: f64,
    pub total: f64,
    pub file: String,
    pub title: String,
    pub detail: String,
    pub progress: f64,
    pub key: String,
    pub icon: String,
    pub symbol: String,
}

impl Default for ActivityItem {
    fn default() -> Self {
        Self {
            kind: ActivityKind::Timer,
            running: true,
            seconds: 0.0,
            total: 0.0,
            file: String::new(),
            title: String::new(),
            detail: String::new(),
            progress: -1.0,
            key: String::new(),
            icon: String::new(),
            symbol: String::new(),
        }
    }
}

/// Formats seconds matching `Activities.h:56`: `"4:59"`, `"1:02:03"`, or `"00:22.5"` with `tenths = true`.
pub fn format_activity_clock(seconds: f64, count_up_ceil: bool, tenths: bool) -> String {
    let clamped = seconds.max(0.0);
    if tenths {
        let total_tenths = (clamped * 10.0).floor() as u64;
        let t = total_tenths % 10;
        let secs = total_tenths / 10;
        let hrs = secs / 3600;
        let mins = (secs % 3600) / 60;
        let rem_s = secs % 60;
        if hrs > 0 {
            format!("{hrs}:{mins:02}:{rem_s:02}.{t}")
        } else {
            format!("{mins:02}:{rem_s:02}.{t}")
        }
    } else {
        let whole = if count_up_ceil {
            clamped.ceil() as u64
        } else {
            clamped.floor() as u64
        };
        let hrs = whole / 3600;
        let mins = (whole % 3600) / 60;
        let rem_s = whole % 60;
        if hrs > 0 {
            format!("{hrs}:{mins:02}:{rem_s:02}")
        } else {
            format!("{mins}:{rem_s:02}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_clock_strings_matching_activities_contract() {
        assert_eq!(format_activity_clock(299.0, false, false), "4:59");
        assert_eq!(format_activity_clock(3723.0, false, false), "1:02:03");
        assert_eq!(format_activity_clock(22.58, false, true), "00:22.5");
    }
}
