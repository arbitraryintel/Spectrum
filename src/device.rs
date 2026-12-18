//! The dongle's HID channels and the headset properties decoded in `docs/protocol.md`.
//!
//! Every frame written here is copied from captures of the user's own device (see the docs). No firmware
//! commands, nothing speculative.

use hidapi::{DeviceInfo, HidApi, HidDevice};

pub const CORSAIR_VID: u16 = 0x1B1C;
pub const HS80_PID: u16 = 0x0A69;
pub const HS80_DONGLE_PID: u16 = 0x0A6B;

/// Device byte in a command frame: 0x08 = the dongle itself, 0x09 = the headset behind it.
pub const DONGLE: u8 = 0x08;
pub const HEADSET: u8 = 0x09;

/// Headset properties (GET `02 09 02 <prop>`, SET `02 09 01 <prop> 00 <value LE>`).
pub mod prop {
    pub const BRIGHTNESS: u8 = 0x02; // 0..1000 (tenths of a percent)
    pub const MODE: u8 = 0x03; // 1 = hardware, 2 = software
    pub const AUTO_OFF_ENABLED: u8 = 0x0d; // 0 / 1
    pub const AUTO_OFF_MS: u8 = 0x0e; // u32 milliseconds
    pub const BATTERY_LEVEL: u8 = 0x0f; // tenths of a percent
    pub const BATTERY_STATE: u8 = 0x10; // 1 = charging, 2 = on battery
}

pub const MODE_HARDWARE: u8 = 0x01;
pub const MODE_SOFTWARE: u8 = 0x02;

/// Corsair processes that also talk to the dongle. Writing while they run would fight them.
pub const CONFLICTING: &[&str] = &["icue.exe", "corsairgamingaudiocfgservice64.exe", "corsairservice.exe"];

pub fn label(pid: u16) -> &'static str {
    match pid {
        HS80_PID => "HS80 headset (direct)",
        HS80_DONGLE_PID => "HS80 wireless dongle",
        _ => "other",
    }
}

pub fn targets(api: &HidApi) -> Vec<&DeviceInfo> {
    api.device_list()
        .filter(|d| d.vendor_id() == CORSAIR_VID && (d.product_id() == HS80_PID || d.product_id() == HS80_DONGLE_PID))
        .collect()
}

pub fn tag(d: &DeviceInfo) -> String {
    format!("pid {:04x} if{} up {:04x}/{:04x}", d.product_id(), d.interface_number(), d.usage_page(), d.usage())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
}

/// Names of the conflicting Corsair processes that are running now (lower case), via a ToolHelp snapshot.
pub fn running_conflicts() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let mut found = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
            if CONFLICTING.contains(&name.as_str()) && !found.contains(&name) {
                found.push(name);
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    found
}

fn find_interface<'a>(api: &'a HidApi, usage_page: u16, usage: u16) -> Option<&'a DeviceInfo> {
    targets(api)
        .into_iter()
        .find(|d| d.product_id() == HS80_DONGLE_PID && d.usage_page() == usage_page && d.usage() == usage)
}

/// Open the dongle command channel (ff42/0001: report 0x02 out, 0x01 in). Does not check for iCUE.
pub fn open_command(api: &HidApi) -> Result<HidDevice, String> {
    let info = find_interface(api, 0xff42, 0x0001).ok_or("Command interface (dongle ff42/0001) not found.")?;
    info.open_device(api).map_err(|e| format!("could not open command interface: {e}"))
}

/// Open the dongle event channel (ff42/0002: report 0x03 in; wheel press and mic boom events).
pub fn open_events(api: &HidApi) -> Result<HidDevice, String> {
    let info = find_interface(api, 0xff42, 0x0002).ok_or("Event interface (dongle ff42/0002) not found.")?;
    info.open_device(api).map_err(|e| format!("could not open the event interface: {e}"))
}

/// Open the command channel, refusing if iCUE or the Corsair audio service is running (unless `force`).
pub fn open_command_checked(api: &HidApi, force: bool) -> Result<HidDevice, String> {
    let conflicts = running_conflicts();
    if !conflicts.is_empty() && !force {
        return Err(format!(
            "Refusing to write: close these first (they also control the dongle): {}",
            conflicts.join(", ")
        ));
    }
    open_command(api)
}

/// Send one command frame and return the reply whose command byte matches (skips status packets).
pub fn transact(dev: &HidDevice, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut f = [0u8; 64];
    f[..bytes.len()].copy_from_slice(bytes);
    dev.write(&f).map_err(|e| format!("write error: {e}"))?;
    let want = bytes[2];
    let mut buf = [0u8; 64];
    for _ in 0..8 {
        let n = dev.read_timeout(&mut buf, 150).map_err(|e| format!("read error: {e}"))?;
        if n >= 6 && buf[0] == 0x01 && buf[2] == want {
            return Ok(buf[..n].to_vec());
        }
    }
    Err("no matching reply".into())
}

/// GET a property of `target` (DONGLE or HEADSET); returns reply bytes 4..8 as a little-endian u32.
pub fn get_prop_of(dev: &HidDevice, target: u8, prop: u8) -> Result<u32, String> {
    let r = transact(dev, &[0x02, target, 0x02, prop])?;
    if r[3] != 0 {
        return Err(format!("device returned status {:#04x}", r[3]));
    }
    Ok(u32::from_le_bytes([r[4], r[5], r[6], r[7]]))
}

/// GET a headset property.
pub fn get_prop(dev: &HidDevice, prop: u8) -> Result<u32, String> {
    get_prop_of(dev, HEADSET, prop)
}

/// SET a property of `target`: `02 <target> 01 <prop> 00 <value LE>`; Err if the status byte is not 00.
pub fn set_prop_of(dev: &HidDevice, target: u8, prop: u8, value: &[u8]) -> Result<Vec<u8>, String> {
    let mut f = vec![0x02, target, 0x01, prop, 0x00];
    f.extend_from_slice(value);
    let r = transact(dev, &f)?;
    if r[3] != 0 {
        return Err(format!("device rejected it (status {:#04x})", r[3]));
    }
    Ok(r)
}

/// SET a headset property.
pub fn set_prop(dev: &HidDevice, prop: u8, value: &[u8]) -> Result<Vec<u8>, String> {
    set_prop_of(dev, HEADSET, prop, value)
}

/// Put `target` (DONGLE or HEADSET) in software (true) or hardware (false) mode:
/// `02 <target> 01 03 00 02` / `... 00 01` (frames from captures/startup.pcapng).
pub fn set_mode(dev: &HidDevice, target: u8, software: bool) -> Result<(), String> {
    let v = if software { MODE_SOFTWARE } else { MODE_HARDWARE };
    set_prop_of(dev, target, prop::MODE, &[v, 0x00]).map(|_| ())
}

/// Open handle 00 on resource 0001 (the lighting resource), as iCUE does before its first colour frame:
/// `02 09 0d 00 01`. The reply status has been seen as 00 (iCUE) and 03 (ours); both work.
pub fn open_lighting(dev: &HidDevice) -> Result<Vec<u8>, String> {
    transact(dev, &[0x02, HEADSET, 0x0d, 0x00, 0x01])
}

/// Static colour frame, as observed from iCUE (docs/protocol.md): report 0x02, header
/// `09 06 00 09 00 00 00`, R at byte 8, G at byte 11, B at byte 14, byte 12 alternates 0x00/0x80.
pub fn color_frame(r: u8, g: u8, b: u8, toggle: bool) -> [u8; 64] {
    let mut f = [0u8; 64];
    f[..8].copy_from_slice(&[0x02, 0x09, 0x06, 0x00, 0x09, 0x00, 0x00, 0x00]);
    f[8] = r;
    f[11] = g;
    f[14] = b;
    f[12] = if toggle { 0x80 } else { 0x00 };
    f
}

/// Battery state (property 0x10): 1 = charging, 2 = on battery.
pub const BATTERY_CHARGING: u32 = 1;
pub const BATTERY_DISCHARGING: u32 = 2;

/// Battery reading: level in tenths of a percent, state 1 = charging, 2 = on battery.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub tenths: u32,
    pub state: u32,
}

impl Battery {
    pub fn percent(&self) -> f32 {
        self.tenths as f32 / 10.0
    }
    pub fn charging(&self) -> bool {
        self.state == BATTERY_CHARGING
    }
    pub fn state_text(&self) -> String {
        match self.state {
            1 => "charging".into(),
            2 => "on battery".into(),
            other => format!("state {other}"),
        }
    }
}

/// Read-only; needs no software mode.
pub fn read_battery(dev: &HidDevice) -> Result<Battery, String> {
    Ok(Battery { tenths: get_prop(dev, prop::BATTERY_LEVEL)?, state: get_prop(dev, prop::BATTERY_STATE)? })
}

/// Brightness in percent (the headset stores tenths of a percent).
pub fn read_brightness(dev: &HidDevice) -> Result<u16, String> {
    get_prop(dev, prop::BRIGHTNESS).map(|v| (v / 10) as u16)
}

/// Write brightness 0-100 % (value sent x10). Needs software mode.
pub fn write_brightness(dev: &HidDevice, pct: u16) -> Result<(), String> {
    let v = pct.min(100) * 10;
    set_prop(dev, prop::BRIGHTNESS, &v.to_le_bytes()).map(|_| ())
}

/// Auto shut-off: (enabled, timeout ms).
pub fn read_auto_off(dev: &HidDevice) -> Result<(bool, u32), String> {
    Ok((get_prop(dev, prop::AUTO_OFF_ENABLED)? != 0, get_prop(dev, prop::AUTO_OFF_MS)?))
}

/// Write auto shut-off. Needs software mode. Off sends only the flag (as iCUE does); on sends the flag,
/// then the timeout in minutes (1-99).
pub fn write_auto_off(dev: &HidDevice, minutes: Option<u32>) -> Result<(), String> {
    match minutes {
        None => set_prop(dev, prop::AUTO_OFF_ENABLED, &[0x00, 0x00]).map(|_| ()),
        Some(m) => {
            let ms = (m.clamp(1, 99) * 60_000).to_le_bytes();
            set_prop(dev, prop::AUTO_OFF_ENABLED, &[0x01, 0x00])?;
            set_prop(dev, prop::AUTO_OFF_MS, &ms).map(|_| ())
        }
    }
}

/// Event report on ff42/0002 (report 0x03).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// Wheel button: true = down, false = up (`03 01 02 01` / `03 01 02 00`).
    Wheel(bool),
    /// Mic boom: true = muted (boom up) (`03 01 01 a6 00 <mute>`).
    MicMuted(bool),
    /// A battery property changed (`03 01 01 0f ...` / `03 01 01 10 ...`, seen after power-on).
    BatteryChanged,
    /// Headset disconnect events (`03 00 01 36 ...`).
    HeadsetGone,
}

pub fn parse_event(buf: &[u8]) -> Option<Event> {
    if buf.len() < 6 || buf[0] != 0x03 {
        return None;
    }
    match (buf[1], buf[2], buf[3]) {
        (_, 0x02, 0x01) => Some(Event::Wheel(true)),
        (_, 0x02, 0x00) => Some(Event::Wheel(false)),
        (0x01, 0x01, 0xa6) => Some(Event::MicMuted(buf[5] != 0)),
        (0x01, 0x01, 0x0f) | (0x01, 0x01, 0x10) => Some(Event::BatteryChanged),
        (0x00, 0x01, 0x36) => Some(Event::HeadsetGone),
        _ => None,
    }
}
