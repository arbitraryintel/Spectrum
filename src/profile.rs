//! Which headset Spectrum works with. The choice is kept in `headset.cfg` in the settings folder; with no file
//! it is the HS80, the only headset with its own protocol driver.
//!
//! A profile only names a driver and the headset's Windows audio endpoints. It never carries bytes to send to a
//! device: those stay in the driver code (`device.rs`), so a hand-edited or shared file cannot make Spectrum
//! write anything new to hardware.

use std::sync::RwLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// Corsair HS80 RGB Wireless: everything in docs/app.md.
    Hs80,
    /// Any headset Windows can see: volume, mic volume and mute announcements. No HID traffic at all.
    Windows,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub driver: Driver,
    /// Friendly name of the playback endpoint (for the HS80: a part of it).
    pub speaker: String,
    /// Friendly name of the capture endpoint; empty = the headset has no microphone.
    pub mic: String,
}

impl Profile {
    pub fn hs80() -> Profile {
        Profile { name: "Corsair HS80 RGB Wireless".into(), driver: Driver::Hs80, speaker: "HS80".into(), mic: "HS80".into() }
    }

    /// A headset known only to Windows, named after the text in brackets of its playback endpoint
    /// ("Headphones (Name)" -> "Name").
    pub fn windows(speaker: &str, mic: &str) -> Profile {
        let name = speaker
            .split_once('(')
            .and_then(|(_, rest)| rest.strip_suffix(')'))
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .unwrap_or(speaker);
        Profile { name: name.into(), driver: Driver::Windows, speaker: speaker.into(), mic: mic.into() }
    }

    /// Is `friendly` the endpoint this profile means by `wanted` (its `speaker` or `mic`)? The HS80 is found by
    /// part of the name, since Windows may prefix or renumber it; other headsets by the exact name picked.
    pub fn matches(&self, wanted: &str, friendly: &str) -> bool {
        match self.driver {
            _ if wanted.is_empty() => false,
            Driver::Hs80 => friendly.contains(wanted),
            Driver::Windows => friendly == wanted,
        }
    }

    /// The profile in the text of a `headset.cfg`; None if it names no usable headset.
    pub fn parse(text: &str) -> Option<Profile> {
        let value = |key: &str| {
            text.lines()
                .filter_map(|l| l.split_once('='))
                .find(|(k, _)| k.trim() == key)
                .map(|(_, v)| v.trim().to_string())
                .filter(|v| !v.chars().any(char::is_control))
        };
        match value("driver")?.as_str() {
            "hs80" => Some(Profile::hs80()),
            "windows" => {
                let speaker = value("speaker").filter(|s| !s.is_empty())?;
                let mut p = Profile::windows(&speaker, &value("mic").unwrap_or_default());
                if let Some(n) = value("name").filter(|n| !n.is_empty()) {
                    p.name = n;
                }
                Some(p)
            }
            _ => None,
        }
    }

    pub fn to_text(&self) -> Result<String, String> {
        if [&self.name, &self.speaker, &self.mic].iter().any(|v| v.chars().any(char::is_control)) {
            return Err("a device name contains a control character; not saved".into());
        }
        let driver = match self.driver {
            Driver::Hs80 => "hs80",
            Driver::Windows => "windows",
        };
        Ok(format!(
            "# The headset Spectrum works with. driver = hs80 | windows\n\
             name = {}\ndriver = {driver}\nspeaker = {}\nmic = {}\n",
            self.name, self.speaker, self.mic
        ))
    }
}

static ACTIVE: RwLock<Option<Profile>> = RwLock::new(None);

fn path() -> std::path::PathBuf {
    crate::config::dir().join("headset.cfg")
}

/// The headset in use: the one set by [`set_active`], else the saved one, else the HS80.
pub fn active() -> Profile {
    if let Some(p) = ACTIVE.read().ok().and_then(|a| a.clone()) {
        return p;
    }
    let p = load();
    set_active(p.clone());
    p
}

pub fn set_active(p: Profile) {
    if let Ok(mut a) = ACTIVE.write() {
        *a = Some(p);
    }
}

fn load() -> Profile {
    let file = path();
    if std::fs::metadata(&file).map(|m| m.len() > 4096).unwrap_or(true) {
        return Profile::hs80(); // no file (or not one of ours)
    }
    std::fs::read_to_string(&file).ok().and_then(|t| Profile::parse(&t)).unwrap_or_else(|| {
        crate::config::log("headset.cfg not understood; using the HS80");
        Profile::hs80()
    })
}

/// Save `p` and make it the headset in use.
pub fn choose(p: Profile) -> Result<(), String> {
    let text = p.to_text()?;
    std::fs::create_dir_all(crate::config::dir()).map_err(|e| e.to_string())?;
    std::fs::write(path(), text).map_err(|e| format!("could not write {}: {e}", path().display()))?;
    set_active(p);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for p in [Profile::hs80(), Profile::windows("Headphones (Some Set)", "Microphone (Some Set)"), Profile::windows("Speakers", "")] {
            assert_eq!(Profile::parse(&p.to_text().unwrap()), Some(p));
        }
    }

    #[test]
    fn name_comes_from_the_brackets() {
        assert_eq!(Profile::windows("Headphones (WH-1000XM4 Stereo)", "").name, "WH-1000XM4 Stereo");
        assert_eq!(Profile::windows("Speakers (Realtek(R) Audio)", "").name, "Realtek(R) Audio");
        assert_eq!(Profile::windows("Speakers", "").name, "Speakers");
    }

    #[test]
    fn matching() {
        let hs80 = Profile::hs80();
        assert!(hs80.matches(&hs80.mic, "Headset Microphone (CORSAIR HS80 RGB Wireless Gaming Headset)"));
        let other = Profile::windows("Headphones (A)", "");
        assert!(other.matches(&other.speaker, "Headphones (A)"));
        assert!(!other.matches(&other.speaker, "Headphones (A) 2"));
        assert!(!other.matches(&other.mic, "anything")); // no mic
    }

    #[test]
    fn bad_files_are_refused() {
        assert_eq!(Profile::parse(""), None);
        assert_eq!(Profile::parse("driver = magic\nspeaker = x"), None);
        assert_eq!(Profile::parse("driver = windows\nmic = x"), None);
        assert!(Profile::windows("a\nb", "").to_text().is_err());
    }
}
