//! Tray icon, tray menu and the settings window (plain Win32). The device work happens on the worker thread
//! (`worker.rs`); this thread only shows its status and sends it commands. Mic volume is set from here
//! (COM, Windows endpoint-volume API).

use crate::audio::{self, Endpoint};
use crate::config::{self, MuteCue, Settings, log};
use crate::cue::{self, Voice};
use crate::profile::{self, Driver, Profile};
use crate::report;
use crate::update::{self, Outcome};
use crate::wheel::{Action, Actions, KINDS, parse_action};
use crate::worker::{self, Cmd, Link, Shared, Status};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{PCWSTR, w};

const CLASS: PCWSTR = w!("SpectrumHS80Tray");
const WM_APP_TRAY: u32 = WM_APP + 1;
const WM_APP_STATUS: u32 = WM_APP + 2;
const WM_APP_SHOW: u32 = WM_APP + 3;
const WM_APP_QUIT: u32 = WM_APP + 4;
const WM_APP_UPDATE: u32 = WM_APP + 5;
const TIMER_REFRESH: usize = 1;

// Control ids.
const ID_CUSTOM: u16 = 101;
const ID_SWATCH: u16 = 102;
const ID_CHOOSE: u16 = 103;
const ID_BRIGHT: u16 = 104;
const ID_AUTO_CHK: u16 = 105;
const ID_AUTO_EDIT: u16 = 106;
const ID_AUTO_SPIN: u16 = 107;
const ID_AUTO_APPLY: u16 = 108;
const ID_MIC: u16 = 109;
const ID_WHEEL_CHK: u16 = 110;
const ID_KIND: [u16; 3] = [111, 112, 113];
const ID_ARG: [u16; 3] = [114, 115, 116];
const ID_WHEEL_APPLY: u16 = 117;
const ID_AUTOSTART: u16 = 118;
const ID_MUTE_CUE: u16 = 119;
const ID_CUE_TEST: u16 = 120;
const ID_ALERT_CHK: u16 = 121;
const ID_ALERT_LOW: u16 = 122;
const ID_ALERT_LOW_SPIN: u16 = 123;
const ID_ALERT_CRIT: u16 = 124;
const ID_ALERT_CRIT_SPIN: u16 = 125;
const ID_ALERT_APPLY: u16 = 126;
const ID_UPDATE_CHK: u16 = 127;
const ID_UPDATE_NOW: u16 = 128;
const ID_LIGHT_GROUP: u16 = 129;
const ID_BRIGHT_LABEL: u16 = 130;
const ID_HEADSET: u16 = 131;
/// "Change headset" menu: this id is the HS80, the ones after it are the headsets Windows can see.
const IDM_HEADSET_FIRST: usize = 300;
// Tray menu ids.
const IDM_SETTINGS: usize = 201;
const IDM_WHEEL: usize = 202;
const IDM_COLOR: usize = 203;
const IDM_QUIT: usize = 204;
const IDM_UPDATE: usize = 205;
const IDM_REPORT: usize = 207;
const IDM_GET: usize = 206;
const TIMER_UPDATE: usize = 2;
const NIN_BALLOONUSERCLICK_: u32 = WM_USER + 5;

// Messages and styles not worth hunting for in windows-sys (values from the Windows SDK headers).
const TBM_GETPOS: u32 = WM_USER;
const BM_GETCHECK_: u32 = 0x00F0;
const BM_SETCHECK_: u32 = 0x00F1;
const CB_ADDSTRING_: u32 = 0x0143;
const CB_GETCURSEL_: u32 = 0x0147;
const CB_SETCURSEL_: u32 = 0x014E;
const CBN_SELCHANGE_: u32 = 1;
const BN_CLICKED_: u32 = 0;
const STN_CLICKED_: u32 = 0;
const SS_NOTIFY_: u32 = 0x0100;

/// Set by the worker's notify callback; cleared when the UI handles WM_APP_STATUS (coalesces updates).
static PENDING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Brush for the colour swatch (kept outside APP: WM_CTLCOLORSTATIC can arrive while APP is borrowed).
    static SWATCH: Cell<HBRUSH> = const { Cell::new(std::ptr::null_mut()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

#[derive(Clone, Copy)]
struct Ctls {
    status: HWND,
    custom: HWND,
    swatch: HWND,
    bright: HWND,
    bright_val: HWND,
    auto_chk: HWND,
    auto_edit: HWND,
    auto_spin: HWND,
    auto_apply: HWND,
    mic: HWND,
    mic_val: HWND,
    mute_cue: HWND,
    alert_chk: HWND,
    low_spin: HWND,
    crit_spin: HWND,
    wheel_chk: HWND,
    kind: [HWND; 3],
    arg: [HWND; 3],
    wheel_msg: HWND,
    autostart: HWND,
    update_chk: HWND,
    last: HWND,
}

struct App {
    hwnd: HWND,
    ctl: Ctls,
    settings: Settings,
    tx: Sender<Cmd>,
    status: Shared,
    worker: Option<JoinHandle<()>>,
    shown: Status,
    icon: HICON,
    icon_key: Option<(u8, u8, u8, bool)>,
    tip: String,
    mic: Option<Endpoint>,
    /// Playback volume of a Windows-only headset (on the brightness slider).
    speaker: Option<Endpoint>,
    mic_touched: Option<Instant>,
    custom_colors: [COLORREF; 16],
    /// A newer release found by a check (shown in the tray menu).
    update: Option<update::Release>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn rgb(c: (u8, u8, u8)) -> COLORREF {
    (c.0 as u32) | ((c.1 as u32) << 8) | ((c.2 as u32) << 16)
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn scale(v: i32) -> i32 {
    let dpi = unsafe { GetDpiForSystem() } as i32;
    v * dpi.max(96) / 96
}

unsafe fn set_text(h: HWND, s: &str) {
    let w = wide(s);
    unsafe { SetWindowTextW(h, w.as_ptr()) };
}

unsafe fn get_text(h: HWND) -> String {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

unsafe fn checked(h: HWND) -> bool {
    unsafe { SendMessageW(h, BM_GETCHECK_, 0, 0) == 1 }
}

unsafe fn set_check(h: HWND, on: bool) {
    unsafe { SendMessageW(h, BM_SETCHECK_, on as usize, 0) };
}

unsafe fn enable(h: HWND, on: bool) {
    unsafe { EnableWindow(h, on as i32) };
}

// ---------------------------------------------------------------------------------------------- icon

/// The app icon built into the exe (resource 1, see build.rs) at a system size, for the window and taskbar.
fn app_icon(hinst: HINSTANCE, metric: SYSTEM_METRICS_INDEX) -> HICON {
    unsafe {
        let size = GetSystemMetrics(metric);
        LoadImageW(hinst, 1 as *const u16, IMAGE_ICON, size, size, LR_SHARED) as HICON
    }
}

/// A round tray icon filled with the logo colour, outlined in dark grey; hollow when not connected.
fn make_icon(size: i32, fill: Option<(u8, u8, u8)>) -> HICON {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size;
        bmi.bmiHeader.biHeight = -size; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = 0; // BI_RGB
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dc = GetDC(std::ptr::null_mut());
        let color = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        ReleaseDC(std::ptr::null_mut(), dc);
        if color.is_null() || bits.is_null() {
            return std::ptr::null_mut();
        }
        let px = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
        let c = (size as f32 - 1.0) / 2.0;
        let r = size as f32 / 2.0 - 0.5;
        let ring = (size as f32 / 8.0).max(1.5);
        let (outline, hollow_ring) = ((60u32, 60u32, 60u32), (150u32, 150u32, 150u32));
        for y in 0..size {
            for x in 0..size {
                let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
                let cover = (r + 0.5 - d).clamp(0.0, 1.0);
                let (rgbv, a) = match fill {
                    Some((fr, fg, fb)) => {
                        if d < r - ring {
                            ((fr as u32, fg as u32, fb as u32), cover)
                        } else {
                            (outline, cover)
                        }
                    }
                    None => {
                        let inner = (d - (r - ring) + 0.5).clamp(0.0, 1.0);
                        (hollow_ring, cover * inner)
                    }
                };
                let a = (a * 255.0) as u32;
                px[(y * size + x) as usize] = (a << 24) | (rgbv.0 << 16) | (rgbv.1 << 8) | rgbv.2;
            }
        }
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info);
        DeleteObject(mask);
        DeleteObject(color);
        icon
    }
}

// ---------------------------------------------------------------------------------------------- tray

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}

fn tray_set(hwnd: HWND, icon: HICON, tip: &str, add: bool) {
    let mut d = tray_data(hwnd);
    d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    d.uCallbackMessage = WM_APP_TRAY;
    d.hIcon = icon;
    let t: Vec<u16> = tip.encode_utf16().take(127).collect();
    d.szTip[..t.len()].copy_from_slice(&t);
    unsafe { Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &d) };
}

fn tray_remove(hwnd: HWND) {
    let d = tray_data(hwnd);
    unsafe { Shell_NotifyIconW(NIM_DELETE, &d) };
}

// ---------------------------------------------------------------------------------------------- status text

fn link_text(s: &Status) -> String {
    match &s.link {
        Link::Starting => "Starting…".into(),
        Link::Blocked(p) => format!("Waiting: close iCUE / Corsair services ({}). Spectrum retries every few seconds.", p.join(", ")),
        Link::NoDongle(e) if profile::active().driver == Driver::Windows => format!("{e}."),
        Link::NoDongle(e) => format!("Dongle not found ({e})."),
        Link::HeadsetOff => "Dongle found; headset off or out of range.".into(),
        Link::Connected => "Headset connected".into(),
    }
}

fn tooltip_name() -> String {
    let p = profile::active();
    match p.driver {
        Driver::Hs80 => "Spectrum HS80".into(),
        Driver::Windows => format!("Spectrum\n{}", p.name),
    }
}

fn battery_text(s: &Status) -> Option<String> {
    s.battery.map(|b| format!("Battery {:.0}% ({})", b.percent(), b.state_text()))
}

fn mic_text(s: &Status) -> Option<&'static str> {
    s.mic_muted.map(|m| if m { "Mic muted (boom up)" } else { "Mic live" })
}

fn tooltip(s: &Status) -> String {
    let mut t = tooltip_name();
    match s.link {
        Link::Connected => {
            if let Some(b) = battery_text(s) {
                t += &format!("\n{b}");
            }
            if let Some(m) = mic_text(s) {
                t += &format!("\n{m}");
            }
        }
        Link::HeadsetOff => t += "\nHeadset off",
        Link::Blocked(_) => t += "\nWaiting for iCUE to close",
        Link::NoDongle(_) if profile::active().driver == Driver::Windows => t += "\nHeadset not found",
        Link::NoDongle(_) => t += "\nDongle not found",
        Link::Starting => {}
    }
    t
}

// ---------------------------------------------------------------------------------------------- App

impl App {
    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save() {
            log(&e);
            unsafe { set_text(self.ctl.last, &e) };
        }
    }

    fn send_color(&self) {
        self.send(Cmd::SetColor(self.settings.custom_color.then_some(self.settings.color)));
    }

    fn send_wheel(&self) {
        self.send(Cmd::SetWheel { enabled: self.settings.wheel_enabled, actions: self.settings.actions.clone() });
    }

    fn send_cues(&self) {
        let s = &self.settings;
        self.send(Cmd::SetCues {
            mute: s.mute_cue,
            alerts: s.battery_alerts.then_some((s.battery_low, s.battery_critical)),
        });
    }

    /// Apply button of the battery alerts row: check the two levels, save, turn alerts on.
    fn apply_alerts(&mut self) {
        let pos = |spin: HWND| {
            let mut err = 0i32;
            let v = unsafe { SendMessageW(spin, UDM_GETPOS32, 0, &mut err as *mut i32 as isize) } as u32;
            if err != 0 { 0 } else { v }
        };
        match config::check_battery_levels(pos(self.ctl.low_spin), pos(self.ctl.crit_spin)) {
            Ok((low, critical)) => {
                self.settings.battery_alerts = true;
                self.settings.battery_low = low;
                self.settings.battery_critical = critical;
                unsafe {
                    set_check(self.ctl.alert_chk, true);
                    set_text(self.ctl.last, &format!("Battery alerts at {low} % (low) and {critical} % (critical)."));
                }
                self.save();
                self.send_cues();
            }
            Err(e) => unsafe { set_text(self.ctl.last, &e) },
        }
    }

    /// Refresh the tray icon and tooltip, and the window's status widgets, from the worker status.
    fn refresh_status(&mut self) {
        let s = self.status.lock().map(|s| s.clone()).unwrap_or_default();
        let connected = s.link == Link::Connected;

        // Tray.
        let fill = connected.then_some(if self.settings.custom_color { self.settings.color } else { (255, 255, 255) });
        let key = fill.map(|(r, g, b)| (r, g, b, true));
        if key != self.icon_key || self.icon.is_null() {
            let icon = make_icon(unsafe { GetSystemMetrics(SM_CXSMICON) }, fill);
            if !icon.is_null() {
                let old = std::mem::replace(&mut self.icon, icon);
                tray_set(self.hwnd, self.icon, &tooltip(&s), false);
                if !old.is_null() {
                    unsafe { DestroyIcon(old) };
                }
                self.icon_key = key;
            }
        }
        let tip = tooltip(&s);
        if tip != self.tip {
            tray_set(self.hwnd, self.icon, &tip, false);
            self.tip = tip;
        }

        // Window.
        let c = self.ctl;
        unsafe {
            let mut line = link_text(&s);
            if connected {
                for extra in [battery_text(&s), mic_text(&s).map(String::from)].into_iter().flatten() {
                    line += &format!("  ·  {extra}");
                }
            }
            if s.software_mode {
                line += "\nHeadset held in software mode (wheel presses and colour active).";
            }
            set_text(c.status, &line);
            let hs80 = profile::active().driver == Driver::Hs80;
            for h in [c.auto_chk, c.auto_edit, c.auto_spin, c.auto_apply] {
                enable(h, hs80 && connected);
            }
            if hs80 {
                enable(c.bright, connected);
            } else {
                line += "\nBasic support: volume, mic volume and mute announcements.";
                set_text(c.status, &line);
            }
            if s.brightness != self.shown.brightness {
                if let Some(b) = s.brightness {
                    SendMessageW(c.bright, TBM_SETPOS, 1, b as isize);
                    set_text(c.bright_val, &format!("{b}%"));
                }
            }
            if s.auto_off != self.shown.auto_off {
                if let Some((on, ms)) = s.auto_off {
                    set_check(c.auto_chk, on);
                    let min = (ms / 60_000).clamp(1, 99);
                    SendMessageW(c.auto_spin, UDM_SETPOS32, 0, min as isize);
                }
            }
            if s.last != self.shown.last {
                set_text(c.last, &s.last);
            }
        }
        self.shown = s;
    }

    /// Read the mic level from Windows (unless the user is moving the slider).
    fn refresh_mic(&mut self) {
        self.refresh_volume();
        if self.mic_touched.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        if self.mic.is_none() {
            self.mic = Endpoint::mic().ok();
        }
        let c = self.ctl;
        let level = self.mic.as_ref().map(|m| (m.level(), m.db()));
        unsafe {
            match level {
                Some((Ok(l), db)) => {
                    enable(c.mic, true);
                    SendMessageW(c.mic, TBM_SETPOS, 1, (l * 100.0).round() as isize);
                    set_text(c.mic_val, &mic_label(l, db.ok()));
                }
                _ => {
                    self.mic = None; // endpoint gone; look again next time
                    enable(c.mic, false);
                    set_text(c.mic_val, "n/a");
                }
            }
        }
    }

    /// Windows-only headsets: the brightness row shows the playback volume instead.
    fn refresh_volume(&mut self) {
        if profile::active().driver != Driver::Windows {
            return;
        }
        if self.speaker.is_none() {
            self.speaker = Endpoint::speaker().ok();
        }
        let c = self.ctl;
        let level = self.speaker.as_ref().map(Endpoint::level);
        unsafe {
            match level {
                Some(Ok(l)) => {
                    enable(c.bright, true);
                    SendMessageW(c.bright, TBM_SETPOS, 1, (l * 100.0).round() as isize);
                    set_text(c.bright_val, &format!("{:.0}%", l * 100.0));
                }
                _ => {
                    self.speaker = None; // endpoint gone; look again next time
                    enable(c.bright, false);
                    set_text(c.bright_val, "n/a");
                }
            }
        }
    }

    /// Show the controls that the headset in use has; grey out or hide the rest.
    fn apply_profile(&mut self) {
        let p = profile::active();
        let hs80 = p.driver == Driver::Hs80;
        let title = if hs80 { "Spectrum \u{2013} HS80".to_string() } else { format!("Spectrum \u{2013} {}", p.name) };
        unsafe {
            set_text(self.hwnd, &title);
            let item = |id: u16| GetDlgItem(self.hwnd, id as i32);
            set_text(item(ID_LIGHT_GROUP), if hs80 { "Logo lighting" } else { "Headset volume" });
            set_text(item(ID_BRIGHT_LABEL), if hs80 { "Brightness" } else { "Volume" });
            for id in [ID_CUSTOM, ID_SWATCH, ID_CHOOSE] {
                ShowWindow(item(id), if hs80 { SW_SHOW } else { SW_HIDE });
            }
            let hs80_only = [
                ID_ALERT_CHK, ID_ALERT_LOW, ID_ALERT_LOW_SPIN, ID_ALERT_CRIT, ID_ALERT_CRIT_SPIN, ID_ALERT_APPLY,
                ID_WHEEL_CHK, ID_WHEEL_APPLY,
            ];
            for id in hs80_only.into_iter().chain(ID_KIND) {
                enable(item(id), hs80);
            }
            if hs80 {
                self.update_arg_enabled();
            } else {
                for id in ID_ARG.into_iter().chain([ID_AUTO_CHK, ID_AUTO_EDIT, ID_AUTO_SPIN, ID_AUTO_APPLY]) {
                    enable(item(id), false);
                }
                SendMessageW(self.ctl.bright, TBM_SETPOS, 1, 0);
                set_text(self.ctl.bright_val, "");
            }
        }
    }

    /// Switch to the headset picked in the menu.
    fn change_headset(&mut self, p: Profile) {
        if p == profile::active() {
            return;
        }
        let name = p.name.clone();
        if let Err(e) = profile::choose(p.clone()) {
            log(&e);
            unsafe { set_text(self.ctl.last, &e) };
            return;
        }
        self.mic = None;
        self.speaker = None;
        self.mic_touched = None;
        self.shown = Status::default();
        self.send(Cmd::SetProfile(p));
        self.apply_profile();
        self.refresh_mic();
        unsafe { set_text(self.ctl.last, &format!("Now using {name}.")) };
    }

    fn volume_changed(&mut self) {
        let pos = unsafe { SendMessageW(self.ctl.bright, TBM_GETPOS, 0, 0) } as f32 / 100.0;
        unsafe { set_text(self.ctl.bright_val, &format!("{:.0}%", pos * 100.0)) };
        if let Some(Err(e)) = self.speaker.as_ref().map(|s| s.set_level(pos)) {
            unsafe { set_text(self.ctl.last, &format!("volume not set: {e}")) };
            self.speaker = None;
        }
    }

    fn mic_changed(&mut self) {
        let pos = unsafe { SendMessageW(self.ctl.mic, TBM_GETPOS, 0, 0) } as f32 / 100.0;
        self.mic_touched = Some(Instant::now());
        if let Some(m) = &self.mic {
            let r = m.set_level(pos);
            let db = m.db().ok();
            unsafe { set_text(self.ctl.mic_val, &mic_label(pos, db)) };
            if let Err(e) = r {
                unsafe { set_text(self.ctl.last, &format!("mic volume not set: {e}")) };
                self.mic = None;
            }
        }
    }

    fn update_arg_enabled(&self) {
        for i in 0..3 {
            let k = unsafe { SendMessageW(self.ctl.kind[i], CB_GETCURSEL_, 0, 0) } as usize;
            let word = KINDS.get(k).map(|k| k.0).unwrap_or("none");
            unsafe { enable(self.ctl.arg[i], word == "hotkey" || word == "launch") };
        }
    }

    fn fill_wheel(&self) {
        let a = &self.settings.actions;
        for (i, act) in [&a.short, &a.long, &a.double].into_iter().enumerate() {
            unsafe {
                SendMessageW(self.ctl.kind[i], CB_SETCURSEL_, act.kind_index(), 0);
                set_text(self.ctl.arg[i], &act.argument());
            }
        }
        self.update_arg_enabled();
    }

    /// Read the three wheel rows; on success save and send them.
    fn apply_wheel(&mut self) {
        let mut acts: Vec<Action> = Vec::new();
        let names = ["Short", "Long", "Double"];
        for i in 0..3 {
            let k = unsafe { SendMessageW(self.ctl.kind[i], CB_GETCURSEL_, 0, 0) } as usize;
            let word = KINDS.get(k).map(|k| k.0).unwrap_or("none");
            let arg = unsafe { get_text(self.ctl.arg[i]) };
            let text = if word == "hotkey" || word == "launch" { format!("{word} {}", arg.trim()) } else { word.to_string() };
            match parse_action(&text) {
                Ok(a) => acts.push(a),
                Err(e) => {
                    unsafe { set_text(self.ctl.wheel_msg, &format!("{}: {e}", names[i])) };
                    return;
                }
            }
        }
        let mut it = acts.into_iter();
        self.settings.actions = Actions { short: it.next().unwrap(), long: it.next().unwrap(), double: it.next().unwrap() };
        self.save();
        self.send_wheel();
        let warn = [&self.settings.actions.short, &self.settings.actions.long, &self.settings.actions.double]
            .iter()
            .any(|a| matches!(a, Action::Hotkey(k) if k.contains(&0x11) && k.contains(&0x12)));
        let msg = if warn { "Saved. Note: ctrl+alt combinations act as AltGr and may type characters." } else { "Saved." };
        unsafe { set_text(self.ctl.wheel_msg, msg) };
    }

    fn apply_auto_off(&mut self, on: bool) {
        let mut err = 0i32;
        let min = unsafe { SendMessageW(self.ctl.auto_spin, UDM_GETPOS32, 0, &mut err as *mut i32 as isize) } as u32;
        let min = min.clamp(1, 99);
        self.send(Cmd::SetAutoOff(on.then_some(min)));
    }
}

fn mic_label(level: f32, db: Option<f32>) -> String {
    match db {
        Some(db) => format!("{:.0}%  ({db:.0} dB)", level * 100.0),
        None => format!("{:.0}%", level * 100.0),
    }
}

// ---------------------------------------------------------------------------------------------- window

unsafe fn child(parent: HWND, font: HFONT, class: PCWSTR, text: &str, style: u32, rect: (i32, i32, i32, i32), id: u16) -> HWND {
    let t = wide(text);
    let (x, y, w, h) = rect;
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            class,
            t.as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            scale(x),
            scale(y),
            scale(w),
            scale(h),
            parent,
            id as usize as HMENU,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
        hwnd
    }
}

unsafe fn ui_font() -> HFONT {
    unsafe {
        let mut m: NONCLIENTMETRICSW = std::mem::zeroed();
        m.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
        if SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, m.cbSize, &mut m as *mut _ as *mut _, 0) != 0 {
            CreateFontIndirectW(&m.lfMessageFont)
        } else {
            GetStockObject(DEFAULT_GUI_FONT) as HFONT
        }
    }
}

const CLIENT_W: i32 = 460;
const CLIENT_H: i32 = 684;

unsafe fn build_controls(hwnd: HWND) -> Ctls {
    unsafe {
        let f = ui_font();
        let st = |text: &str, r| child(hwnd, f, w!("STATIC"), text, 0, r, 0);
        let group = |text: &str, r| child(hwnd, f, w!("BUTTON"), text, BS_GROUPBOX as u32, r, 0);
        let check = |text: &str, r, id| child(hwnd, f, w!("BUTTON"), text, BS_AUTOCHECKBOX as u32 | WS_TABSTOP, r, id);
        let button = |text: &str, r, id| child(hwnd, f, w!("BUTTON"), text, BS_PUSHBUTTON as u32 | WS_TABSTOP, r, id);
        let slider = |r, id| child(hwnd, f, TRACKBAR_CLASSW, "", TBS_NOTICKS | WS_TABSTOP, r, id);
        let edit = |r, id, extra: u32| {
            let h = child(hwnd, f, w!("EDIT"), "", ES_AUTOHSCROLL as u32 | WS_TABSTOP | extra, r, id);
            SetWindowLongPtrW(h, GWL_EXSTYLE, WS_EX_CLIENTEDGE as isize);
            SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
            h
        };

        let status = st("Starting…", (12, 10, 436, 38));

        child(hwnd, f, w!("BUTTON"), "Logo lighting", BS_GROUPBOX as u32, (12, 52, 436, 92), ID_LIGHT_GROUP);
        let custom = check("Custom logo colour", (24, 74, 160, 22), ID_CUSTOM);
        let swatch = child(hwnd, f, w!("STATIC"), "", SS_NOTIFY_ | WS_BORDER, (190, 74, 40, 22), ID_SWATCH);
        button("Choose colour…", (240, 72, 130, 26), ID_CHOOSE);
        child(hwnd, f, w!("STATIC"), "Brightness", 0, (24, 110, 80, 20), ID_BRIGHT_LABEL);
        let bright = slider((104, 105, 250, 30), ID_BRIGHT);
        let bright_val = st("", (360, 110, 80, 20));

        group("Auto shut-off", (12, 152, 436, 58));
        let auto_chk = check("Turn off after", (24, 176, 110, 22), ID_AUTO_CHK);
        let auto_edit = edit((138, 175, 50, 24), ID_AUTO_EDIT, ES_NUMBER as u32);
        let auto_spin = child(
            hwnd,
            f,
            UPDOWN_CLASSW,
            "",
            UDS_SETBUDDYINT | UDS_ALIGNRIGHT | UDS_ARROWKEYS | UDS_AUTOBUDDY,
            (188, 175, 16, 24),
            ID_AUTO_SPIN,
        );
        SendMessageW(auto_spin, UDM_SETRANGE32, 1, 99);
        SendMessageW(auto_spin, UDM_SETPOS32, 0, 10);
        st("minutes idle", (212, 179, 140, 20));
        let auto_apply = button("Apply", (366, 174, 70, 26), ID_AUTO_APPLY);

        group("Microphone", (12, 218, 436, 84));
        st("Mic volume", (24, 242, 80, 20));
        let mic = slider((104, 237, 250, 30), ID_MIC);
        let mic_val = st("", (360, 242, 85, 20));
        st("Mute cue", (24, 276, 76, 20));
        let mute_cue = child(hwnd, f, w!("COMBOBOX"), "", CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP, (104, 272, 250, 200), ID_MUTE_CUE);
        for c in MuteCue::ALL {
            let l = wide(c.label());
            SendMessageW(mute_cue, CB_ADDSTRING_, 0, l.as_ptr() as isize);
        }
        button("Test", (366, 271, 70, 26), ID_CUE_TEST);

        group("Battery alerts", (12, 310, 436, 58));
        let alert_chk = check("Speak at", (24, 334, 76, 22), ID_ALERT_CHK);
        let spin = |x: i32, edit_id: u16, spin_id: u16| {
            let e = edit((x, 333, 48, 24), edit_id, ES_NUMBER as u32);
            let s = child(hwnd, f, UPDOWN_CLASSW, "", UDS_SETBUDDYINT | UDS_ALIGNRIGHT | UDS_ARROWKEYS, (x + 48, 333, 16, 24), spin_id);
            SendMessageW(s, UDM_SETBUDDY, e as usize, 0);
            SendMessageW(s, UDM_SETRANGE32, 1, 99);
            s
        };
        let low_spin = spin(104, ID_ALERT_LOW, ID_ALERT_LOW_SPIN);
        st("% low", (160, 337, 50, 20));
        let crit_spin = spin(212, ID_ALERT_CRIT, ID_ALERT_CRIT_SPIN);
        st("% critical", (268, 337, 80, 20));
        button("Apply", (366, 332, 70, 26), ID_ALERT_APPLY);

        // Everything below the Battery alerts group sits 92 DIP lower than in v0.2.
        const DY: i32 = 92;
        group("Wheel press", (12, 284 + DY, 436, 212));
        let wheel_chk = check("Run actions on wheel presses (holds the headset in software mode)", (24, 306 + DY, 412, 22), ID_WHEEL_CHK);
        let labels = ["Short press", "Long (hold)", "Double press"];
        let mut kind = [std::ptr::null_mut(); 3];
        let mut arg = [std::ptr::null_mut(); 3];
        for i in 0..3 {
            let y = 336 + DY + 32 * i as i32;
            st(labels[i], (24, y + 4, 76, 20));
            kind[i] = child(hwnd, f, w!("COMBOBOX"), "", CBS_DROPDOWNLIST as u32 | WS_VSCROLL | WS_TABSTOP, (104, y, 160, 240), ID_KIND[i]);
            for (_, label) in KINDS {
                let l = wide(label);
                SendMessageW(kind[i], CB_ADDSTRING_, 0, l.as_ptr() as isize);
            }
            arg[i] = edit((272, y, 164, 24), ID_ARG[i], 0);
        }
        st("Hotkey: keys joined by +, e.g. f20 or ctrl+shift+d. Keys: ctrl alt shift win,\na-z, 0-9, f1-f24. Avoid ctrl+alt (Windows treats it as AltGr).", (24, 430 + DY, 412, 32));
        let _ = button("Apply wheel actions", (24, 464 + DY, 150, 26), ID_WHEEL_APPLY);
        let wheel_msg = st("", (184, 469 + DY, 256, 20));

        let _ = button("Change headset\u{2026}", (292, 502 + DY, 156, 26), ID_HEADSET);
        let autostart = check("Start Spectrum with Windows", (12, 506 + DY, 250, 22), ID_AUTOSTART);
        let update_chk = check("Check for updates daily", (12, 534 + DY, 190, 22), ID_UPDATE_CHK);
        let _ = button("Check for updates now", (292, 532 + DY, 156, 26), ID_UPDATE_NOW);
        let last = st("", (12, 564 + DY, 436, 20));

        for s in [bright, mic] {
            SendMessageW(s, TBM_SETRANGE, 1, (100 << 16) as isize);
            SendMessageW(s, TBM_SETPAGESIZE, 0, 10);
        }

        Ctls {
            status,
            custom,
            swatch,
            bright,
            bright_val,
            auto_chk,
            auto_edit,
            auto_spin,
            auto_apply,
            mic,
            mic_val,
            mute_cue,
            alert_chk,
            low_spin,
            crit_spin,
            wheel_chk,
            kind,
            arg,
            wheel_msg,
            autostart,
            update_chk,
            last,
        }
    }
}

fn set_swatch(color: (u8, u8, u8)) {
    let b = unsafe { CreateSolidBrush(rgb(color)) };
    let old = SWATCH.with(|s| s.replace(b));
    if !old.is_null() {
        unsafe { DeleteObject(old) };
    }
}

fn show_window(hwnd: HWND) {
    with_app(|a| {
        a.refresh_mic();
        a.refresh_status();
    });
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        ShowWindow(hwnd, SW_RESTORE);
        SetForegroundWindow(hwnd);
        SetTimer(hwnd, TIMER_REFRESH, 2000, None);
    }
}

fn hide_window(hwnd: HWND) {
    unsafe {
        KillTimer(hwnd, TIMER_REFRESH);
        ShowWindow(hwnd, SW_HIDE);
    }
}

fn choose_color(hwnd: HWND) {
    // ChooseColorW runs a modal loop: do it outside the APP borrow.
    let Some((start, mut custom)) = with_app(|a| (a.settings.color, a.custom_colors)) else { return };
    let mut cc: CHOOSECOLORW = unsafe { std::mem::zeroed() };
    cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
    cc.hwndOwner = hwnd;
    cc.rgbResult = rgb(start);
    cc.lpCustColors = custom.as_mut_ptr();
    cc.Flags = CC_RGBINIT | CC_FULLOPEN;
    if unsafe { ChooseColorW(&mut cc) } == 0 {
        return;
    }
    let v = cc.rgbResult;
    let color = ((v & 0xff) as u8, ((v >> 8) & 0xff) as u8, ((v >> 16) & 0xff) as u8);
    set_swatch(color);
    with_app(|a| {
        a.custom_colors = custom;
        a.settings.color = color;
        a.settings.custom_color = true;
        unsafe {
            set_check(a.ctl.custom, true);
            InvalidateRect(a.ctl.swatch, std::ptr::null(), 1);
        }
        a.save();
        a.send_color();
        a.icon_key = None;
        a.refresh_status();
    });
}

// ---- update check (see update.rs) ----

/// A check is running (one at a time).
static CHECKING: AtomicBool = AtomicBool::new(false);
/// The finished check, waiting for the UI thread: (asked for by the user, result).
static CHECK_RESULT: std::sync::Mutex<Option<(bool, Outcome)>> = std::sync::Mutex::new(None);

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Ask GitHub on a background thread; the answer comes back as WM_APP_UPDATE.
fn start_update_check(hwnd: HWND, manual: bool) {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    if manual {
        with_app(|a| unsafe { set_text(a.ctl.last, "Checking for updates…") });
    }
    let h = hwnd as isize;
    std::thread::spawn(move || {
        let outcome = update::check(env!("CARGO_PKG_VERSION"));
        if let Ok(mut r) = CHECK_RESULT.lock() {
            *r = Some((manual, outcome));
        }
        unsafe { PostMessageW(h as HWND, WM_APP_UPDATE, 0, 0) };
    });
}

fn open_url(hwnd: HWND, url: &str) {
    let u = wide(url);
    unsafe { ShellExecuteW(hwnd, w!("open"), u.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
}

fn message_box(hwnd: HWND, text: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide("Spectrum – updates"));
    unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags) }
}

/// Show a "new version" balloon from the tray icon.
fn tray_balloon(hwnd: HWND, title: &str, text: &str) {
    let mut d = tray_data(hwnd);
    d.uFlags = NIF_INFO;
    d.dwInfoFlags = NIIF_INFO;
    for (dst, src) in [(&mut d.szInfoTitle[..], title), (&mut d.szInfo[..], text)] {
        let v: Vec<u16> = src.encode_utf16().take(dst.len() - 1).collect();
        dst[..v.len()].copy_from_slice(&v);
    }
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) };
}

/// The UI thread's side of a finished check.
fn update_finished(hwnd: HWND) {
    CHECKING.store(false, Ordering::SeqCst);
    let Some((manual, outcome)) = CHECK_RESULT.lock().ok().and_then(|mut r| r.take()) else { return };
    let current = env!("CARGO_PKG_VERSION");
    let note = match &outcome {
        Outcome::Newer(r) => format!("Update available: {}", r.tag),
        Outcome::Current(_) => format!("Spectrum {current} is up to date"),
        Outcome::Failed(e) => format!("Update check failed: {e}"),
    };
    log(&note);
    with_app(|a| {
        if let Outcome::Newer(r) = &outcome {
            a.update = Some(r.clone());
        }
        if !manual {
            a.settings.update_last = now_secs();
            a.save();
        }
        unsafe { set_text(a.ctl.last, &note) };
    });
    match outcome {
        Outcome::Newer(r) if manual => {
            let text = format!("Spectrum {} is available (you have {current}).\n\nOpen the download page?", r.tag);
            if message_box(hwnd, &text, MB_YESNO | MB_ICONINFORMATION) == IDYES {
                open_url(hwnd, &r.url);
            }
        }
        Outcome::Newer(r) => {
            tray_balloon(hwnd, "Spectrum update available", &format!("Version {} is out (you have {current}). Click to open the download page.", r.tag));
        }
        Outcome::Current(_) if manual => {
            message_box(hwnd, &format!("You have the latest version (Spectrum {current})."), MB_OK | MB_ICONINFORMATION);
        }
        Outcome::Failed(e) if manual => {
            message_box(hwnd, &format!("Could not check for updates.\n\n{e}"), MB_OK | MB_ICONWARNING);
        }
        _ => {}
    }
}

/// Hourly timer: run the automatic check when it is turned on and a day has passed.
fn update_tick(hwnd: HWND) {
    let due = with_app(|a| a.settings.update_check && now_secs().saturating_sub(a.settings.update_last) >= 24 * 3600).unwrap_or(false);
    if due {
        start_update_check(hwnd, false);
    }
}

/// The "Change headset" menu: the HS80, then every other headset Windows can see now.
fn headset_menu(hwnd: HWND) {
    let found = audio::headsets().unwrap_or_else(|e| {
        log(&e);
        Vec::new()
    });
    let current = profile::active();
    let mut choices = vec![Profile::hs80()];
    choices.extend(found);
    // The menu runs a modal loop: outside the APP borrow.
    let picked = unsafe {
        let m = CreatePopupMenu();
        for (i, p) in choices.iter().enumerate() {
            let text = match p.driver {
                Driver::Hs80 => format!("{} (full support)", p.name),
                Driver::Windows if p.mic.is_empty() => format!("{} (no microphone)", p.speaker),
                Driver::Windows => p.speaker.clone(),
            };
            let t = wide(&text.replace('&', "&&"));
            let checked = if p.driver == current.driver && p.speaker == current.speaker { MF_CHECKED } else { 0 };
            AppendMenuW(m, MF_STRING | checked, IDM_HEADSET_FIRST + i, t.as_ptr());
            if i == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, std::ptr::null());
            }
        }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
        DestroyMenu(m);
        (cmd as usize).checked_sub(IDM_HEADSET_FIRST)
    };
    if let Some(p) = picked.and_then(|i| choices.into_iter().nth(i)) {
        with_app(|a| a.change_headset(p));
    }
}

fn report_box(hwnd: HWND, text: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide("Spectrum \u{2013} headset report"));
    unsafe { MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), flags | MB_SETFOREGROUND) }
}

/// Walk the owner of a headset through its controls while listening (report.rs), then save and show the report.
fn headset_report(hwnd: HWND) {
    // The boxes run modal loops, so the tray menu could start a second report.
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Err(e) = run_report(hwnd) {
        log(&format!("headset report: {e}"));
        report_box(hwnd, &e, MB_OK | MB_ICONWARNING);
    }
    BUSY.store(false, Ordering::SeqCst);
}

fn run_report(hwnd: HWND) -> Result<(), String> {
    let api = hidapi::HidApi::new().map_err(|e| format!("HID error: {e}"))?;
    let found = report::candidates(&api);
    if found.is_empty() {
        return Err("No headset with its own USB controls was found. Plug in the headset or its dongle (a 3.5 mm or Bluetooth connection has nothing to listen to).".into());
    }
    let picked = unsafe {
        let m = CreatePopupMenu();
        let title = wide("Which one is the headset?");
        AppendMenuW(m, MF_STRING | MF_GRAYED, 0, title.as_ptr());
        for (i, c) in found.iter().enumerate() {
            let t = wide(&format!("{} ({})", c.name, c.brand.unwrap_or("other maker")).replace('&', "&&"));
            AppendMenuW(m, MF_STRING, i + 1, t.as_ptr());
        }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
        DestroyMenu(m);
        (cmd as usize).checked_sub(1)
    };
    let Some(headset) = picked.and_then(|i| found.get(i)) else { return Ok(()) };
    let intro = "This records what your headset sends while you use its controls. Nothing is sent to the headset.\n\n\
                 Close the maker's app first (Synapse, GG, G HUB, iCUE or NGENUITY).\n\n\
                 For each step, do what it says and then press OK. Cancel stops early.";
    if report_box(hwnd, intro, MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
        return Ok(());
    }
    let mut session = report::Session::start(&api, headset)?;
    for (i, (title, ask)) in report::STEPS.iter().enumerate() {
        let text = format!("Step {} of {}\n\n{ask}\n\nPress OK when done.", i + 1, report::STEPS.len());
        let answer = report_box(hwnd, &text, MB_OKCANCEL);
        session.step(title);
        if answer != IDOK {
            break;
        }
    }
    let file = config::dir().join("headset-report.txt");
    std::fs::create_dir_all(config::dir()).map_err(|e| e.to_string())?;
    std::fs::write(&file, session.text().replace('\n', "\r\n")).map_err(|e| format!("could not write {}: {e}", file.display()))?;
    report_box(
        hwnd,
        &format!("Saved to {}\n\nRead it through before sending it: it lists the names of your audio devices.", file.display()),
        MB_OK | MB_ICONINFORMATION,
    );
    let arg = wide(&format!("\"{}\"", file.display()));
    unsafe { ShellExecuteW(hwnd, w!("open"), w!("notepad.exe"), arg.as_ptr(), std::ptr::null(), SW_SHOWNORMAL) };
    Ok(())
}

fn tray_menu(hwnd: HWND) {
    let Some((s, wheel_on, color_on, newer)) = with_app(|a| {
        (a.status.lock().map(|s| s.clone()).unwrap_or_default(), a.settings.wheel_enabled, a.settings.custom_color, a.update.clone())
    }) else {
        return;
    };
    unsafe {
        let m = CreatePopupMenu();
        let add = |flags: u32, id: usize, text: &str| {
            let t = wide(text);
            AppendMenuW(m, flags, id, t.as_ptr());
        };
        let head = match (&s.link, battery_text(&s)) {
            (Link::Connected, Some(b)) => b,
            _ => link_text(&s),
        };
        add(MF_STRING | MF_GRAYED, 0, &head);
        if let (Link::Connected, Some(mt)) = (&s.link, mic_text(&s)) {
            add(MF_STRING | MF_GRAYED, 0, mt);
        }
        add(MF_SEPARATOR, 0, "");
        add(MF_STRING, IDM_SETTINGS, "Settings…");
        let hs80_only = if profile::active().driver == Driver::Hs80 { 0 } else { MF_GRAYED };
        add(MF_STRING | hs80_only | if wheel_on { MF_CHECKED } else { 0 }, IDM_WHEEL, "Wheel press actions");
        add(MF_STRING | hs80_only | if color_on { MF_CHECKED } else { 0 }, IDM_COLOR, "Custom logo colour");
        add(MF_SEPARATOR, 0, "");
        if let Some(r) = &newer {
            add(MF_STRING, IDM_GET, &format!("Update available: {} – download", r.tag));
        }
        add(MF_STRING, IDM_REPORT, "Headset report…");
        add(MF_STRING, IDM_UPDATE, "Check for updates…");
        add(MF_STRING, IDM_QUIT, "Quit Spectrum");
        SetMenuDefaultItem(m, IDM_SETTINGS as u32, 0);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(m);
        match cmd as usize {
            IDM_SETTINGS => show_window(hwnd),
            IDM_WHEEL => {
                with_app(|a| {
                    a.settings.wheel_enabled = !a.settings.wheel_enabled;
                    set_check(a.ctl.wheel_chk, a.settings.wheel_enabled);
                    a.save();
                    a.send_wheel();
                });
            }
            IDM_COLOR => {
                with_app(|a| {
                    a.settings.custom_color = !a.settings.custom_color;
                    set_check(a.ctl.custom, a.settings.custom_color);
                    a.save();
                    a.send_color();
                    a.refresh_status();
                });
            }
            IDM_REPORT => headset_report(hwnd),
            IDM_UPDATE => start_update_check(hwnd, true),
            IDM_GET => {
                if let Some(r) = with_app(|a| a.update.clone()).flatten() {
                    open_url(hwnd, &r.url);
                }
            }
            IDM_QUIT => quit(hwnd),
            _ => {}
        }
    }
}

/// Stop the worker (it restores hardware mode), remove the tray icon and end the message loop.
fn quit(hwnd: HWND) {
    let handle = with_app(|a| {
        a.send(Cmd::Quit);
        a.worker.take()
    })
    .flatten();
    if let Some(h) = handle {
        let _ = h.join();
    }
    tray_remove(hwnd);
    unsafe { DestroyWindow(hwnd) };
}

fn on_command(hwnd: HWND, id: u16, code: u32) {
    match (id, code) {
        (ID_HEADSET, BN_CLICKED_) => headset_menu(hwnd),
        (ID_CHOOSE, BN_CLICKED_) => choose_color(hwnd),
        (ID_SWATCH, STN_CLICKED_) => choose_color(hwnd),
        (ID_CUSTOM, BN_CLICKED_) => {
            with_app(|a| {
                a.settings.custom_color = unsafe { checked(a.ctl.custom) };
                a.save();
                a.send_color();
                a.refresh_status();
            });
        }
        (ID_AUTO_CHK, BN_CLICKED_) => {
            with_app(|a| a.apply_auto_off(unsafe { checked(a.ctl.auto_chk) }));
        }
        (ID_AUTO_APPLY, BN_CLICKED_) => {
            with_app(|a| {
                unsafe { set_check(a.ctl.auto_chk, true) };
                a.apply_auto_off(true);
            });
        }
        (ID_WHEEL_CHK, BN_CLICKED_) => {
            with_app(|a| {
                a.settings.wheel_enabled = unsafe { checked(a.ctl.wheel_chk) };
                a.save();
                a.send_wheel();
            });
        }
        (ID_MUTE_CUE, CBN_SELCHANGE_) => {
            with_app(|a| {
                let i = unsafe { SendMessageW(a.ctl.mute_cue, CB_GETCURSEL_, 0, 0) } as usize;
                if let Some(c) = MuteCue::ALL.get(i) {
                    a.settings.mute_cue = *c;
                    a.save();
                    a.send_cues();
                }
            });
        }
        (ID_CUE_TEST, BN_CLICKED_) => {
            // Plays the selected mute cue now, whatever the mode (so it can be heard even without a boom flip).
            with_app(|a| match a.settings.mute_cue {
                MuteCue::Off => unsafe { set_text(a.ctl.last, "Mute cue is off.") },
                MuteCue::Tone => cue::play_mute_tone(true),
                MuteCue::Voice => cue::play_voice(Voice::MicOff),
            });
        }
        (ID_ALERT_CHK, BN_CLICKED_) => {
            with_app(|a| {
                a.settings.battery_alerts = unsafe { checked(a.ctl.alert_chk) };
                a.save();
                a.send_cues();
            });
        }
        (ID_ALERT_APPLY, BN_CLICKED_) => {
            with_app(|a| a.apply_alerts());
        }
        (ID_WHEEL_APPLY, BN_CLICKED_) => {
            with_app(|a| a.apply_wheel());
        }
        (k, CBN_SELCHANGE_) if ID_KIND.contains(&k) => {
            with_app(|a| a.update_arg_enabled());
        }
        (ID_UPDATE_CHK, BN_CLICKED_) => {
            with_app(|a| {
                a.settings.update_check = unsafe { checked(a.ctl.update_chk) };
                a.save();
            });
            update_tick(hwnd);
        }
        (ID_UPDATE_NOW, BN_CLICKED_) => start_update_check(hwnd, true),
        (ID_AUTOSTART, BN_CLICKED_) => {
            with_app(|a| {
                let on = unsafe { checked(a.ctl.autostart) };
                if let Err(e) = config::set_autostart(on) {
                    unsafe {
                        set_check(a.ctl.autostart, !on);
                        set_text(a.ctl.last, &format!("Start with Windows not changed: {e}"));
                    }
                }
            });
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_APP_TRAY => {
                match (lp & 0xffff) as u32 {
                    NIN_BALLOONUSERCLICK_ => {
                        if let Some(r) = with_app(|a| a.update.clone()).flatten() {
                            open_url(hwnd, &r.url);
                        }
                    }
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => show_window(hwnd),
                    WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(hwnd),
                    _ => {}
                }
                0
            }
            WM_APP_STATUS => {
                PENDING.store(false, Ordering::Relaxed);
                with_app(|a| a.refresh_status());
                0
            }
            WM_APP_SHOW => {
                show_window(hwnd);
                0
            }
            WM_APP_QUIT => {
                quit(hwnd);
                0
            }
            WM_APP_UPDATE => {
                update_finished(hwnd);
                0
            }
            WM_TIMER if wp == TIMER_UPDATE => {
                // First tick comes 45 s after start; after that, hourly.
                SetTimer(hwnd, TIMER_UPDATE, 3_600_000, None);
                update_tick(hwnd);
                0
            }
            WM_TIMER if wp == TIMER_REFRESH => {
                with_app(|a| {
                    a.refresh_mic();
                    a.refresh_status();
                });
                0
            }
            WM_COMMAND => {
                on_command(hwnd, (wp & 0xffff) as u16, ((wp >> 16) & 0xffff) as u32);
                0
            }
            WM_HSCROLL => {
                let code = (wp & 0xffff) as u32;
                with_app(|a| {
                    let h = lp as HWND;
                    if h == a.ctl.mic {
                        a.mic_changed();
                    } else if h == a.ctl.bright && profile::active().driver == Driver::Windows {
                        a.volume_changed();
                    } else if h == a.ctl.bright {
                        let p = SendMessageW(a.ctl.bright, TBM_GETPOS, 0, 0) as u16;
                        set_text(a.ctl.bright_val, &format!("{p}%"));
                        // Write once the slider is released (or after a key press), not on every pixel.
                        if code == TB_ENDTRACK {
                            a.send(Cmd::SetBrightness(p));
                        }
                    }
                });
                0
            }
            WM_CTLCOLORSTATIC => {
                let b = SWATCH.with(|s| s.get());
                if GetDlgCtrlID(lp as HWND) == ID_SWATCH as i32 && !b.is_null() {
                    return b as LRESULT;
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_CLOSE => {
                hide_window(hwnd);
                0
            }
            WM_QUERYENDSESSION => 1,
            WM_ENDSESSION => {
                if wp != 0 {
                    log("Windows is ending the session");
                    quit(hwnd);
                }
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            m if m != 0 && m == TASKBAR_CREATED.with(|t| t.get()) => {
                // Explorer restarted: add the tray icon again.
                with_app(|a| tray_set(a.hwnd, a.icon, &a.tip, true));
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Run the tray app until the user quits.
pub fn run(force: bool) {
    unsafe {
        // One instance only: a second start opens the first one's settings window
        // (or, with --quit, tells it to quit cleanly).
        let quit_other = std::env::args().any(|a| a == "--quit");
        let mutex = CreateMutexW(std::ptr::null(), 0, w!("Local\\Spectrum.HS80.Tray"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let other = FindWindowW(CLASS, std::ptr::null());
            if !other.is_null() {
                PostMessageW(other, if quit_other { WM_APP_QUIT } else { WM_APP_SHOW }, 0, 0);
            }
            return;
        }
        if quit_other {
            return; // nothing running
        }
        let _keep = mutex;

        log(&format!("Spectrum {} starting{}", env!("CARGO_PKG_VERSION"), if force { " (--force)" } else { "" }));
        audio::com_init();
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES | ICC_UPDOWN_CLASS | ICC_STANDARD_CLASSES,
        };
        InitCommonControlsEx(&icc);
        TASKBAR_CREATED.with(|t| t.set(RegisterWindowMessageW(w!("TaskbarCreated"))));

        let hinst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: app_icon(hinst, SM_CXICON),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            lpszMenuName: std::ptr::null(),
            lpszClassName: CLASS,
            hIconSm: app_icon(hinst, SM_CXSMICON),
        };
        RegisterClassExW(&wc);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: scale(CLIENT_W), bottom: scale(CLIENT_H) };
        AdjustWindowRectEx(&mut r, style, 0, WS_EX_CONTROLPARENT);
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            CLASS,
            w!("Spectrum – HS80"),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            r.right - r.left,
            r.bottom - r.top,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            log("could not create the window");
            return;
        }
        let ctl = build_controls(hwnd);

        let settings = Settings::load();
        cue::set_voice_dir(settings.voice_dir.clone());
        if !config::path().exists() {
            if let Err(e) = settings.save() {
                log(&e);
            }
        }
        set_swatch(settings.color);
        set_check(ctl.custom, settings.custom_color);
        set_check(ctl.wheel_chk, settings.wheel_enabled);
        SendMessageW(ctl.mute_cue, CB_SETCURSEL_, MuteCue::ALL.iter().position(|c| *c == settings.mute_cue).unwrap_or(0), 0);
        set_check(ctl.alert_chk, settings.battery_alerts);
        SendMessageW(ctl.low_spin, UDM_SETPOS32, 0, settings.battery_low as isize);
        SendMessageW(ctl.crit_spin, UDM_SETPOS32, 0, settings.battery_critical as isize);
        set_check(ctl.autostart, config::autostart_enabled());
        set_check(ctl.update_chk, settings.update_check);
        for h in [ctl.bright, ctl.auto_chk, ctl.auto_edit, ctl.auto_spin, ctl.auto_apply] {
            enable(h, false);
        }

        let h = hwnd as isize;
        let notify = Box::new(move || {
            if !PENDING.swap(true, Ordering::Relaxed) {
                PostMessageW(h as HWND, WM_APP_STATUS, 0, 0);
            }
        });
        let (tx, status, worker) = worker::spawn(force, notify);

        let app = App {
            hwnd,
            ctl,
            settings,
            tx,
            status,
            worker: Some(worker),
            shown: Status::default(),
            icon: std::ptr::null_mut(),
            icon_key: None,
            tip: String::new(),
            mic: None,
            speaker: None,
            mic_touched: None,
            custom_colors: [0x00ffffff; 16],
            update: None,
        };
        let mut app = app;
        app.fill_wheel();
        app.apply_profile();
        app.send_color();
        app.send_wheel();
        app.send_cues();
        APP.with(|a| *a.borrow_mut() = Some(app));

        // Tray icon (hollow until the headset connects).
        let icon = make_icon(GetSystemMetrics(SM_CXSMICON), None);
        with_app(|a| {
            a.icon = icon;
            a.tip = tooltip_name();
            tray_set(hwnd, icon, &a.tip, true);
            a.refresh_status();
        });
        SetTimer(hwnd, TIMER_UPDATE, 45_000, None);
        if std::env::args().any(|a| a == "--show") {
            show_window(hwnd);
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        log("Spectrum stopped");
    }
}
