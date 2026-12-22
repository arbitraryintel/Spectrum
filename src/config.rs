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
    /// What Spectrum plays when the mic boom mutes / unmutes (the headset is silent in software mode).
    pub mute_cue: MuteCue,
    /// Speak "Battery low" / "Battery critical" when the battery (not charging) falls to these levels, and
    /// "Battery fully charged" when charging reaches 100 %.
    pub battery_alerts: bool,
    pub battery_low: u8,
    pub battery_critical: u8,
    /// Folder with the user's voice files; None = `%APPDATA%\Spectrum\voice`.
    pub voice_dir: Option<PathBuf>,
    /// Ask GitHub once a day whether a newer release exists (off by default: the only network use).
    pub update_check: bool,
    /// When the last automatic check ran (seconds since 1970); 0 = never.
    pub update_last: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteCue {
    Off,
    Tone,
    Voice,
}

impl MuteCue {
    pub const ALL: [MuteCue; 3] = [MuteCue::Off, MuteCue::Tone, MuteCue::Voice];

    pub fn name(self) -> &'static str {
        match self {
            MuteCue::Off => "off",
            MuteCue::Tone => "tone",
            MuteCue::Voice => "voice",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            MuteCue::Off => "Nothing",
            MuteCue::Tone => "Tones",
            MuteCue::Voice => "Voice: \"Mic off\" / \"Mic on\"",
        }
    }

    fn parse(s: &str) -> Option<MuteCue> {
        let s = s.trim().to_lowercase();
        MuteCue::ALL.into_iter().find(|c| c.name() == s)
    }
}

/// Default battery alert levels, in percent.
pub const DEFAULT_LOW: u8 = 20;
pub const DEFAULT_CRITICAL: u8 = 10;

/// Valid alert levels: 1-99 %, critical below low. Returns them, or a message for the user.
pub fn check_battery_levels(low: u32, critical: u32) -> Result<(u8, u8), String> {
    if !(1..=99).contains(&low) || !(1..=99).contains(&critical) {
        return Err("Battery levels must be 1-99 %.".into());
    }
    if critical >= low {
        return Err("The critical level must be below the low level.".into());
    }
    Ok((low as u8, critical as u8))
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            custom_color: false,
            color: (255, 255, 255),
            wheel_enabled: true,
            actions: Actions::default(),
            mute_cue: MuteCue::Voice,
            battery_alerts: true,
            battery_low: DEFAULT_LOW,
            battery_critical: DEFAULT_CRITICAL,
            voice_dir: None,
            update_check: false,
            update_last: 0,
        }
    }
}

/// `SPECTRUM_CONFIG_DIR` if set (for testing), else the exe's own folder in portable mode (a file named
/// `portable` or `spectrum.cfg` next to the exe), else `%APPDATA%\Spectrum`.
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("SPECTRUM_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| portable_dir(e.parent()?)) {
        return d;
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("Spectrum")
}

/// `exe_dir` itself when it holds a `portable` or `spectrum.cfg` file: settings, log and voice folder then live
/// beside the exe, so the whole app can be carried on a USB stick.
fn portable_dir(exe_dir: &std::path::Path) -> Option<PathBuf> {
    ["portable", "spectrum.cfg"].iter().any(|n| exe_dir.join(n).is_file()).then(|| exe_dir.to_path_buf())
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
        match read_capped(&path()) {
            Some(text) => Settings::parse(&text),
            None => Settings::default(),
        }
    }

    /// Settings from the text of a `spectrum.cfg`; bad lines are logged and skipped.
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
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
                "mute_cue" => MuteCue::parse(v).map(|c| s.mute_cue = c).is_some(),
                // v0.3 setting: on = tones, off = nothing.
                "mute_tones" => {
                    parse_bool(v).map(|b| s.mute_cue = if b { MuteCue::Tone } else { MuteCue::Off }).is_some()
                }
                "battery_alerts" => parse_bool(v).map(|b| s.battery_alerts = b).is_some(),
                "battery_low" => v.trim().parse().ok().map(|n| s.battery_low = n).is_some(),
                "battery_critical" => v.trim().parse().ok().map(|n| s.battery_critical = n).is_some(),
                "update_check" => parse_bool(v).map(|b| s.update_check = b).is_some(),
                "update_last" => v.trim().parse().ok().map(|n| s.update_last = n).is_some(),
                "voice_dir" => {
                    let d = v.trim();
                    if d.chars().any(char::is_control) {
                        false
                    } else {
                        s.voice_dir = (!d.is_empty()).then(|| PathBuf::from(d));
                        true
                    }
                }
                _ => false,
            };
            if !ok {
                log(&format!("spectrum.cfg line {}: ignored '{line}'", i + 1));
            }
        }
        if let Err(e) = check_battery_levels(s.battery_low as u32, s.battery_critical as u32) {
            log(&format!("spectrum.cfg: {e} Using {DEFAULT_LOW} % and {DEFAULT_CRITICAL} %."));
            s.battery_low = DEFAULT_LOW;
            s.battery_critical = DEFAULT_CRITICAL;
        }
        s
    }

    pub fn save(&self) -> Result<(), String> {
        let text = self.to_text()?;
        std::fs::create_dir_all(dir()).map_err(|e| format!("could not create {}: {e}", dir().display()))?;
        std::fs::write(path(), text).map_err(|e| format!("could not write {}: {e}", path().display()))
    }

    /// The file text. Refuses values with line breaks or other control characters, which would otherwise
    /// add lines of their own to the file (and so change other settings when it is read back).
    pub fn to_text(&self) -> Result<String, String> {
        let onoff = |b: bool| if b { "on" } else { "off" };
        let (r, g, b) = self.color;
        let text = format!(
            "# Spectrum settings (written by the app; edit while it is closed).\n\
             # Logo colour: custom_color = on|off, color = #rrggbb\n\
             custom_color = {}\n\
             color = #{r:02x}{g:02x}{b:02x}\n\
             # Wheel press actions: wheel = on|off; short/long/double = none | mute-master | play-pause |\n\
             #   next-track | prev-track | say-battery | hotkey <keys joined by +> | launch <command line>\n\
             wheel = {}\n\
             short = {}\n\
             long = {}\n\
             double = {}\n\
             # Played when the mic boom mutes / unmutes while Spectrum holds software mode: off|tone|voice\n\
             mute_cue = {}\n\
             # Spoken battery alerts (on battery, not charging): battery_alerts = on|off, levels in %\n\
             battery_alerts = {}\n\
             battery_low = {}\n\
             battery_critical = {}\n\
             # Folder with your own voice files (empty = %APPDATA%\\Spectrum\\voice)\n\
             voice_dir = {}\n\
             # Update check: update_check = on asks GitHub once a day for the newest release (nothing else is sent)\n\
             update_check = {}\n\
             update_last = {}\n",
            onoff(self.custom_color),
            onoff(self.wheel_enabled),
            self.actions.short.to_config(),
            self.actions.long.to_config(),
            self.actions.double.to_config(),
            self.mute_cue.name(),
            onoff(self.battery_alerts),
            self.battery_low,
            self.battery_critical,
            self.voice_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
            onoff(self.update_check),
            self.update_last,
        );
        let free_text = [
            self.actions.short.to_config(),
            self.actions.long.to_config(),
            self.actions.double.to_config(),
            self.voice_dir.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
        ];
        if free_text.iter().any(|v| v.chars().any(char::is_control)) {
            return Err("a setting contains a line break or control character; not saved".into());
        }
        Ok(text)
    }
}

/// The settings file is a few hundred bytes; anything over 64 KB is not ours and is ignored.
fn read_capped(p: &std::path::Path) -> Option<String> {
    if std::fs::metadata(p).ok()?.len() > 64 * 1024 {
        log("spectrum.cfg is over 64 KB; ignored, using defaults");
        return None;
    }
    std::fs::read_to_string(p).ok()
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
    fn portable_mode_needs_a_marker_file() {
        let d = std::env::temp_dir().join(format!("spectrum-portable-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(portable_dir(&d), None);
        std::fs::write(d.join("portable"), b"").unwrap();
        assert_eq!(portable_dir(&d), Some(d.clone()));
        std::fs::remove_file(d.join("portable")).unwrap();
        std::fs::write(d.join("spectrum.cfg"), b"").unwrap();
        assert_eq!(portable_dir(&d), Some(d.clone()));
        let _ = std::fs::remove_dir_all(&d);
    }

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

    fn sample() -> Settings {
        Settings {
            custom_color: true,
            color: (0x12, 0xab, 0xff),
            wheel_enabled: false,
            actions: Actions {
                short: Action::Hotkey(vec![0x11, 0x10, 0x44]),
                long: Action::Launch(r#""C:\Program Files\App\app.exe" --x"#.into()),
                double: Action::SayBattery,
            },
            mute_cue: MuteCue::Tone,
            battery_alerts: false,
            battery_low: 35,
            battery_critical: 5,
            voice_dir: Some(PathBuf::from(r"D:\My Voices")),
            update_check: true,
            update_last: 1_766_000_000,
        }
    }

    #[test]
    fn save_and_load_round_trip() {
        let s = sample();
        assert_eq!(Settings::parse(&s.to_text().unwrap()), s);
        let d = Settings::default();
        assert_eq!(Settings::parse(&d.to_text().unwrap()), d);
        assert_eq!(Settings::parse(""), d);
    }

    #[test]
    fn line_breaks_cannot_inject_settings() {
        // A launch command with a line break would add a line of its own ("short = launch calc.exe").
        let mut s = sample();
        s.actions.long = Action::Launch("notepad.exe\nshort = launch calc.exe".into());
        assert!(s.to_text().is_err());
        let mut s = sample();
        s.voice_dir = Some(PathBuf::from("C:\\v\r\nwheel = on"));
        assert!(s.to_text().is_err());
        // Reading: a voice_dir with a control character is ignored; each line stands alone.
        let p = Settings::parse("voice_dir = C:\\a\u{7}b\nshort = launch x.exe\u{0}");
        assert_eq!(p.voice_dir, None);
        assert_eq!(p.actions.short, Actions::default().short);
    }

    #[test]
    fn bad_and_legacy_lines() {
        let p = Settings::parse(
            "# comment\n\
             garbage line\n\
             color = #zzzzzz\n\
             color = 123\n\
             unknown_key = 1\n\
             mute_tones = on\n\
             battery_low = 300\n\
             battery_critical = -1\n\
             wheel = maybe\n\
             short = hotkey nosuchkey\n",
        );
        assert_eq!(p.color, (255, 255, 255));
        assert_eq!(p.mute_cue, MuteCue::Tone); // v0.3 setting still understood
        assert_eq!((p.battery_low, p.battery_critical), (DEFAULT_LOW, DEFAULT_CRITICAL));
        assert!(p.wheel_enabled);
        assert_eq!(p.actions.short, Actions::default().short);
        // Inverted levels fall back to the defaults together.
        let p = Settings::parse("battery_low = 10\nbattery_critical = 30\n");
        assert_eq!((p.battery_low, p.battery_critical), (DEFAULT_LOW, DEFAULT_CRITICAL));
        // Values may contain '=' (only the first one splits).
        let p = Settings::parse("long = launch app.exe --opt=1\n");
        assert_eq!(p.actions.long, Action::Launch("app.exe --opt=1".into()));
    }

    #[test]
    fn oversized_config_ignored() {
        let dir = std::env::temp_dir().join(format!("spectrum-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spectrum.cfg");
        std::fs::write(&p, "wheel = off\n".repeat(10_000)).unwrap();
        assert!(read_capped(&p).is_none());
        std::fs::write(&p, "wheel = off\n").unwrap();
        assert_eq!(read_capped(&p).as_deref(), Some("wheel = off\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn battery_levels() {
        assert_eq!(check_battery_levels(20, 10), Ok((20, 10)));
        assert!(check_battery_levels(10, 10).is_err());
        assert!(check_battery_levels(0, 0).is_err());
        assert!(check_battery_levels(100, 5).is_err());
        assert_eq!(MuteCue::parse(" Voice "), Some(MuteCue::Voice));
    }
}
