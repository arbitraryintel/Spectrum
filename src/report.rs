//! Headset report: what a headset exposes to Windows and what it sends while its owner uses its controls. The
//! first step towards supporting a headset Spectrum has no driver for.
//!
//! It only listens. Nothing is written to the device, keyboard and mouse interfaces are never opened, serial
//! numbers and device paths are left out, and text that looks like an ID inside a report is masked.

use crate::audio;
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Media::Audio::{eCapture, eRender};

/// USB vendor ids of the five headset makers Spectrum looks for first.
const BRANDS: [(u16, &str); 6] = [
    (0x1038, "SteelSeries"),
    (0x046D, "Logitech G"),
    (0x1532, "Razer"),
    (0x1B1C, "Corsair"),
    (0x0951, "HyperX"),
    (0x03F0, "HyperX"),
];

/// What the owner is asked to do, one recording per step.
pub const STEPS: [(&str, &str); 7] = [
    ("idle", "Leave the headset alone for a few seconds."),
    ("volume", "Turn the headset's volume all the way up, then down, then back."),
    ("chat mix", "Turn the chat mix (game / chat balance) control to each end, then back to the middle. No such control? Just press OK."),
    ("mic mute", "Mute the microphone on the headset, wait two seconds, unmute it."),
    ("other buttons", "Press every other button or switch on the headset, one at a time, slowly."),
    ("power", "Wireless headset: turn it off, wait five seconds, turn it on again. Wired: just press OK."),
    ("charger", "Plug in the charging cable, wait five seconds, unplug it. No cable? Just press OK."),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    pub brand: Option<&'static str>,
}

fn brand(vid: u16) -> Option<&'static str> {
    BRANDS.iter().find(|b| b.0 == vid).map(|b| b.1)
}

fn keyboard_or_mouse(usage_page: u16, usage: u16) -> bool {
    usage_page == 0x07 || (usage_page == 0x01 && matches!(usage, 1 | 2 | 6 | 7))
}

/// Consumer controls (volume keys and the like) or a maker's own channel.
fn headset_like(usage_page: u16) -> bool {
    usage_page == 0x0C || usage_page >= 0xFF00
}

/// Does the USB product name appear in the name of one of Windows' audio devices?
fn named_like_audio(product: &str, audio_names: &[String]) -> bool {
    let p = product.trim().to_lowercase();
    p.len() >= 3 && audio_names.iter().any(|a| a.to_lowercase().contains(&p))
}

/// Devices worth offering: from one of the five makers or named like an audio device, and not just a keyboard
/// or mouse.
pub fn candidates(api: &HidApi) -> Vec<Candidate> {
    let audio_names = audio_names();
    let mut out: Vec<Candidate> = Vec::new();
    for d in api.device_list() {
        let (vid, pid) = (d.vendor_id(), d.product_id());
        if out.iter().any(|c| c.vid == vid && c.pid == pid) {
            continue;
        }
        let same: Vec<&DeviceInfo> = api.device_list().filter(|x| x.vendor_id() == vid && x.product_id() == pid).collect();
        let name = same.iter().filter_map(|x| x.product_string()).find(|n| !n.trim().is_empty()).unwrap_or("unnamed device");
        let audio = named_like_audio(name, &audio_names);
        let by_brand = brand(vid).is_some()
            && same.iter().any(|x| headset_like(x.usage_page()))
            && !same.iter().any(|x| keyboard_or_mouse(x.usage_page(), x.usage()));
        if (audio || by_brand) && same.iter().any(|x| headset_like(x.usage_page())) {
            out.push(Candidate { vid, pid, name: name.trim().to_string(), brand: brand(vid) });
        }
    }
    out
}

fn audio_names() -> Vec<String> {
    [eRender, eCapture]
        .into_iter()
        .flat_map(|f| audio::endpoints(f).unwrap_or_default())
        .map(|e| e.0)
        .collect()
}

/// Bytes as hex, with runs of 8 or more letters and digits (serial-like text) shown as `**`.
fn masked_hex(bytes: &[u8]) -> String {
    let mut hide = vec![false; bytes.len()];
    let mut start = 0;
    for i in 0..=bytes.len() {
        if i == bytes.len() || !bytes[i].is_ascii_alphanumeric() {
            if i - start >= 8 {
                hide[start..i].fill(true);
            }
            start = i + 1;
        }
    }
    // Reports are padded with zeros; leave the padding off.
    let len = bytes.iter().rposition(|&b| b != 0).map_or(1, |p| p + 1).min(bytes.len());
    (0..len).map(|i| if hide[i] { "**".into() } else { format!("{:02x}", bytes[i]) }).collect::<Vec<String>>().join(" ")
}

/// Identical reports counted, in the order first seen.
fn group(seen: Vec<(usize, Vec<u8>)>) -> Vec<(usize, Vec<u8>, u32)> {
    let mut out: Vec<(usize, Vec<u8>, u32)> = Vec::new();
    for (i, bytes) in seen {
        match out.iter().position(|g| g.0 == i && g.1 == bytes) {
            Some(at) => out[at].2 += 1,
            None if out.len() < 200 => out.push((i, bytes, 1)),
            None => {}
        }
    }
    out
}

/// Windows' view of each audio device: level and mute.
fn audio_state() -> Vec<(String, String)> {
    [(eRender, "out"), (eCapture, "in")]
        .into_iter()
        .flat_map(|(flow, dir)| {
            audio::Endpoint::all(flow).unwrap_or_default().into_iter().map(move |e| {
                let level = e.level().map_or("?".into(), |l| format!("{:.0}%", l * 100.0));
                let mute = if e.muted().unwrap_or(false) { ", muted" } else { "" };
                (format!("{dir}: {}", e.name), format!("{level}{mute}"))
            })
        })
        .collect()
}

/// A recording of one headset. Readers run from [`Session::start`] until it is dropped.
pub struct Session {
    text: String,
    seen: Arc<Mutex<Vec<(usize, Vec<u8>)>>>,
    stop: Arc<AtomicBool>,
    audio: Vec<(String, String)>,
}

impl Session {
    pub fn start(api: &HidApi, headset: &Candidate) -> Result<Session, String> {
        let mut text = format!(
            "Spectrum {} headset report\nDevice: {} ({}) USB {:04x}:{:04x}\n\nWindows audio devices:\n",
            env!("CARGO_PKG_VERSION"),
            headset.name,
            headset.brand.unwrap_or("other maker"),
            headset.vid,
            headset.pid
        );
        let audio = audio_state();
        for (name, state) in &audio {
            text += &format!("  {name}  [{state}]\n");
        }
        text += "\nHID interfaces:\n";
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut readers = 0;
        let ours = api.device_list().filter(|d| d.vendor_id() == headset.vid && d.product_id() == headset.pid);
        for (i, d) in ours.enumerate() {
            text += &format!("  #{i}: interface {}, usage {:04x}/{:04x}", d.interface_number(), d.usage_page(), d.usage());
            if keyboard_or_mouse(d.usage_page(), d.usage()) {
                text += " (keyboard or mouse: not opened)\n";
                continue;
            }
            match d.open_device(api) {
                Err(e) => text += &format!(" (could not open: {e})\n"),
                Ok(dev) => {
                    let mut buf = [0u8; 4096];
                    match dev.get_report_descriptor(&mut buf) {
                        Ok(n) => text += &format!("\n      descriptor: {}\n", crate::device::hex(&buf[..n])),
                        Err(e) => text += &format!(" (no descriptor: {e})\n"),
                    }
                    listen(dev, i, seen.clone(), stop.clone());
                    readers += 1;
                }
            }
        }
        if readers == 0 {
            return Err("None of this device's interfaces could be opened. Close the maker's app and try again.".into());
        }
        Ok(Session { text, seen, stop, audio })
    }

    /// Add what arrived and what changed in Windows since the last call, under `title`.
    pub fn step(&mut self, title: &str) {
        let seen = self.seen.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default();
        let total = seen.len();
        self.text += &format!("\n== {title}: {total} report(s)\n");
        for (i, bytes, n) in group(seen) {
            self.text += &format!("  #{i} x{n}: {}\n", masked_hex(&bytes));
        }
        let now = audio_state();
        for (name, state) in &now {
            if self.audio.iter().any(|(n, s)| n == name && s != state) || !self.audio.iter().any(|(n, _)| n == name) {
                self.text += &format!("  Windows: {name} is now [{state}]\n");
            }
        }
        self.audio = now;
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn listen(dev: HidDevice, index: usize, seen: Arc<Mutex<Vec<(usize, Vec<u8>)>>>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while !stop.load(Ordering::Relaxed) {
            match dev.read_timeout(&mut buf, 200) {
                Ok(0) => {}
                Ok(n) => {
                    if let Ok(mut s) = seen.lock() {
                        if s.len() < 100_000 {
                            s.push((index, buf[..n].to_vec()));
                        }
                    }
                }
                Err(_) => break, // unplugged or switched off
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_masked_and_padding_dropped() {
        assert_eq!(masked_hex(&[1, 0, 2, 0, 0]), "01 00 02");
        assert_eq!(masked_hex(b"\x01AB12CD34\x00"), "01 ** ** ** ** ** ** ** **");
        assert_eq!(masked_hex(b"\x01ABC\x02"), "01 41 42 43 02"); // too short to be an ID
        assert_eq!(masked_hex(&[0, 0]), "00");
        assert_eq!(masked_hex(&[]), "");
    }

    #[test]
    fn keyboards_and_mice_are_recognised() {
        assert!(keyboard_or_mouse(1, 6) && keyboard_or_mouse(1, 2) && keyboard_or_mouse(7, 0));
        assert!(!keyboard_or_mouse(0x0C, 1) && !keyboard_or_mouse(0xFF42, 1));
        assert!(headset_like(0x0C) && headset_like(0xFF42) && !headset_like(1));
    }

    #[test]
    fn product_names_match_audio_devices() {
        let audio = vec!["Headphones (MH670)".to_string()];
        assert!(named_like_audio("MH670", &audio));
        assert!(!named_like_audio("USB Keyboard", &audio));
        assert!(!named_like_audio("", &audio));
    }

    #[test]
    fn repeats_are_counted() {
        let g = group(vec![(0, vec![1]), (1, vec![1]), (0, vec![1])]);
        assert_eq!(g, vec![(0, vec![1], 2), (1, vec![1], 1)]);
    }
}
