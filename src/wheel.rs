//! Wheel press actions: parsing, formatting, the short/long/double press detector, and running an action.
//! Turning the wheel is left to the headset and Windows.

use std::{
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    None,
    MuteMaster,
    PlayPause,
    NextTrack,
    PrevTrack,
    /// Speak the battery level (run by the tray app / `wheel` command, which know the battery).
    SayBattery,
    Hotkey(Vec<u16>),
    Launch(String),
}

/// Action kinds in the order the settings window lists them: (config word, label).
pub const KINDS: &[(&str, &str)] = &[
    ("none", "Nothing"),
    ("mute-master", "Mute / unmute speakers"),
    ("play-pause", "Play / pause"),
    ("next-track", "Next track"),
    ("prev-track", "Previous track"),
    ("say-battery", "Say battery level"),
    ("hotkey", "Hotkey"),
    ("launch", "Launch program"),
];

impl Action {
    /// Index into KINDS.
    pub fn kind_index(&self) -> usize {
        match self {
            Action::None => 0,
            Action::MuteMaster => 1,
            Action::PlayPause => 2,
            Action::NextTrack => 3,
            Action::PrevTrack => 4,
            Action::SayBattery => 5,
            Action::Hotkey(_) => 6,
            Action::Launch(_) => 7,
        }
    }

    /// Argument text (keys for a hotkey, the command line for launch).
    pub fn argument(&self) -> String {
        match self {
            Action::Hotkey(k) => k.iter().map(|&vk| vk_name(vk)).collect::<Vec<_>>().join("+"),
            Action::Launch(c) => c.clone(),
            _ => String::new(),
        }
    }

    /// Config-file form, e.g. `hotkey f20`, `mute-master`.
    pub fn to_config(&self) -> String {
        let word = KINDS[self.kind_index()].0;
        let arg = self.argument();
        if arg.is_empty() { word.to_string() } else { format!("{word} {arg}") }
    }

    /// Short human description, for the UI and log.
    pub fn describe(&self) -> String {
        match self {
            Action::Hotkey(_) | Action::Launch(_) => format!("{} {}", KINDS[self.kind_index()].1, self.argument()),
            _ => KINDS[self.kind_index()].1.to_string(),
        }
    }
}

pub const DEFAULT_SHORT: &str = "hotkey f20";
pub const DEFAULT_LONG: &str = "mute-master";
pub const DEFAULT_DOUBLE: &str = "none";

pub const DEFAULT_CONFIG: &str = "# Spectrum wheel press actions. One per line: <press> = <action>
# presses:  short, long (held ~0.5 s), double
# actions:  none | mute-master | play-pause | next-track | prev-track
#           hotkey <keys joined by +>     e.g. hotkey f20   (modifiers: ctrl alt shift win; keys: a-z 0-9 f1-f24)
#                                         Avoid ctrl+alt combinations: Windows treats them as AltGr and they type characters.
#           launch <command line>         e.g. launch \"C:\\Program Files\\Spotify\\Spotify.exe\"
# For Discord, bind the same hotkey in Discord > Settings > Keybinds (Toggle Deafen or Toggle Mute).
short  = hotkey f20
long   = mute-master
double = none
";

pub fn parse_vk(name: &str) -> Option<u16> {
    let n = name.trim().to_lowercase();
    match n.as_str() {
        "ctrl" | "control" => return Some(0x11),
        "alt" => return Some(0x12),
        "shift" => return Some(0x10),
        "win" | "windows" => return Some(0x5B),
        _ => {}
    }
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        if c.is_ascii_lowercase() {
            return Some(c.to_ascii_uppercase() as u16);
        }
        if c.is_ascii_digit() {
            return Some(c as u16);
        }
    }
    if let Some(num) = n.strip_prefix('f').and_then(|s| s.parse::<u16>().ok()) {
        if (1..=24).contains(&num) {
            return Some(0x70 + num - 1);
        }
    }
    None
}

/// Inverse of `parse_vk`.
pub fn vk_name(vk: u16) -> String {
    match vk {
        0x11 => "ctrl".into(),
        0x12 => "alt".into(),
        0x10 => "shift".into(),
        0x5B => "win".into(),
        0x41..=0x5A | 0x30..=0x39 => ((vk as u8) as char).to_ascii_lowercase().to_string(),
        0x70..=0x87 => format!("f{}", vk - 0x70 + 1),
        other => format!("vk{other:#x}"),
    }
}

pub fn parse_keys(text: &str) -> Result<Vec<u16>, String> {
    let keys: Option<Vec<u16>> = text.split('+').map(parse_vk).collect();
    match keys {
        Some(k) if !k.is_empty() => Ok(k),
        _ => Err(format!("unknown key in '{}'", text.trim())),
    }
}

pub fn parse_action(text: &str) -> Result<Action, String> {
    let t = text.trim();
    let (word, rest) = t.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim())).unwrap_or((t, ""));
    match word.to_lowercase().as_str() {
        "none" | "" => Ok(Action::None),
        "mute-master" => Ok(Action::MuteMaster),
        "play-pause" => Ok(Action::PlayPause),
        "next-track" => Ok(Action::NextTrack),
        "prev-track" => Ok(Action::PrevTrack),
        "say-battery" => Ok(Action::SayBattery),
        "hotkey" => parse_keys(rest).map(Action::Hotkey),
        "launch" if !rest.is_empty() => Ok(Action::Launch(rest.to_string())),
        "launch" => Err("launch needs a command line".into()),
        _ => Err(format!("unknown action '{t}'")),
    }
}

/// The three press actions.
#[derive(Clone, Debug, PartialEq)]
pub struct Actions {
    pub short: Action,
    pub long: Action,
    pub double: Action,
}

impl Default for Actions {
    fn default() -> Self {
        Actions {
            short: parse_action(DEFAULT_SHORT).unwrap(),
            long: parse_action(DEFAULT_LONG).unwrap(),
            double: parse_action(DEFAULT_DOUBLE).unwrap(),
        }
    }
}

/// Load `short`, `long`, `double` from a `wheel.cfg`-style file (used by the CLI `wheel` command),
/// creating it with defaults if it is missing.
pub fn load_wheel_config(path: &str) -> Actions {
    if !std::path::Path::new(path).exists() {
        match std::fs::write(path, DEFAULT_CONFIG) {
            Ok(()) => println!("Created {path} with default actions; edit it and restart this command to change them."),
            Err(e) => eprintln!("could not create {path}: {e}"),
        }
    }
    let text = std::fs::read_to_string(path).unwrap_or_else(|_| DEFAULT_CONFIG.to_string());
    let mut a = Actions { short: Action::None, long: Action::None, double: Action::None };
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            eprintln!("{path}:{}: expected '<press> = <action>'", i + 1);
            continue;
        };
        match parse_action(v) {
            Ok(act) => match k.trim().to_lowercase().as_str() {
                "short" => a.short = act,
                "long" => a.long = act,
                "double" => a.double = act,
                other => eprintln!("{path}:{}: unknown press '{other}'", i + 1),
            },
            Err(e) => eprintln!("{path}:{}: {e}", i + 1),
        }
    }
    a
}

/// Press and release `keys` in order (modifiers first), like a person typing the combination.
/// `scan` sends hardware scan codes (`KEYEVENTF_SCANCODE`): Discord ignores plain virtual-key keystrokes.
pub fn send_keys(keys: &[u16], scan: bool) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    let mk = |vk: u16, up: bool| {
        let mut i: INPUT = unsafe { std::mem::zeroed() };
        i.r#type = INPUT_KEYBOARD;
        // Scan-code mode describes the key the way a hardware keyboard does (wScan, no virtual key code).
        let (w_vk, w_scan, mut flags) = if scan {
            let sc = unsafe { MapVirtualKeyW(vk as u32, 0) } as u16;
            (0, sc, KEYEVENTF_SCANCODE)
        } else {
            (vk, 0, 0)
        };
        if vk == 0x5B {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        i.Anonymous.ki = KEYBDINPUT { wVk: w_vk, wScan: w_scan, dwFlags: flags, time: 0, dwExtraInfo: 0 };
        i
    };
    // Hold the combination for a moment, as a person would; some apps miss a down+up in the same instant.
    let downs: Vec<INPUT> = keys.iter().map(|&k| mk(k, false)).collect();
    let ups: Vec<INPUT> = keys.iter().rev().map(|&k| mk(k, true)).collect();
    unsafe { SendInput(downs.len() as u32, downs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    thread::sleep(Duration::from_millis(60));
    unsafe { SendInput(ups.len() as u32, ups.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
}

/// Run an action. Returns a short description of what was done (or the error).
pub fn run_action(a: &Action) -> String {
    match a {
        Action::None => "no action set".into(),
        Action::MuteMaster => {
            send_keys(&[0xAD], false);
            "mute/unmute speakers".into()
        }
        Action::PlayPause => {
            send_keys(&[0xB3], false);
            "play/pause".into()
        }
        Action::NextTrack => {
            send_keys(&[0xB0], false);
            "next track".into()
        }
        Action::PrevTrack => {
            send_keys(&[0xB1], false);
            "previous track".into()
        }
        // Needs the battery reading: the caller (worker / CLI) speaks it before getting here.
        Action::SayBattery => "say battery level".into(),
        Action::Hotkey(k) => {
            // Discord only reacts to scan-code keystrokes; media keys use plain ones.
            send_keys(k, true);
            format!("hotkey {}", a.argument())
        }
        Action::Launch(cmd) => {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            match std::process::Command::new("cmd")
                .raw_arg(format!("/C start \"\" {cmd}"))
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                Ok(_) => format!("launch {cmd}"),
                Err(e) => format!("could not launch {cmd}: {e}"),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Press {
    Short,
    Long,
    Double,
}

impl Press {
    pub fn name(self) -> &'static str {
        match self {
            Press::Short => "short",
            Press::Long => "long",
            Press::Double => "double",
        }
    }
}

/// Tells short, long and double presses apart from wheel button down/up events.
/// With `double_enabled` false a short press fires on release, without waiting for a second press.
pub struct PressDetector {
    pub long: Duration,
    pub dbl: Duration,
    pub double_enabled: bool,
    down_at: Option<Instant>,
    long_fired: bool,
    is_second: bool,
    first_release: Option<Instant>,
}

impl PressDetector {
    pub fn new(long: Duration, dbl: Duration, double_enabled: bool) -> Self {
        PressDetector { long, dbl, double_enabled, down_at: None, long_fired: false, is_second: false, first_release: None }
    }

    /// Feed a button event.
    pub fn button(&mut self, down: bool) -> Option<Press> {
        if down {
            let mut out = None;
            if self.first_release.is_some_and(|t| t.elapsed() >= self.dbl) {
                out = Some(Press::Short);
                self.first_release = None;
            }
            self.is_second = self.first_release.is_some();
            self.down_at = Some(Instant::now());
            self.long_fired = false;
            out
        } else {
            let d = self.down_at.take()?;
            if self.long_fired || d.elapsed() >= self.long {
                return None;
            }
            if self.is_second {
                self.first_release = None;
                Some(Press::Double)
            } else if !self.double_enabled {
                Some(Press::Short)
            } else {
                self.first_release = Some(Instant::now());
                None
            }
        }
    }

    /// Call often (every ~20 ms): fires long presses while held and short presses once the double window ends.
    pub fn tick(&mut self) -> Option<Press> {
        if let Some(d) = self.down_at {
            if !self.long_fired && d.elapsed() >= self.long {
                self.long_fired = true;
                self.first_release = None;
                return Some(Press::Long);
            }
        }
        if let Some(t) = self.first_release {
            if self.down_at.is_none() && t.elapsed() >= self.dbl {
                self.first_release = None;
                return Some(Press::Short);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trip() {
        for s in ["none", "mute-master", "play-pause", "say-battery", "hotkey f20", "hotkey ctrl+shift+d", "launch notepad.exe"] {
            assert_eq!(parse_action(s).unwrap().to_config(), s);
        }
    }

    #[test]
    fn presses() {
        let ms = Duration::from_millis;
        let mut d = PressDetector::new(ms(80), ms(40), false);
        assert_eq!(d.button(true), None);
        assert_eq!(d.button(false), Some(Press::Short));
        let mut d = PressDetector::new(ms(80), ms(40), true);
        d.button(true);
        assert_eq!(d.button(false), None);
        assert_eq!(d.button(true), None);
        assert_eq!(d.button(false), Some(Press::Double));
        d.button(true);
        assert_eq!(d.button(false), None);
        thread::sleep(ms(50));
        assert_eq!(d.tick(), Some(Press::Short));
        d.button(true);
        thread::sleep(ms(90));
        assert_eq!(d.tick(), Some(Press::Long));
        assert_eq!(d.button(false), None);
    }
}
