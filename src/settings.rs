//! settings.json: next to the program if there is one (or that is where it was before), else in the user's own settings folder.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const APP: &str = "Vrompt";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    /// Starts and stops recording the screen.
    pub key: String,
    /// Starts and stops recording only the window in front.
    pub window_key: String,
    pub pause_key: String,
    /// A star and a still in the text.
    pub mark_key: String,
    /// Freezes the picture so you can draw on it.
    pub draw_key: String,
    pub folder: PathBuf,
    pub computer_sound: bool,
    pub only_window: bool,
    /// Smaller HEVC files (on by default; falls back to H.264 if hardware HEVC is unavailable).
    pub smaller: bool,
    pub fps: u32,
    /// Start at login / with Windows. `None` enables it automatically on first launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at_login: Option<bool>,
    /// Selected microphone device ID/UID; `None` uses the system default microphone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<String>,
    /// Custom vocabulary words and names for speech recognition.
    pub words: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let key = |k: &str| if cfg!(target_os = "macos") { format!("Ctrl+Cmd+{k}") } else { format!("Ctrl+Alt+{k}") };
        Settings {
            key: key("V"),
            window_key: key("W"),
            pause_key: key("P"),
            mark_key: key("S"),
            draw_key: key("D"),
            folder: videos().join("Recordings"),
            computer_sound: true,
            only_window: false,
            smaller: true,
            fps: 60,
            start_at_login: None,
            microphone: None,
            words: Vec::new(),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

#[cfg(windows)]
fn videos() -> PathBuf {
    use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    let found = unsafe { SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None) };
    found.ok().and_then(|p| unsafe { p.to_string() }.ok()).map(PathBuf::from).unwrap_or_else(|| home().join("Videos"))
}
#[cfg(not(windows))]
fn videos() -> PathBuf {
    home().join("Movies")
}

/// The program's own folder.
pub fn here() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// The OS standard per-user application data folder for Vrompt.
pub fn standard_data() -> PathBuf {
    let d = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(home)
    } else if cfg!(target_os = "macos") {
        home().join("Library/Application Support")
    } else {
        home().join(".local/share")
    };
    d.join("vrompt")
}

/// Settings and log folder (portable next to the executable if `settings.json` was placed there).
pub fn data() -> PathBuf {
    if here().join("settings.json").exists() {
        return here();
    }
    standard_data()
}

/// Holds `engine` and `models`. Prefers an explicit `VROMPT_HOME`, then any location that already has the engine,
/// and finally the standard per-user data directory so bundled apps and CLI runs share one installation.
pub fn speech_home() -> PathBuf {
    if let Some(p) = std::env::var_os("VROMPT_HOME") {
        return p.into();
    }
    let has_engine = |p: &Path| p.join("engine").join(crate::engine::Engine::library()).exists();
    let mut candidates = vec![here()];
    if let Some(parent) = here().parent() {
        candidates.push(parent.to_path_buf());
    }
    candidates.push(standard_data());
    candidates.push(data());
    candidates.into_iter().find(|p| has_engine(p)).unwrap_or_else(standard_data)
}

impl Settings {
    pub fn file() -> PathBuf {
        data().join("settings.json")
    }
    pub fn load() -> Self {
        let Ok(s) = std::fs::read_to_string(Self::file()) else { return Self::default() };
        serde_json::from_str(s.trim_start_matches('\u{feff}')).unwrap_or_else(|e| {
            log(&format!("settings.json: {e}"));
            Self::default()
        })
    }
    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(data())?;
        // Never half a file: written beside it, then put in its place.
        let new = data().join("settings.json.new");
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(new, Self::file())
    }
}

/// One name a line; no empty ones and none twice.
pub fn words_from(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.lines().map(str::trim).filter(|w| !w.is_empty()) {
        if !out.iter().any(|x| x == w) {
            out.push(w.into());
        }
    }
    out
}

/// Times and errors only, never what was said.
pub fn log(s: &str) {
    use std::io::Write;
    let file = data().join("vrompt.log");
    let _ = std::fs::create_dir_all(data());
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > 500_000) {
        let _ = std::fs::rename(&file, file.with_extension("old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = f.write_all(format!("{} [{}] {}\n", crate::os::now(), std::process::id(), s.replace('\n', " | ")).as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_the_window() {
        assert_eq!(words_from("Abyssal\r\n\r\n  Vrompt \nAbyssal"), ["Abyssal", "Vrompt"]);
    }

    #[test]
    fn the_old_settings_file_still_works() {
        let s: Settings = serde_json::from_str(r#"{ "Key": "Ctrl+Alt+V", "Folder": "D:\\Recordings", "ComputerSound": false, "Words": ["Abyssal"] }"#).unwrap();
        assert_eq!(s.folder, PathBuf::from("D:\\Recordings"));
        assert!(!s.computer_sound);
        assert_eq!(s.words, ["Abyssal"]);
        assert_eq!((s.fps, s.smaller, s.only_window, s.pause_key), (60, true, false, Settings::default().pause_key));
    }
}
