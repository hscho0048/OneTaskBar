//! Discord call state classification and mute/deafen/leave actions
//! (`native/src/custom/LiveSources.cpp:534-540, 1300-1450`).

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscordCallStatus {
    pub muted: bool,
    pub deafened: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordAction {
    ToggleMute,
    ToggleDeafen,
    LeaveCall,
}

/// Evaluates Discord UI Automation control state/label in Korean or English to infer mute/deafen state.
pub fn parse_discord_toggle_state(label: &str, toggle_on: Option<bool>) -> Option<bool> {
    if let Some(v) = toggle_on {
        return Some(v);
    }
    let lower = label.to_lowercase();
    if lower.contains("unmute")
        || lower.contains("undeafen")
        || lower.contains("음소거 해제")
        || lower.contains("헤드셋 음소거 해제")
    {
        return Some(true);
    }
    if lower.contains("mute")
        || lower.contains("deafen")
        || lower.contains("마이크 음소거")
        || lower.contains("헤드셋 음소거")
    {
        return Some(false);
    }
    None
}
