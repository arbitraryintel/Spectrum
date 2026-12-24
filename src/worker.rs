//! Background thread that owns the dongle: connects (refusing while iCUE runs), polls battery, holds the
//! headset in software mode when needed (wheel presses, custom colour), sends colour frames, runs wheel
//! press actions, applies settings, and restores hardware mode when it stops.

use crate::config::{MuteCue, log};
use crate::audio::{self, Endpoint};
use crate::cue::{self, Voice};
use crate::device::{self, Battery, DONGLE, Event, HEADSET, prop};
use crate::profile::{self, Driver, Profile};
use crate::wheel::{Actions, Press, PressDetector, run_action};
use hidapi::{HidApi, HidDevice};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

pub enum Cmd {
    SetBrightness(u16),
    /// None = off, Some(minutes) = on with that timeout.
    SetAutoOff(Option<u32>),
    /// None = leave the logo to the headset (white).
    SetColor(Option<(u8, u8, u8)>),
    SetWheel { enabled: bool, actions: Actions },
    /// What to play on mute / unmute while holding software mode, and the battery alert levels
    /// (low %, critical %) or None for no alerts.
    SetCues { mute: MuteCue, alerts: Option<(u8, u8)> },
    /// Switch to another headset (already saved and made active by the sender).
    SetProfile(Profile),
    Quit,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Link {
    #[default]
    Starting,
    /// iCUE or the Corsair audio service is running (process names).
    Blocked(Vec<String>),
    NoDongle(String),
    /// Dongle present, headset off or out of range.
    HeadsetOff,
    Connected,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub link: Link,
    pub battery: Option<Battery>,
    /// Percent.
    pub brightness: Option<u16>,
    /// (enabled, timeout ms).
    pub auto_off: Option<(bool, u32)>,
    pub mic_muted: Option<bool>,
    /// True while we hold the headset in software mode.
    pub software_mode: bool,
    /// Last thing that happened, for the settings window.
    pub last: String,
}

pub type Shared = Arc<Mutex<Status>>;

const BATTERY_EVERY: Duration = Duration::from_secs(30);
const MODE_CHECK_EVERY: Duration = Duration::from_secs(1);
const COLOR_EVERY: Duration = Duration::from_millis(400);
const RETRY_EVERY: Duration = Duration::from_secs(3);
const CONFLICT_CHECK_EVERY: Duration = Duration::from_secs(10);
/// How often the mute state of a Windows-only headset is read.
const MUTE_EVERY: Duration = Duration::from_millis(200);
const LONG_PRESS: Duration = Duration::from_millis(500);
const DOUBLE_GAP: Duration = Duration::from_millis(300);

struct Conn {
    cmd: HidDevice,
    events: HidDevice,
}

struct Worker {
    status: Shared,
    notify: Box<dyn Fn() + Send>,
    force: bool,
    driver: Driver,
    /// The microphone of a Windows-only headset, while it is plugged in.
    mic: Option<Endpoint>,
    api: Option<HidApi>,
    conn: Option<Conn>,
    headset_ok: bool,
    /// We put the dongle / headset in software mode and must restore it.
    dongle_sw: bool,
    holding: bool,
    lighting_open: bool,
    color: Option<(u8, u8, u8)>,
    wheel_enabled: bool,
    actions: Actions,
    mute_cue: MuteCue,
    alerts: Option<(u8, u8)>,
    /// Battery alert already given in this discharge: 0 none, 1 low, 2 critical.
    alerted: u8,
    /// Seen below 100 % since the last "Battery fully charged", so the next 100 % on the cable is announced.
    full_armed: bool,
    /// Last battery state logged, to note state values not seen before (e.g. a "full" state).
    logged_state: Option<u32>,
    detector: PressDetector,
    toggle: bool,
    last_try: Option<Instant>,
    last_mode_check: Instant,
    last_battery: Option<Instant>,
    last_color: Instant,
    last_conflict_check: Instant,
    hold_retry: Option<Instant>,
}

/// "Charging" is due: the cable was just plugged in (on battery at the last reading, charging now). The
/// first reading after start is not a change, so a headset already on the cable stays quiet.
fn plugged_in(before: Option<u32>, now: u32) -> bool {
    before == Some(device::BATTERY_DISCHARGING) && now == device::BATTERY_CHARGING
}

/// "Battery fully charged" is due: the headset reports state 3 (fully charged), or 100 % while charging,
/// after it was seen charging below 100 %. Only a real charge arms it, so a headset already full on the
/// cable when Spectrum starts, plugging in a full headset, or the level drifting 99 % <-> 100 % in state 3
/// stays quiet.
fn full_charge(armed: &mut bool, b: &Battery) -> bool {
    let full = b.state == device::BATTERY_FULL || (b.state == device::BATTERY_CHARGING && b.tenths >= 1000);
    if full {
        std::mem::take(armed)
    } else {
        if b.state == device::BATTERY_CHARGING {
            *armed = true;
        }
        false
    }
}

/// Start the worker. `notify` is called (from the worker thread) whenever the status changes.
pub fn spawn(force: bool, notify: Box<dyn Fn() + Send>) -> (mpsc::Sender<Cmd>, Shared, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let status: Shared = Arc::new(Mutex::new(Status::default()));
    let st = status.clone();
    let handle = thread::Builder::new()
        .name("spectrum-device".into())
        .spawn(move || {
            let mut w = Worker {
                status: st,
                notify,
                force,
                driver: profile::active().driver,
                mic: None,
                api: None,
                conn: None,
                headset_ok: false,
                dongle_sw: false,
                holding: false,
                lighting_open: false,
                color: None,
                wheel_enabled: false,
                actions: Actions::default(),
                mute_cue: MuteCue::Voice,
                alerts: Some((crate::config::DEFAULT_LOW, crate::config::DEFAULT_CRITICAL)),
                alerted: 0,
                full_armed: false,
                logged_state: None,
                detector: PressDetector::new(LONG_PRESS, DOUBLE_GAP, false),
                toggle: false,
                last_try: None,
                last_mode_check: Instant::now(),
                last_battery: None,
                last_color: Instant::now(),
                last_conflict_check: Instant::now(),
                hold_retry: None,
            };
            w.run(rx);
        })
        .expect("spawn worker");
    (tx, status, handle)
}

impl Worker {
    fn update(&self, f: impl FnOnce(&mut Status)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
        (self.notify)();
    }

    fn note(&self, msg: impl Into<String>) {
        let msg = msg.into();
        log(&msg);
        self.update(|s| s.last = msg);
    }

    fn want_hold(&self) -> bool {
        self.wheel_enabled || self.color.is_some()
    }

    fn run(&mut self, rx: mpsc::Receiver<Cmd>) {
        log("worker started");
        audio::com_init();
        loop {
            // Commands. While disconnected, wait on the channel instead of spinning.
            let wait = if self.conn.is_none() { MUTE_EVERY } else { Duration::ZERO };
            let first = if wait.is_zero() { rx.try_recv().ok() } else { rx.recv_timeout(wait).ok() };
            let mut cmds: Vec<Cmd> = first.into_iter().collect();
            while let Ok(c) = rx.try_recv() {
                cmds.push(c);
            }
            let mut quit = false;
            for c in cmds {
                match c {
                    Cmd::Quit => quit = true,
                    other => self.handle(other),
                }
            }
            if quit {
                self.release();
                log("worker stopped");
                return;
            }

            if self.driver == Driver::Windows {
                self.watch_windows();
                continue;
            }
            if self.conn.is_none() {
                self.try_connect();
                continue;
            }
            self.tick();
        }
    }

    /// A headset known only to Windows: no HID traffic, just follow its mic mute and whether it is there.
    fn watch_windows(&mut self) {
        // Looked up again every few seconds, so an unplugged headset is noticed.
        if self.last_try.is_none_or(|t| t.elapsed() >= RETRY_EVERY) {
            self.last_try = Some(Instant::now());
            self.mic = Endpoint::mic().ok();
            // No mic (or it is unplugged): the headset counts as there if its playback device is.
            let link = if self.mic.is_some() || Endpoint::speaker().is_ok() {
                Link::Connected
            } else {
                Link::NoDongle("Headset not found".into())
            };
            if self.status.lock().map(|s| s.link != link).unwrap_or(true) {
                self.update(|s| s.link = link);
            }
        }
        let Some(mic) = self.mic.as_ref() else { return };
        match mic.muted() {
            Ok(m) => {
                let before = self.status.lock().ok().and_then(|s| s.mic_muted);
                if before != Some(m) {
                    // The first reading is the starting state, not a change.
                    if before.is_some() {
                        log(if m { "microphone muted" } else { "microphone unmuted" });
                        self.play_mute_cue(m);
                    }
                    self.update(|s| s.mic_muted = Some(m));
                }
            }
            Err(e) => {
                log(&format!("microphone lost: {e}"));
                self.mic = None;
                self.update(|s| s.mic_muted = None);
            }
        }
    }

    fn play_mute_cue(&self, muted: bool) {
        match self.mute_cue {
            MuteCue::Off => {}
            MuteCue::Tone => cue::play_mute_tone(muted),
            MuteCue::Voice => cue::play_voice(if muted { Voice::MicOff } else { Voice::MicOn }),
        }
    }

    fn try_connect(&mut self) {
        if self.last_try.is_some_and(|t| t.elapsed() < RETRY_EVERY) {
            return;
        }
        self.last_try = Some(Instant::now());
        let conflicts = device::running_conflicts();
        if !conflicts.is_empty() && !self.force {
            let changed = self.status.lock().map(|s| s.link != Link::Blocked(conflicts.clone())).unwrap_or(true);
            if changed {
                log(&format!("waiting: conflicting programs running: {}", conflicts.join(", ")));
                self.update(|s| {
                    s.link = Link::Blocked(conflicts);
                    s.battery = None;
                });
            }
            return;
        }
        let api = match self.api.as_mut() {
            Some(api) => {
                let _ = api.refresh_devices();
                api
            }
            None => match HidApi::new() {
                Ok(a) => self.api.insert(a),
                Err(e) => {
                    self.update(|s| s.link = Link::NoDongle(format!("HID error: {e}")));
                    return;
                }
            },
        };
        let conn = device::open_command(api).and_then(|cmd| device::open_events(api).map(|events| Conn { cmd, events }));
        match conn {
            Ok(c) => {
                log("dongle connected");
                // v0.2 put the dongle in software mode too (its light goes off). If an earlier run left it
                // there, put it back in hardware mode.
                if let Ok(r) = device::transact(&c.cmd, &[0x02, DONGLE, 0x02, prop::MODE]) {
                    if r[3] == 0 && r[4] == device::MODE_SOFTWARE {
                        match device::set_mode(&c.cmd, DONGLE, false) {
                            Ok(()) => log("dongle was left in software mode; restored hardware mode"),
                            Err(e) => log(&format!("dongle hardware mode failed: {e}")),
                        }
                    }
                }
                self.conn = Some(c);
                self.headset_ok = false;
                self.holding = false;
                self.dongle_sw = false;
                self.lighting_open = false;
                self.last_battery = None;
                self.last_mode_check = Instant::now() - MODE_CHECK_EVERY;
                self.update(|s| s.link = Link::HeadsetOff);
            }
            Err(e) => {
                let changed = self.status.lock().map(|s| s.link != Link::NoDongle(e.clone())).unwrap_or(true);
                if changed {
                    log(&e);
                    self.update(|s| {
                        s.link = Link::NoDongle(e);
                        s.battery = None;
                    });
                }
            }
        }
    }

    /// The dongle went away (write/read error): drop the connection and retry later.
    fn lost_dongle(&mut self, why: &str) {
        log(&format!("dongle lost: {why}"));
        self.conn = None;
        self.headset_ok = false;
        self.holding = false;
        self.dongle_sw = false;
        self.lighting_open = false;
        self.last_try = None;
        self.update(|s| {
            s.link = Link::NoDongle("Dongle not found".into());
            s.battery = None;
            s.software_mode = false;
            // Unknown from here on: a stale value would silence the next flip to the same position.
            s.mic_muted = None;
        });
    }

    fn lost_headset(&mut self) {
        if self.headset_ok {
            log("headset not responding (off or out of range)");
        }
        self.headset_ok = false;
        self.holding = false;
        self.lighting_open = false;
        self.update(|s| {
            s.link = Link::HeadsetOff;
            s.battery = None;
            s.software_mode = false;
            s.mic_muted = None;
        });
    }

    fn tick(&mut self) {
        // Events (20 ms timeout paces the loop).
        let mut buf = [0u8; 64];
        let read = self.conn.as_ref().map(|c| c.events.read_timeout(&mut buf, 20));
        match read {
            Some(Ok(n)) if n > 0 => {
                if let Some(ev) = device::parse_event(&buf[..n]) {
                    self.on_event(ev);
                }
            }
            Some(Err(e)) => return self.lost_dongle(&format!("event read: {e}")),
            _ => {}
        }
        if let Some(p) = self.detector.tick() {
            self.on_press(p);
        }

        // iCUE (or its services) started while we are connected: hand the dongle back and wait.
        if !self.force && self.last_conflict_check.elapsed() >= CONFLICT_CHECK_EVERY {
            self.last_conflict_check = Instant::now();
            let conflicts = device::running_conflicts();
            if !conflicts.is_empty() {
                log(&format!("conflicting programs started ({}); releasing the headset", conflicts.join(", ")));
                self.release();
                self.lost_dongle("iCUE started");
                self.update(|s| s.link = Link::Blocked(conflicts));
                return;
            }
        }

        // Headset presence and software mode, about once a second.
        if self.last_mode_check.elapsed() >= MODE_CHECK_EVERY {
            self.last_mode_check = Instant::now();
            self.check_headset();
        }
        if self.conn.is_none() {
            return;
        }

        // Hold or release software mode when the wanted state changes.
        // (At most once a second, so a rejected mode SET is not retried in a tight loop.)
        if self.headset_ok
            && self.want_hold() != self.holding
            && self.hold_retry.is_none_or(|t| t.elapsed() >= MODE_CHECK_EVERY)
        {
            self.hold_retry = Some(Instant::now());
            if self.want_hold() { self.enter_software() } else { self.leave_software() }
        }

        // Colour keep-alive frames.
        if let (true, Some((r, g, b))) = (self.headset_ok && self.holding, self.color) {
            if self.last_color.elapsed() >= COLOR_EVERY {
                self.last_color = Instant::now();
                if !self.lighting_open {
                    match device::open_lighting(&self.conn.as_ref().unwrap().cmd) {
                        Ok(_) => self.lighting_open = true,
                        Err(e) => log(&format!("open lighting failed: {e}")),
                    }
                }
                self.toggle = !self.toggle;
                let frame = device::color_frame(r, g, b, self.toggle);
                let c = &self.conn.as_ref().unwrap().cmd;
                if let Err(e) = c.write(&frame) {
                    return self.lost_dongle(&format!("colour write: {e}"));
                }
                // Drain the status reply so the input queue doesn't fill.
                let mut rb = [0u8; 64];
                let _ = c.read_timeout(&mut rb, 30);
            }
        }

        // Battery.
        if self.headset_ok && self.last_battery.is_none_or(|t| t.elapsed() >= BATTERY_EVERY) {
            self.read_battery();
        }
    }

    fn check_headset(&mut self) {
        let Some(c) = self.conn.as_ref() else { return };
        match device::transact(&c.cmd, &[0x02, HEADSET, 0x02, prop::MODE]) {
            Ok(r) if r[3] == 0 => {
                if !self.headset_ok {
                    self.headset_ok = true;
                    log("headset connected");
                    if self.want_hold() {
                        self.enter_software();
                    }
                    self.read_all();
                    self.update(|s| s.link = Link::Connected);
                } else if self.holding && r[4] != device::MODE_SOFTWARE {
                    log(&format!("headset left software mode (value {}); setting it again", r[4]));
                    self.enter_software();
                }
            }
            // A write/read error means the dongle itself is gone (unplugged).
            Err(e) if e.starts_with("write error") || e.starts_with("read error") => self.lost_dongle(&e),
            // Otherwise the dongle answered but the headset did not: off or out of range.
            Ok(_) | Err(_) => {
                if self.headset_ok {
                    self.lost_headset();
                }
            }
        }
    }

    /// Only the headset goes into software mode: that is enough for wheel presses and colour (user test
    /// 2026-12-18), and leaving the dongle in hardware mode keeps its status light on.
    fn enter_software(&mut self) {
        let Some(c) = self.conn.as_ref() else { return };
        match device::set_mode(&c.cmd, HEADSET, true) {
            Ok(()) => {
                if !self.holding {
                    log("holding software mode");
                }
                self.holding = true;
                // The lighting handle may not survive a mode change: open it again before the next frame.
                self.lighting_open = false;
                self.update(|s| s.software_mode = true);
            }
            Err(e) => log(&format!("headset software mode failed: {e}")),
        }
    }

    fn leave_software(&mut self) {
        if let Some(c) = self.conn.as_ref() {
            if let Err(e) = device::set_mode(&c.cmd, HEADSET, false) {
                log(&format!("headset hardware mode failed: {e}"));
            }
            if self.dongle_sw {
                if let Err(e) = device::set_mode(&c.cmd, DONGLE, false) {
                    log(&format!("dongle hardware mode failed: {e}"));
                }
            }
        }
        if self.holding || self.dongle_sw {
            log("back to hardware mode");
        }
        self.holding = false;
        self.dongle_sw = false;
        self.lighting_open = false;
        self.update(|s| s.software_mode = false);
    }

    /// On quit: restore hardware mode if we changed it.
    fn release(&mut self) {
        if self.conn.is_some() && (self.holding || self.dongle_sw) {
            self.leave_software();
        }
    }

    fn read_battery(&mut self) {
        self.last_battery = Some(Instant::now());
        let Some(c) = self.conn.as_ref() else { return };
        match device::read_battery(&c.cmd) {
            Ok(b) => {
                self.battery_alert(&b);
                self.update(|s| s.battery = Some(b));
            }
            Err(e) => log(&format!("battery read failed: {e}")),
        }
    }

    /// Speak "Battery low" / "Battery critical" once when the level (on battery) falls to a threshold.
    /// Re-armed by charging, or when the level is back 2 % above the threshold.
    fn battery_alert(&mut self, b: &Battery) {
        let plugged = plugged_in(self.logged_state, b.state);
        if self.logged_state != Some(b.state) {
            self.logged_state = Some(b.state);
            log(&format!("battery {:.1} %, {}", b.percent(), b.state_text()));
        }
        let full = full_charge(&mut self.full_armed, b);
        let Some((low, critical)) = self.alerts else { return };
        if plugged {
            cue::play_voice(Voice::Charging);
        }
        if full {
            log(&format!("battery {:.1} %: fully charged", b.percent()));
            cue::play_voice(Voice::BatteryFull);
        }
        if b.state != device::BATTERY_DISCHARGING {
            self.alerted = 0;
            return;
        }
        let (low, critical) = (low as u32 * 10, critical as u32 * 10); // tenths of a percent
        let level = if b.tenths <= critical { 2 } else if b.tenths <= low { 1 } else { 0 };
        if level > self.alerted {
            self.alerted = level;
            let v = if level == 2 { Voice::BatteryCritical } else { Voice::BatteryLow };
            log(&format!("battery {:.1} %: {}", b.percent(), v.phrase().to_lowercase()));
            cue::play_voice(v);
        } else if self.alerted == 2 && b.tenths > critical + 20 {
            self.alerted = level;
        } else if self.alerted == 1 && b.tenths > low + 20 {
            self.alerted = 0;
        }
    }

    fn read_all(&mut self) {
        self.read_battery();
        // Brightness reads 0 in hardware mode; it reads the real value in software mode.
        let br = self.with_software(device::read_brightness).ok();
        let Some(c) = self.conn.as_ref() else { return };
        let ao = device::read_auto_off(&c.cmd).ok();
        self.update(|s| {
            s.brightness = br;
            s.auto_off = ao;
        });
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Wheel(down) => {
                if self.wheel_enabled {
                    if let Some(p) = self.detector.button(down) {
                        self.on_press(p);
                    }
                }
            }
            Event::MicMuted(m) => {
                log(if m { "mic boom up (muted)" } else { "mic boom down (live)" });
                let changed = self.status.lock().map(|s| s.mic_muted != Some(m)).unwrap_or(true);
                // In software mode the headset plays no cue of its own, so play ours.
                if changed && self.holding {
                    self.play_mute_cue(m);
                }
                self.update(|s| s.mic_muted = Some(m));
            }
            Event::BatteryChanged => self.last_battery = None,
            Event::HeadsetGone => {
                if self.headset_ok {
                    self.lost_headset();
                }
            }
        }
    }

    fn on_press(&mut self, p: Press) {
        if !self.wheel_enabled {
            return;
        }
        let a = match p {
            Press::Short => &self.actions.short,
            Press::Long => &self.actions.long,
            Press::Double => &self.actions.double,
        }
        .clone();
        let did = if a == crate::wheel::Action::SayBattery {
            // Read now: the last reading can be 30 s old and miss that the cable was just plugged in.
            if self.headset_ok {
                self.read_battery();
            }
            let b = self.status.lock().ok().and_then(|s| s.battery);
            cue::play_battery_level(b.map(|b| (b.percent(), b.charging())));
            match b {
                Some(b) => format!("said battery {:.0} %", b.percent()),
                None => "battery level not known yet".into(),
            }
        } else {
            run_action(&a)
        };
        // Log only: the settings window does not show wheel presses.
        log(&format!("{} press: {did}", p.name()));
    }

    /// Run a SET that needs software mode: enter it for the write if we are not holding it, then leave again.
    fn with_software<T>(&mut self, f: impl FnOnce(&HidDevice) -> Result<T, String>) -> Result<T, String> {
        if !self.headset_ok {
            return Err("headset not connected".into());
        }
        let temporary = !self.holding;
        let c = &self.conn.as_ref().ok_or("dongle not connected")?.cmd;
        if temporary {
            device::set_mode(c, HEADSET, true)?;
        }
        let r = f(c);
        if temporary {
            let _ = device::set_mode(c, HEADSET, false);
        }
        r
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Quit => {}
            Cmd::SetProfile(p) => {
                // Give the old headset back first, then start over.
                self.release();
                self.driver = p.driver;
                self.conn = None;
                self.mic = None;
                self.headset_ok = false;
                self.holding = false;
                self.dongle_sw = false;
                self.lighting_open = false;
                self.last_try = None;
                self.last_battery = None;
                self.alerted = 0;
                self.full_armed = false;
                self.logged_state = None;
                log(&format!("headset: {}", p.name));
                self.update(|s| *s = Status::default());
            }
            Cmd::SetBrightness(p) => {
                let r = self.with_software(|c| {
                    device::write_brightness(c, p)?;
                    thread::sleep(Duration::from_millis(100));
                    device::read_brightness(c)
                });
                match r {
                    Ok(v) => {
                        self.update(|s| s.brightness = Some(v));
                        self.note(format!("brightness set to {v}%"));
                    }
                    Err(e) => self.note(format!("brightness not set: {e}")),
                }
            }
            Cmd::SetAutoOff(m) => {
                let r = self.with_software(|c| {
                    device::write_auto_off(c, m)?;
                    thread::sleep(Duration::from_millis(100));
                    device::read_auto_off(c)
                });
                match r {
                    Ok(v) => {
                        self.update(|s| s.auto_off = Some(v));
                        self.note(match v {
                            (true, ms) => format!("auto shut-off on, {} min", ms / 60_000),
                            (false, _) => "auto shut-off off".to_string(),
                        });
                    }
                    Err(e) => self.note(format!("auto shut-off not set: {e}")),
                }
            }
            Cmd::SetColor(c) => {
                self.hold_retry = None;
                if c.is_none() && self.color.is_some() {
                    log("custom colour off (the headset returns to white by itself)");
                }
                self.color = c;
            }
            Cmd::SetWheel { enabled, actions } => {
                self.hold_retry = None;
                self.detector = PressDetector::new(LONG_PRESS, DOUBLE_GAP, actions.double != crate::wheel::Action::None);
                self.wheel_enabled = enabled;
                self.actions = actions;
            }
            Cmd::SetCues { mute, alerts } => {
                self.mute_cue = mute;
                if alerts != self.alerts {
                    // New levels: judge the battery against them now.
                    self.alerts = alerts;
                    self.alerted = 0;
                    self.last_battery = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bat(tenths: u32, state: u32) -> Battery {
        Battery { tenths, state }
    }

    #[test]
    fn charging_announced_only_on_plug_in() {
        let (on, off, full) = (device::BATTERY_CHARGING, device::BATTERY_DISCHARGING, device::BATTERY_FULL);
        assert!(plugged_in(Some(off), on));
        assert!(!plugged_in(None, on));
        assert!(!plugged_in(Some(on), on));
        assert!(!plugged_in(Some(full), on));
        assert!(!plugged_in(Some(on), off));
    }

    #[test]
    fn full_charge_announced_once_per_charge() {
        let (on, off, full) = (device::BATTERY_CHARGING, device::BATTERY_DISCHARGING, device::BATTERY_FULL);
        let mut armed = false;
        // Already full on the cable at start: quiet, also when the level drifts.
        assert!(!full_charge(&mut armed, &bat(1000, full)));
        assert!(!full_charge(&mut armed, &bat(990, full)));
        // Unplugged, runs down, plugged in, charges to full (seen 2026-12-20: 100.0 %, state 3): once.
        assert!(!full_charge(&mut armed, &bat(950, off)));
        assert!(!full_charge(&mut armed, &bat(960, on)));
        assert!(full_charge(&mut armed, &bat(1000, full)));
        // Level drifts 99 % <-> 100 % while still full on the cable: quiet.
        assert!(!full_charge(&mut armed, &bat(990, full)));
        assert!(!full_charge(&mut armed, &bat(1000, full)));
        // Unplugged at full and plugged back in: no charge happened, quiet.
        assert!(!full_charge(&mut armed, &bat(1000, off)));
        assert!(!full_charge(&mut armed, &bat(1000, full)));
        // 100 % while still in state 1 also counts.
        assert!(!full_charge(&mut armed, &bat(995, on)));
        assert!(full_charge(&mut armed, &bat(1000, on)));
        assert!(!full_charge(&mut armed, &bat(1000, on)));
    }
}
