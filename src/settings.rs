//! The app's own options, kept in `settings.json`, and starting with Windows.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::cache::data_dir;
use crate::stream::Quality;
use crate::stream::encoder::Choice;

/// The flag the Windows startup entry passes, so a start with Windows can stay in the tray.
pub const AUTOSTART_FLAG: &str = "--autostart";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Closing the window hides it to the notification area; the tray menu quits.
    pub close_to_tray: bool,
    /// When Windows starts Chigocord, stay in the notification area instead of opening a window.
    pub start_minimized: bool,
    /// The member list at the right of server channels and groups.
    pub show_members: bool,
    /// Which H.264 encoder screen sharing uses.
    pub stream_encoder: Choice,
    /// The quality last picked for screen sharing.
    pub stream_quality: Quality,
    /// The microphone for calls (a cpal device id); `None` follows Windows' default.
    pub input_device: Option<String>,
    /// The speakers for calls; `None` follows Windows' default.
    pub output_device: Option<String>,
    /// The microphone sends above this level, in dBFS.
    pub input_sensitivity: f32,
    /// Steady background noise (fans, air conditioning, hum) is taken out of the microphone.
    pub noise_suppression: bool,
    /// The microphone's loudness is evened out (automatic gain control).
    pub auto_gain: bool,
    /// How loud each person plays in calls, by user id (1.0 when missing).
    pub user_volumes: BTreeMap<u64, f32>,
    /// People muted in calls (heard by no one else's choice but this account's).
    pub muted_users: BTreeSet<u64>,
    /// New versions are downloaded from GitHub and installed for the next start.
    pub check_updates: bool,
    /// The interface's zoom (1.0 = 100%), one of `ui::zoom::LEVELS`.
    pub zoom: f32,
    /// The interface's language; none follows Windows.
    pub language: Option<crate::i18n::Language>,
    /// The GIF site the picker searches, by name.
    pub gif_provider: String,
    /// Image boards added in the settings, after the built-in sites.
    pub gif_providers: Vec<crate::gifs::Provider>,
    /// The version last opened: a newer one shows what changed since.
    pub last_version: Option<String>,
    /// A ringtone plays while someone calls, and a ring back while calling someone.
    pub call_sound: bool,
    /// While the window is not in front, an incoming call shows in a corner of the screen.
    pub call_window: bool,
    /// How loud the ringtone plays (0..1).
    pub call_volume: f32,
    /// A sound when someone comes into or leaves the account's call, and when it hangs up.
    pub join_sounds: bool,
    /// How loud those play (0..1).
    pub join_volume: f32,
    /// Soundboard sounds others play in a call are heard.
    pub soundboard_sounds: bool,
    /// How loud soundboard sounds play (0..1).
    pub soundboard_volume: f32,
    /// Emoji reactions others send in a call float over their tiles.
    pub voice_reactions: bool,
    /// The overlay over games: the call and new messages in a see-through window.
    pub overlay: bool,
    /// The key that opens the overlay's chat from a game.
    pub overlay_key: crate::overlay::Hotkey,
    pub overlay_corner: crate::overlay::Corner,
    /// Shown only over programs that fill the screen (games, videos), not ordinary windows.
    pub overlay_full_screen_only: bool,
    /// Who is in the call.
    pub overlay_voice: bool,
    /// Only the people talking.
    pub overlay_voice_talking_only: bool,
    /// New messages for a few seconds.
    pub overlay_messages: bool,
    /// How opaque its cards are (0..1).
    pub overlay_opacity: f32,
    /// What is watched in a call goes on in a small window while Chigocord is not in front.
    pub mini_player: bool,
    pub mini_player_size: crate::ui::mini::Size,
    /// How far in from the screen's bottom-right corner that window is, in points.
    pub mini_player_offset: [f32; 2],
    /// Games and programs others never see, by application id, with their names.
    pub hidden_activities: BTreeMap<u64, String>,
}

impl Settings {
    pub fn audio(&self) -> crate::audio::Prefs {
        crate::audio::Prefs {
            input: self.input_device.clone(),
            output: self.output_device.clone(),
            sensitivity: self.input_sensitivity,
            noise_suppression: self.noise_suppression,
            auto_gain: self.auto_gain,
            // A muted person plays at no volume; their volume comes back on unmuting.
            volumes: self
                .user_volumes
                .iter()
                .map(|(user, volume)| (*user, *volume))
                .chain(self.muted_users.iter().map(|user| (*user, 0.0)))
                .collect(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            language: None,
            start_minimized: true,
            show_members: true,
            stream_encoder: Choice::Automatic,
            stream_quality: Quality::P720,
            input_device: None,
            output_device: None,
            input_sensitivity: crate::audio::DEFAULT_SENSITIVITY,
            noise_suppression: true,
            auto_gain: true,
            user_volumes: BTreeMap::new(),
            muted_users: BTreeSet::new(),
            check_updates: true,
            zoom: 1.0,
            gif_provider: "KLIPY".to_owned(),
            gif_providers: Vec::new(),
            call_sound: true,
            call_window: true,
            call_volume: 0.6,
            join_sounds: true,
            join_volume: 0.7,
            soundboard_sounds: true,
            soundboard_volume: 0.8,
            voice_reactions: true,
            overlay: false,
            overlay_key: crate::overlay::Hotkey::default(),
            overlay_corner: crate::overlay::Corner::TopLeft,
            overlay_full_screen_only: true,
            overlay_voice: true,
            overlay_voice_talking_only: false,
            overlay_messages: true,
            overlay_opacity: 0.8,
            mini_player: true,
            mini_player_size: crate::ui::mini::Size::Medium,
            mini_player_offset: [16.0, 16.0],
            hidden_activities: BTreeMap::new(),
            last_version: None,
        }
    }
}

fn file() -> std::path::PathBuf {
    data_dir().join("settings.json")
}

/// Whether `settings.json` is there (a first start has none).
pub fn exists() -> bool {
    file().exists()
}

pub fn load() -> Settings {
    std::fs::read(file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save(settings: &Settings) {
    if let Ok(json) = serde_json::to_vec_pretty(settings) {
        let _ = std::fs::write(file(), json);
    }
}

/// The per-user "Run" entry Windows reads at sign-in.
pub mod autostart {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE};

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Chigocord";

    fn command() -> std::io::Result<String> {
        let exe = std::env::current_exe()?;
        Ok(format!("\"{}\" {}", exe.display(), crate::settings::AUTOSTART_FLAG))
    }

    /// On only if the entry starts this very executable (a moved or renamed copy doesn't count).
    pub fn enabled() -> bool {
        let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_QUERY_VALUE) else { return false };
        let value: Result<String, _> = key.get_value(NAME);
        matches!((value, command()), (Ok(value), Ok(command)) if value.eq_ignore_ascii_case(&command))
    }

    pub fn set(on: bool) -> std::io::Result<()> {
        let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_SET_VALUE)?;
        if on {
            key.set_value(NAME, &command()?)
        } else {
            match key.delete_value(NAME) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::settings::Settings;

    #[test]
    fn missing_fields_take_their_defaults() {
        let settings: Settings = serde_json::from_str(r#"{"close_to_tray": false}"#).unwrap();
        assert!(!settings.close_to_tray);
        assert!(settings.start_minimized);
        assert!(settings.show_members);
    }
}
