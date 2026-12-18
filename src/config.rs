//! App settings in `%APPDATA%\Spectrum\spectrum.cfg` (plain `key = value` lines), the log file, and
//! the start-with-Windows entry.
//!
//! Only settings the headset does not keep itself live here: the logo colour (the headset reverts to white
//! when frames stop) and the wheel press actions. Brightness and auto shut-off are stored on the headset;
//! mic volume is stored by Windows.

use crate::wheel::{Actions, parse_action};
use std::{io::Write, path::PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Send the logo colour below (otherwise the headset shows its own default, white).
    pub custom_color: bool,
    pub color: (u8, u8, u8),
    /// Hold the headset in software mode so wheel presses arrive, and run the actions.
    pub wheel_enabled: bool,
    pub actions: Actions,
    /// Play Spectrum's own mute / unmute tones (the headset is silent while in software mode).
    pub mute_tones: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            custom_color: false,
            color: (255, 255, 255),
            wheel_enabled: true,
            actions: Actions::default(),
            mute_tones: true,
        }
    }
}

/// `%APPDATA%\Spectrum`, or `SPECTRUM_CONFIG_DIR` if set (for testing).
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SPECTRUM_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Spectrum")
}

pub fn path() -> PathBuf {
    dir().join("spectrum.cfg")
}

fn parse_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some(((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

impl Settings {
    /// Load the settings; missing file or bad lines fall back to defaults (bad lines are logged).
    pub fn load() -> Settings {
        let mut s = Settings::default();
        let Ok(text) = std::fs::read_to_string(path()) else { return s };
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                log(&format!("spectrum.cfg line {}: expected 'key = value'", i + 1));
                continue;
            };
            let ok = match k.trim().to_lowercase().as_str() {
                "custom_color" => parse_bool(v).map(|b| s.custom_color = b).is_some(),
                "color" => parse_color(v).map(|c| s.color = c).is_some(),
                "wheel" => parse_bool(v).map(|b| s.wheel_enabled = b).is_some(),
                "short" => parse_action(v).map(|a| s.actions.short = a).is_ok(),
                "long" => parse_action(v).map(|a| s.actions.long = a).is_ok(),
                "double" => parse_action(v).map(|a| s.actions.double = a).is_ok(),
                "mute_tones" => parse_bool(v).map(|b| s.mute_tones = b).is_some(),
                _ => false,
            };
            if !ok {
                log(&format!("spectrum.cfg line {}: ignored '{line}'", i + 1));
            }
        }
        s
    }

    pub fn save(&self) -> Result<(), String> {
        let onoff = |b: bool| if b { "on" } else { "off" };
        let (r, g, b) = self.color;
        let text = format!(
            "# Spectrum settings (written by the app; edit while it is closed).\n\
             # Logo colour: custom_color = on|off, color = #rrggbb\n\
             custom_color = {}\n\
             color = #{r:02x}{g:02x}{b:02x}\n\
             # Wheel press actions: wheel = on|off; short/long/double = none | mute-master | play-pause |\n\
             #   next-track | prev-track | hotkey <keys joined by +> | launch <command line>\n\
             wheel = {}\n\
             short = {}\n\
             long = {}\n\
             double = {}\n\
             # Mute / unmute tones played by Spectrum while it holds software mode: on|off\n\
             mute_tones = {}\n",
            onoff(self.custom_color),
            onoff(self.wheel_enabled),
            self.actions.short.to_config(),
            self.actions.long.to_config(),
            self.actions.double.to_config(),
            onoff(self.mute_tones),
        );
        std::fs::create_dir_all(dir()).map_err(|e| format!("could not create {}: {e}", dir().display()))?;
        std::fs::write(path(), text).map_err(|e| format!("could not write {}: {e}", path().display()))
    }
}

/// Append a timestamped line to `spectrum.log` (kept under ~1 MB). Never log device IDs.
pub fn log(msg: &str) {
    let p = dir().join("spectrum.log");
    let _ = std::fs::create_dir_all(dir());
    if std::fs::metadata(&p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&p, dir().join("spectrum.old.log"));
    }
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{h:02}:{m:02}:{s:02} UTC  {msg}");
    }
}

// ---- start with Windows: HKCU\Software\Microsoft\Windows\CurrentVersion\Run, value "Spectrum" ----

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Spectrum";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn autostart_enabled() -> bool {
    use windows_sys::Win32::System::Registry::*;
    let (key, val) = (wide(RUN_KEY), wide(RUN_VALUE));
    let mut size = 0u32;
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size)
    };
    rc == 0
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::*;
    let (key, val) = (wide(RUN_KEY), wide(RUN_VALUE));
    let rc = if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let data = wide(&format!("\"{}\"", exe.display()));
        unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32)
        }
    } else {
        let rc = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr()) };
        if rc == 2 { 0 } else { rc } // ERROR_FILE_NOT_FOUND: already off
    };
    if rc == 0 { Ok(()) } else { Err(format!("registry error {rc}")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wheel::Action;

    #[test]
    fn color_parse() {
        assert_eq!(parse_color("#ff8000"), Some((255, 128, 0)));
        assert_eq!(parse_color("zz"), None);
    }

    #[test]
    fn default_actions_match_cli_defaults() {
        let a = Actions::default();
        assert_eq!(a.short, Action::Hotkey(vec![0x83])); // F20
        assert_eq!(a.long, Action::MuteMaster);
        assert_eq!(a.double, Action::None);
    }
}
