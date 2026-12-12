//! Windows taskbar button badge / alert detector (`native/src/custom/LiveSources.cpp:538-590`).

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskbarButtonInfo {
    pub automation_id: String,
    pub name: String,
    pub help_text: String,
    pub item_status: String,
}

/// Returns `(app_id, has_alert)` for `Appid: <id>` taskbar buttons carrying unread/notification markers
/// (`LiveSources.cpp:572-587`).
pub fn detect_taskbar_alert(button: &TaskbarButtonInfo) -> Option<(String, bool)> {
    let app_id = button.automation_id.strip_prefix("Appid:")?.trim().to_owned();
    if app_id.is_empty() {
        return None;
    }
    let combined = format!("{} {} {}", button.help_text, button.item_status, button.name).to_lowercase();
    let has_alert = !button.item_status.trim().is_empty()
        || combined.contains("unread")
        || combined.contains("읽지")
        || combined.contains("mention")
        || combined.contains("알림")
        || combined.contains("메시지")
        || combined.contains("notification")
        || combined.contains("new message");
    Some((app_id, has_alert))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_korean_and_english_taskbar_badges() {
        let btn = TaskbarButtonInfo {
            automation_id: "Appid: com.squirrel.Discord.Discord".into(),
            name: "Discord".into(),
            help_text: "읽지 않은 메시지 3개".into(),
            item_status: String::new(),
        };
        assert_eq!(
            detect_taskbar_alert(&btn),
            Some(("com.squirrel.Discord.Discord".to_owned(), true))
        );
    }
}
