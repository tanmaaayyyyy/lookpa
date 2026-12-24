//! What the tray remembers between runs, in one small JSON file.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULT_PORT: u16 = 8777;
pub const DEFAULT_PLANNER: &str = "claude-cli:sonnet";
pub const DEFAULT_HOTKEY: &str = "ctrl+shift+f8";

/// Planner choices offered in the menu: (menu label, `--provider` spec, empty = the brain's own config).
pub const PLANNERS: [(&str, &str); 5] = [
    ("Claude plan (Sonnet)", DEFAULT_PLANNER),
    ("Claude plan (Haiku)", "claude-cli:haiku"),
    ("ChatGPT plan", "chatgpt"),
    ("From my config file", ""),
    ("Test mode (no AI)", "fake"),
];

/// Hotkeys offered in the menu. None uses Ctrl+Alt (that is AltGr on many
/// layouts), Right Alt, Right Ctrl or Esc.
pub const HOTKEYS: [&str; 3] = ["ctrl+shift+f8", "ctrl+shift+f7", "ctrl+shift+f6"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Works in one chosen app's window and leaves your mouse and keyboard alone.
    #[default]
    Background,
    /// Moves the real mouse and presses real keys (needs your consent).
    Drive,
    /// Shows where to click and what to do on screen; never touches the mouse or keyboard.
    Guide,
}

/// How the user talks to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Listen {
    /// The microphone is open only while the talk key is held.
    #[default]
    PushToTalk,
    /// The microphone stays open; speech becomes text on this PC (needs consent).
    HandsFree,
    /// Voice and screen are streamed to Google's realtime model (paid; needs consent).
    Live,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub listen: Listen,
    /// Program name of the app window Background mode works in (`notepad`).
    pub app: Option<String>,
    /// `--provider` spec; empty = whatever the brain's config says.
    pub planner: String,
    pub hotkey: String,
    pub port: u16,
    /// Let screen recorders see Buddy, for filming. Off unless ticked.
    pub buddy_in_recordings: bool,
    /// Ask which AI account the user has at the next start. Set on the first run.
    pub ask_account: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mode: Mode::Background,
            listen: Listen::PushToTalk,
            app: None,
            // New settings only: measured fastest, one turn per simple task (docs/windows.md).
            planner: DEFAULT_PLANNER.into(),
            hotkey: DEFAULT_HOTKEY.into(),
            port: DEFAULT_PORT,
            buddy_in_recordings: false,
            ask_account: false,
        }
    }
}

/// A planner spec is passed on a command line: letters, digits and `: . _ / -` only,
/// and never a leading `-` (that would be read as another flag).
pub fn valid_planner(spec: &str) -> bool {
    spec.is_empty()
        || (spec.len() <= 80
            && !spec.starts_with('-')
            && spec
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '_' | '/' | '-')))
}

/// A program name for `--private`: no path, no spaces, no flag-looking start.
pub fn valid_app(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

impl Settings {
    /// Whether a running LookPa must be restarted to follow these settings.
    /// Everything but the hotkey is read only when it starts.
    pub fn needs_restart(&self, new: &Settings) -> bool {
        let same_hotkey = Settings {
            hotkey: self.hotkey.clone(),
            ..new.clone()
        };
        *self != same_hotkey
    }

    /// Replace anything unusable with its default, so a hand-edited file cannot
    /// put odd text on a command line.
    pub fn sanitized(mut self) -> Self {
        let d = Settings::default();
        if !valid_planner(&self.planner) {
            self.planner = d.planner;
        }
        if self.app.as_deref().is_some_and(|a| !valid_app(a)) {
            self.app = None;
        }
        if self.port < 1024 {
            self.port = d.port;
        }
        if crate::hotkey::parse(&self.hotkey).is_err() {
            self.hotkey = d.hotkey;
        }
        self
    }
}

/// The tray's home: `LOOKPA_HOME`, else `%LOCALAPPDATA%\LookPa` (the same
/// place the Drive consent marker lives).
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("LOOKPA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("LookPa")))
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".lookpa")))
}

pub fn settings_path(home: &Path) -> PathBuf {
    home.join("tray.json")
}

/// Load the settings. A missing file is the defaults; a file that does not
/// parse is the defaults too, with the reason returned so the tray can say so.
pub fn load(path: &Path) -> (Settings, Option<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Settings>(&text) {
            Ok(s) => (s.sanitized(), None),
            Err(e) => (
                Settings::default(),
                Some(format!("{} is not valid ({e}); using defaults", path.display())),
            ),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(e) => (
            Settings::default(),
            Some(format!("could not read {}: {e}", path.display())),
        ),
    }
}

/// Write the settings through a temporary file, so a crash never leaves half a file.
pub fn save(path: &Path, settings: &Settings) -> Result<(), String> {
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("could not write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("could not save {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_mode_needs_a_restart_but_a_new_hotkey_does_not() {
        let old = Settings::default();
        assert!(!old.needs_restart(&old.clone()));
        let drive = Settings {
            mode: Mode::Drive,
            ..old.clone()
        };
        assert!(old.needs_restart(&drive));
        let key = Settings {
            hotkey: "ctrl+alt+f9".into(),
            ..old.clone()
        };
        assert!(!old.needs_restart(&key));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lookpa-tray-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_missing_file_is_the_defaults() {
        let (s, note) = load(&scratch("missing").join("tray.json"));
        assert_eq!(s, Settings::default());
        assert!(note.is_none());
    }

    #[test]
    fn settings_survive_a_save_and_load() {
        let dir = scratch("roundtrip");
        let path = settings_path(&dir);
        let s = Settings {
            mode: Mode::Drive,
            listen: Listen::HandsFree,
            app: Some("notepad".into()),
            planner: "claude-cli:sonnet".into(),
            hotkey: "ctrl+shift+f7".into(),
            port: 8801,
            buddy_in_recordings: true,
            ask_account: true,
        };
        save(&path, &s).unwrap();
        assert_eq!(load(&path), (s, None));
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_file_gives_defaults_and_says_why() {
        let dir = scratch("broken");
        std::fs::create_dir_all(&dir).unwrap();
        let path = settings_path(&dir);
        std::fs::write(&path, "{ not json").unwrap();
        let (s, note) = load(&path);
        assert_eq!(s, Settings::default());
        assert!(note.unwrap().contains("not valid"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_fields_take_their_defaults() {
        let s: Settings = serde_json::from_str(r#"{"mode":"drive"}"#).unwrap();
        assert_eq!(s.mode, Mode::Drive);
        assert_eq!(s.port, DEFAULT_PORT);
        assert_eq!(s.listen, Listen::PushToTalk, "no open microphone unless chosen");
        assert_eq!(s.hotkey, DEFAULT_HOTKEY);
        assert!(!s.buddy_in_recordings, "off unless chosen");
        assert!(!s.ask_account, "an existing choice of account is kept");
    }

    #[test]
    fn guide_is_a_saved_mode() {
        let s: Settings = serde_json::from_str(r#"{"mode":"guide"}"#).unwrap();
        assert_eq!(s.mode, Mode::Guide);
        assert_eq!(serde_json::to_string(&Mode::Guide).unwrap(), "\"guide\"");
    }

    #[test]
    fn odd_values_from_a_hand_edit_are_replaced() {
        let s = Settings {
            planner: "--decider evil".into(),
            app: Some("..\\evil.exe".into()),
            hotkey: "esc".into(),
            port: 80,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn every_menu_choice_is_itself_valid() {
        for (_, spec) in PLANNERS {
            assert!(valid_planner(spec), "{spec}");
        }
        for key in HOTKEYS {
            assert!(crate::hotkey::parse(key).is_ok(), "{key}");
        }
        assert!(valid_planner("claude-cli:sonnet") && !valid_planner("-x") && !valid_planner("a b"));
        assert!(valid_app("notepad") && valid_app("lookpa-fixture") && !valid_app("a b") && !valid_app(""));
    }
}
