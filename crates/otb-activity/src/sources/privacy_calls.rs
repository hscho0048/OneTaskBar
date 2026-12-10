//! Microphone, webcam, Discord call, and Phone Link activity classification
//! (`native/src/custom/LiveSources.cpp:189-245, 769-815, 1036-1065`).

use crate::recordings::{ActivityItem, ActivityKind, format_activity_clock};

#[derive(Debug, Clone, PartialEq)]
pub struct CaptureUse {
    pub app: String,
    pub elapsed_seconds: f64,
}

pub fn executable_leaf(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

pub fn friendly_app_name(app: &str) -> String {
    let base = if app.contains('\\') || app.contains('/') {
        let leaf = executable_leaf(app);
        leaf.rsplit_once('.').map_or(leaf, |(stem, _)| stem)
    } else {
        app.split('_').next().unwrap_or(app)
    };
    match base.to_ascii_lowercase().as_str() {
        "discord" => otb_i18n::t("디스코드"),
        "kakaotalk" => otb_i18n::t("카카오톡"),
        "whale" => otb_i18n::t("웨일"),
        "chrome" => otb_i18n::t("크롬"),
        "msedge" => otb_i18n::t("엣지"),
        "zoom" => "Zoom".to_owned(),
        "ms-teams" | "msteams" => "Teams".to_owned(),
        _ => base.to_owned(),
    }
}

/// Converts active mic & camera users into `Call`, `Phone`, and `Privacy` cards without double-counting
/// Discord or Phone Link in Privacy (`LiveSources.cpp:787-815, 1036-1065`).
pub fn build_privacy_and_call_items(mics: &[CaptureUse], cams: &[CaptureUse]) -> Vec<ActivityItem> {
    let mut items = Vec::new();
    let mut discord_call = false;

    for use_entry in mics {
        if executable_leaf(&use_entry.app).eq_ignore_ascii_case("discord.exe") {
            items.push(ActivityItem {
                kind: ActivityKind::Call,
                seconds: use_entry.elapsed_seconds.max(0.0),
                title: otb_i18n::t("디스코드 통화 중"),
                detail: format_activity_clock(use_entry.elapsed_seconds, false, false),
                icon: use_entry.app.clone(),
                key: format!("discord|{}", use_entry.app),
                ..ActivityItem::default()
            });
            discord_call = true;
            break;
        }
    }

    for use_entry in mics {
        if executable_leaf(&use_entry.app).eq_ignore_ascii_case("phoneexperiencehost.exe") {
            items.push(ActivityItem {
                kind: ActivityKind::Phone,
                seconds: use_entry.elapsed_seconds.max(0.0),
                title: otb_i18n::t("전화 통화 중"),
                detail: format_activity_clock(use_entry.elapsed_seconds, false, false),
                icon: use_entry.app.clone(),
                key: format!("phone|{}", use_entry.app),
                ..ActivityItem::default()
            });
            break;
        }
    }

    let mut apps = Vec::new();
    let mut mic_on = false;
    let mut cam_on = false;
    let mut first_path = String::new();

    for use_entry in mics {
        let leaf = executable_leaf(&use_entry.app).to_ascii_lowercase();
        if (discord_call && leaf == "discord.exe") || leaf == "phoneexperiencehost.exe" {
            continue;
        }
        if first_path.is_empty() && use_entry.app.contains('\\') {
            first_path = use_entry.app.clone();
        }
        mic_on = true;
        let name = friendly_app_name(&use_entry.app);
        if !apps.contains(&name) {
            apps.push(name);
        }
    }

    for use_entry in cams {
        if first_path.is_empty() && use_entry.app.contains('\\') {
            first_path = use_entry.app.clone();
        }
        cam_on = true;
        let name = friendly_app_name(&use_entry.app);
        if !apps.contains(&name) {
            apps.push(name);
        }
    }

    if mic_on || cam_on {
        let title = match (mic_on, cam_on) {
            (true, true) => otb_i18n::t("마이크·카메라 사용 중"),
            (true, false) => otb_i18n::t("마이크 사용 중"),
            (false, true) => otb_i18n::t("카메라 사용 중"),
            _ => String::new(),
        };
        let detail = apps.join(", ");
        items.push(ActivityItem {
            kind: ActivityKind::Privacy,
            key: format!("{title}|{detail}"),
            title,
            detail,
            icon: first_path,
            ..ActivityItem::default()
        });
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_discord_call_from_other_mic_privacy_entries() {
        let mics = vec![
            CaptureUse {
                app: r"C:\Apps\Discord\Discord.exe".into(),
                elapsed_seconds: 12.0,
            },
            CaptureUse {
                app: r"C:\Apps\Zoom\Zoom.exe".into(),
                elapsed_seconds: 5.0,
            },
        ];
        let items = build_privacy_and_call_items(&mics, &[]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, ActivityKind::Call);
        assert_eq!(items[1].kind, ActivityKind::Privacy);
        assert_eq!(items[1].detail, "Zoom");
    }
}
