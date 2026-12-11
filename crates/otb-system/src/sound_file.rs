//! Settings-driven sound cue validation and playback (`native/src/system/SoundFile.cpp`).

use std::path::Path;

use otb_core::Settings;

pub trait SoundPlayer {
    fn play(&self, path: &Path, channel_alias: &str) -> bool;
}

/// Windows' own player for a wave file, without waiting (`PlaySound`); a newer sound replaces the one playing.
// ponytail: wave files only (C++ plays other formats through MCI); an MP3 choice stays silent.
pub struct WaveSoundPlayer;

impl SoundPlayer for WaveSoundPlayer {
    fn play(&self, path: &Path, _channel_alias: &str) -> bool {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
        let wide = windows::core::HSTRING::from(path.as_os_str());
        // SAFETY: the path string outlives the call; SND_ASYNC copies what it needs.
        unsafe { PlaySoundW(&wide, None, SND_FILENAME | SND_ASYNC | SND_NODEFAULT) }.as_bool()
    }
}

/// Validates user sound file paths safely before invoking playback (`SoundFile.cpp:18`).
pub fn is_valid_sound_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    !raw.is_empty() && !raw.contains('"') && path.is_file()
}

/// Plays the sound associated with a `[enabled]` boolean and `[file_key]` string (`SoundFile.cpp:26-33`).
pub fn play_chosen_sound(
    enabled: bool,
    file_path: Option<&Path>,
    channel_key: &str,
    player: &dyn SoundPlayer,
) -> bool {
    if !enabled {
        return false;
    }
    let Some(path) = file_path else {
        return false;
    };
    if !is_valid_sound_path(path) {
        return false;
    }
    let alias = format!("otb_{channel_key}");
    player.play(path, &alias)
}

/// Convenience helper for dynamic setting keys preserved in [`Settings`].
pub fn play_setting_sound(
    settings: &Settings,
    enabled_key: &str,
    file_key: &str,
    player: &dyn SoundPlayer,
) -> bool {
    let enabled = match enabled_key {
        "ChargeSoundEnabled" => settings.charge_sound_enabled,
        other => settings
            .extra
            .get(other)
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    };
    let file_owned = match file_key {
        "ChargeSoundFile" => settings.charge_sound_file.as_deref(),
        other => settings.extra.get(other).and_then(|v| v.as_str()),
    };
    play_chosen_sound(enabled, file_owned.map(Path::new), file_key, player)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::json;

    use super::*;

    #[derive(Default)]
    struct FakeSoundPlayer {
        played: RefCell<Vec<(String, String)>>,
    }

    impl SoundPlayer for FakeSoundPlayer {
        fn play(&self, path: &Path, alias: &str) -> bool {
            self.played
                .borrow_mut()
                .push((path.to_string_lossy().into_owned(), alias.to_owned()));
            true
        }
    }

    #[test]
    fn plays_only_when_enabled_and_path_is_valid_existing_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav = dir.path().join("chime.wav");
        std::fs::write(&wav, b"RIFF").expect("write cue");

        let settings: Settings = serde_json::from_value(json!({
            "ChargeSoundEnabled": true,
            "ChargeSoundFile": wav.to_string_lossy(),
            "BadFile": "\"injected\"",
        }))
        .expect("settings");
        let player = FakeSoundPlayer::default();

        assert!(play_setting_sound(
            &settings,
            "ChargeSoundEnabled",
            "ChargeSoundFile",
            &player
        ));
        assert_eq!(player.played.borrow().len(), 1);

        assert!(!play_setting_sound(&settings, "Disabled", "ChargeSoundFile", &player));
        assert!(!play_setting_sound(&settings, "ChargeSoundEnabled", "BadFile", &player));
    }
}
