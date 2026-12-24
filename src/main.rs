//! Spectrum: the tray app and the command-line tool in one exe, for the Corsair HS80 RGB Wireless headset.
//!
//!   spectrum [--force] [--show] [--quit]   no command: the tray app (see docs/app.md). With a command: the
//!                             protocol diagnostics below, printed to the console that started it. It is a
//!                             Windows-subsystem exe, so cmd.exe does not wait for it: use `start /wait` there
//!                             (PowerShell: `.\spectrum.exe battery | Out-Host`).
//!
//! Close the tray app before using the commands that write.
//!
//!   spectrum list             enumerate HS80 / dongle HID interfaces (no device opened)
//!   spectrum describe         open each interface and dump its HID report descriptor
//!   spectrum listen [secs] [--changes]   print incoming reports (default 20 s); --changes hides repeats
//!   spectrum battery [--watch [secs]] [--force]   read battery level and state (read-only)
//!   spectrum props [first] [last] [--dongle] [--force]   read-only GETs of properties (hex, default 00-20)
//!   spectrum autooff [off|1-99] [--force]   read (no value) or WRITE the auto shut-off
//!   spectrum brightness [0-100] [--force]   read (no value) or WRITE the LED brightness
//!   spectrum color <r> <g> <b> [--secs N] [--force]   WRITES lighting frames
//!   spectrum headset [hs80 | <number>]   list the headsets Windows can see, or choose the one to use
//!   spectrum report [<number> [secs]]   list headsets to report on, or listen to one (default 20 s; read-only)
//!   spectrum micvol [0-100 | <dB>dB]   read or set the headset mic volume through Windows
//!   spectrum tone mute|unmute   play Spectrum's own mute / unmute tones on the headset
//!   spectrum say mic-off|mic-on|battery-low|battery-critical|charging|battery-full   play a voice prompt on the headset
//!   spectrum wheel [--config wheel.cfg] [--secs N] [--long MS] [--dbl MS] [--only dongle] [--both] [--force]
//!                             run wheel press actions (headset-only software mode unless told otherwise)
//!   spectrum wheelkeys [secs]   measure wheel HID events vs Windows volume keys (passive)
//!   spectrum sendkeys <keys> [--scan] [--delay N]   send one key combination
//!
//! Commands that open the command channel refuse while iCUE or the Corsair audio service runs (unless --force).

#![windows_subsystem = "windows"]

use hidapi::HidApi;
use spectrum::device::{self, DONGLE, HEADSET, HS80_DONGLE_PID, hex, label, prop, tag, targets, transact};
use spectrum::wheel::{self, PressDetector, parse_vk, run_action, send_keys};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn open_command_channel(api: &HidApi, args: &[String]) -> Option<hidapi::HidDevice> {
    match device::open_command_checked(api, has(args, "--force")) {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("{e}");
            None
        }
    }
}

/// Minimal HID report descriptor walk: per report ID, total input/output/feature bits.
fn summarize_descriptor(desc: &[u8]) -> String {
    use std::collections::BTreeMap;
    let (mut size, mut count, mut rid) = (0u32, 0u32, 0u8);
    let mut totals: BTreeMap<u8, [u32; 3]> = BTreeMap::new();
    let mut i = 0;
    while i < desc.len() {
        let b = desc[i];
        if b == 0xFE {
            let len = desc.get(i + 1).copied().unwrap_or(0) as usize;
            i += 3 + len;
            continue;
        }
        let len = match b & 3 {
            3 => 4,
            n => n as usize,
        };
        let mut val = 0u32;
        for k in 0..len {
            val |= (*desc.get(i + 1 + k).unwrap_or(&0) as u32) << (8 * k);
        }
        match b & 0xFC {
            0x74 => size = val,
            0x94 => count = val,
            0x84 => rid = val as u8,
            0x80 => totals.entry(rid).or_default()[0] += size * count,
            0x90 => totals.entry(rid).or_default()[1] += size * count,
            0xB0 => totals.entry(rid).or_default()[2] += size * count,
            _ => {}
        }
        i += 1 + len;
    }
    if totals.is_empty() {
        return "    (no reports parsed)".into();
    }
    totals
        .iter()
        .map(|(id, [i, o, f])| {
            format!("    report id {id:#04x}: input {} B, output {} B, feature {} B", i.div_ceil(8), o.div_ceil(8), f.div_ceil(8))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn cmd_list(api: &HidApi) {
    let t = targets(api);
    for d in &t {
        println!("{} | {} | {} | {}", label(d.product_id()), tag(d), d.product_string().unwrap_or("?"), d.path().to_string_lossy());
    }
    if t.is_empty() {
        println!("No HS80 or HS80 dongle HID interfaces found.");
    } else {
        println!("{} HID interface(s) found.", t.len());
    }
}

fn cmd_describe(api: &HidApi) {
    for d in targets(api) {
        println!("== {} ({})", tag(d), label(d.product_id()));
        match d.open_device(api) {
            Err(e) => println!("   could not open: {e}"),
            Ok(dev) => {
                let mut buf = [0u8; 4096];
                match dev.get_report_descriptor(&mut buf) {
                    Ok(n) => {
                        println!("   descriptor ({n} bytes): {}", hex(&buf[..n]));
                        println!("{}", summarize_descriptor(&buf[..n]));
                    }
                    Err(e) => println!("   no descriptor: {e}"),
                }
            }
        }
    }
}

fn cmd_listen(api: &HidApi, secs: u64, changes_only: bool) {
    println!("Listening {secs} s on all HS80 interfaces. Press buttons / change volume / turn headset on or off.");
    let start = Instant::now();
    let mut handles = Vec::new();
    for d in targets(api) {
        let name = tag(d);
        let dev = match d.open_device(api) {
            Ok(dev) => dev,
            Err(e) => {
                println!("[{name}] could not open: {e}");
                continue;
            }
        };
        handles.push(thread::spawn(move || {
            let mut buf = [0u8; 1024];
            let mut last: Vec<u8> = Vec::new();
            while start.elapsed() < Duration::from_secs(secs) {
                match dev.read_timeout(&mut buf, 250) {
                    Ok(0) => {}
                    Ok(n) if changes_only && buf[..n] == last[..] => {}
                    Ok(n) => {
                        last = buf[..n].to_vec();
                        println!("{:>7.2}s [{name}] {n} B: {}", start.elapsed().as_secs_f32(), hex(&buf[..n]));
                    }
                    Err(e) => {
                        println!("[{name}] read error: {e}");
                        break;
                    }
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    println!("Done.");
}

/// Sends only frames copied from iCUE captures: two setup frames and the lighting frame.
fn cmd_color(api: &HidApi, args: &[String]) {
    let nums: Vec<u8> = args.iter().take(3).filter_map(|a| a.parse().ok()).collect();
    if nums.len() != 3 {
        eprintln!("usage: spectrum color <r> <g> <b> [--secs N] [--force]   (0-255 each)");
        return;
    }
    let secs: Option<u64> = args.iter().position(|a| a == "--secs").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok());
    let Some(dev) = open_command_channel(api, args) else { return };
    let (r, g, b) = (nums[0], nums[1], nums[2]);
    println!("Sending colour ({r},{g},{b}) every 0.4 s{}. Ctrl+C to stop.", secs.map(|s| format!(" for {s} s")).unwrap_or_default());
    let start = Instant::now();
    match transact(&dev, &[0x02, HEADSET, 0x01, prop::MODE, 0x00, 0x02]) {
        Ok(r) => println!("setup: software mode, reply {}", hex(&r[..12.min(r.len())])),
        Err(e) => return eprintln!("setup failed: {e}"),
    }
    match device::open_lighting(&dev) {
        Ok(r) => println!("setup: open lighting handle, reply {}", hex(&r[..12.min(r.len())])),
        Err(e) => return eprintln!("setup failed: {e}"),
    }
    let mut toggle = false;
    let mut rbuf = [0u8; 64];
    let mut shown = 0;
    while secs.is_none_or(|s| start.elapsed() < Duration::from_secs(s)) {
        match dev.write(&device::color_frame(r, g, b, toggle)) {
            Ok(n) => {
                let rn = dev.read_timeout(&mut rbuf, 100).unwrap_or(0);
                if shown < 3 {
                    println!("frame: wrote {n} B, reply: {}", hex(&rbuf[..rn.min(12)]));
                    shown += 1;
                }
            }
            Err(e) => {
                eprintln!("write error: {e}");
                break;
            }
        }
        toggle = !toggle;
        thread::sleep(Duration::from_millis(400));
    }
    println!("Stopped. The headset returns to white by itself a while after the frames stop.");
}

fn get_prop_verbose(dev: &hidapi::HidDevice, p: u8) -> Result<u32, String> {
    let r = transact(dev, &[0x02, HEADSET, 0x02, p])?;
    println!("  get {p:#04x} reply: {}", hex(&r[..12.min(r.len())]));
    if r[3] != 0 {
        return Err(format!("device returned status {:#04x}", r[3]));
    }
    Ok(u32::from_le_bytes([r[4], r[5], r[6], r[7]]))
}

/// `spectrum brightness [0-100]`: read, or set (value sent is percent x 10, as iCUE does).
fn cmd_brightness(api: &HidApi, args: &[String]) {
    let pct: Option<u16> = match args.first().filter(|a| !a.starts_with("--")).map(|a| a.parse::<u16>()) {
        None => None,
        Some(Ok(p)) if p <= 100 => Some(p),
        _ => return eprintln!("usage: spectrum brightness [0-100] [--force]"),
    };
    let Some(dev) = open_command_channel(api, args) else { return };
    match get_prop_verbose(&dev, prop::BRIGHTNESS) {
        Ok(v) => println!("Current brightness: {} ({}%)", v, v / 10),
        Err(e) => return eprintln!("could not read brightness: {e}"),
    }
    let Some(p) = pct else { return };
    // A bare SET is rejected (status 09): software mode first.
    if let Err(e) = device::set_mode(&dev, HEADSET, true) {
        return eprintln!("mode set failed: {e}");
    }
    println!("Setting brightness to {p}% (value {}).", p * 10);
    if let Err(e) = device::write_brightness(&dev, p) {
        return eprintln!("set failed: {e}");
    }
    thread::sleep(Duration::from_millis(150));
    match get_prop_verbose(&dev, prop::BRIGHTNESS) {
        Ok(v2) => println!("Read back: {} ({}%) {}", v2, v2 / 10, if v2 == u32::from(p) * 10 { "OK" } else { "MISMATCH" }),
        Err(e) => eprintln!("read-back failed: {e}"),
    }
}

/// `spectrum autooff [off|1-99]`: read flag (0x0d) and timeout (0x0e), or set them.
fn cmd_autooff(api: &HidApi, args: &[String]) {
    enum Want {
        Read,
        Set(Option<u32>),
    }
    let want = match args.first().map(|s| s.as_str()) {
        None | Some("--force") => Want::Read,
        Some("off") => Want::Set(None),
        Some(s) => match s.parse::<u32>() {
            Ok(m) if (1..=99).contains(&m) => Want::Set(Some(m)),
            _ => return eprintln!("usage: spectrum autooff [off|1-99] [--force]"),
        },
    };
    let Some(dev) = open_command_channel(api, args) else { return };
    let show = |dev: &hidapi::HidDevice| match device::read_auto_off(dev) {
        Ok((on, ms)) => println!("Auto shut-off: {} (timeout {} ms = {} min)", if on { "on" } else { "off" }, ms, ms as f64 / 60000.0),
        Err(e) => eprintln!("read failed: {e}"),
    };
    show(&dev);
    let Want::Set(m) = want else { return };
    if let Err(e) = device::set_mode(&dev, HEADSET, true) {
        return eprintln!("mode set failed: {e}");
    }
    match device::write_auto_off(&dev, m) {
        Ok(()) => {
            thread::sleep(Duration::from_millis(150));
            println!("After:");
            show(&dev);
        }
        Err(e) => eprintln!("set failed: {e}"),
    }
}

/// `spectrum props [first] [last] [--dongle]`: read-only GETs, printing status + value bytes.
fn cmd_props(api: &HidApi, args: &[String]) {
    let nums: Vec<u8> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .take(2)
        .filter_map(|a| u8::from_str_radix(a.trim_start_matches("0x"), 16).ok())
        .collect();
    let (first, last) = match nums.as_slice() {
        [] => (0x00, 0x20),
        [a] => (*a, *a),
        [a, b, ..] => (*a, *b),
    };
    let target = if has(args, "--dongle") { DONGLE } else { HEADSET };
    let max = if target == DONGLE { 0x7f } else { 0x40 };
    if first > last || last > max {
        return eprintln!("usage: spectrum props [first] [last] [--dongle]   (hex, 00-40; dongle 00-7f) [--force]");
    }
    let Some(dev) = open_command_channel(api, args) else { return };
    println!("GET only, no writes. prop: status | value bytes (reply bytes 4..8)");
    for p in first..=last {
        match transact(&dev, &[0x02, target, 0x02, p]) {
            Ok(r) => println!("{p:#04x}: status {:02x} | {}", r[3], hex(&r[4..8.min(r.len())])),
            Err(e) => println!("{p:#04x}: {e}"),
        }
        thread::sleep(Duration::from_millis(30));
    }
}

/// `spectrum battery [--watch [secs]]`: property 0x0f = tenths of a percent, 0x10 = 1 charging / 2 on battery / 3 full.
fn cmd_battery(api: &HidApi, args: &[String]) {
    let Some(dev) = open_command_channel(api, args) else { return };
    let watch: Option<u64> =
        args.iter().position(|a| a == "--watch").map(|i| args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(30));
    loop {
        match device::read_battery(&dev) {
            Ok(b) => println!("Battery {:.1}% ({})", b.percent(), b.state_text()),
            Err(e) => eprintln!("read failed: {e}"),
        }
        match watch {
            Some(s) => thread::sleep(Duration::from_secs(s)),
            None => break,
        }
    }
}

/// `spectrum headset [hs80 | <number>]`: show the headset in use and the ones that can be added, or choose one.
fn cmd_headset(args: &[String]) {
    use spectrum::profile::{self, Profile};
    spectrum::audio::com_init();
    let found = match spectrum::audio::headsets() {
        Ok(h) => h,
        Err(e) => return eprintln!("{e}"),
    };
    let chosen = match args.first().map(String::as_str) {
        None => {
            println!("In use: {}", profile::active().name);
            println!("  hs80  Corsair HS80 RGB Wireless (full support)");
            for (i, p) in found.iter().enumerate() {
                let mic = if p.mic.is_empty() { "no microphone" } else { p.mic.as_str() };
                println!("  {:<4}  {}  |  {mic}", i + 1, p.speaker);
            }
            return println!("Choose with: spectrum headset <hs80 or number>");
        }
        Some("hs80") => Profile::hs80(),
        Some(n) => match n.parse::<usize>().ok().and_then(|n| found.get(n.checked_sub(1)?)) {
            Some(p) => p.clone(),
            None => return eprintln!("usage: spectrum headset [hs80 | <number from the list>]"),
        },
    };
    let name = chosen.name.clone();
    match profile::choose(chosen) {
        Ok(()) => println!("Now using {name}. If the tray app is running, quit it and start it again."),
        Err(e) => eprintln!("{e}"),
    }
}

/// `spectrum report [<number> [secs]]`: the headset report's device list, or one recording of one device.
fn cmd_report(api: &HidApi, args: &[String]) {
    use spectrum::report;
    spectrum::audio::com_init();
    let found = report::candidates(api);
    let Some(n) = args.first() else {
        for (i, c) in found.iter().enumerate() {
            println!("  {:<3} {} ({}) {:04x}:{:04x}", i + 1, c.name, c.brand.unwrap_or("other maker"), c.vid, c.pid);
        }
        return println!("{} device(s). Listen with: spectrum report <number> [secs]", found.len());
    };
    let Some(headset) = n.parse::<usize>().ok().and_then(|n| found.get(n.checked_sub(1)?)) else {
        return eprintln!("usage: spectrum report [<number from the list> [secs]]");
    };
    let secs: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(20).min(600);
    let mut session = match report::Session::start(api, headset) {
        Ok(s) => s,
        Err(e) => return eprintln!("{e}"),
    };
    println!("Listening {secs} s. Use the headset's controls.");
    thread::sleep(Duration::from_secs(secs));
    session.step("listen");
    println!("{}", session.text());
}

/// `spectrum micvol [0-100 | <n>dB]`: through the Windows endpoint-volume API.
fn cmd_micvol(args: &[String]) {
    spectrum::audio::com_init();
    let mic = match spectrum::audio::Endpoint::mic() {
        Ok(m) => m,
        Err(e) => return eprintln!("{e}"),
    };
    let show = |mic: &spectrum::audio::Endpoint| match (mic.level(), mic.db()) {
        (Ok(l), Ok(db)) => println!("{}: {:.0}% ({db:.1} dB)", mic.name, l * 100.0),
        (a, b) => eprintln!("read failed: {:?} {:?}", a.err(), b.err()),
    };
    if let Ok((lo, hi, step)) = mic.range_db() {
        println!("range {lo:.1} .. {hi:.1} dB, step {step:.2} dB");
    }
    show(&mic);
    let Some(arg) = args.first() else { return };
    let r = if let Some(db) = arg.to_lowercase().strip_suffix("db").and_then(|s| s.parse::<f32>().ok()) {
        mic.set_db(db)
    } else if let Ok(p) = arg.parse::<f32>() {
        mic.set_level(p / 100.0)
    } else {
        return eprintln!("usage: spectrum micvol [0-100 | -18dB]");
    };
    match r {
        Ok(()) => show(&mic),
        Err(e) => eprintln!("set failed: {e}"),
    }
}

// ---- wheelkeys: measure the gap between a wheel turn (HID) and Windows' volume key (hook). Passive. ----

static EVENTS: std::sync::Mutex<Vec<(u128, &'static str)>> = std::sync::Mutex::new(Vec::new());
static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn record(kind: &'static str) {
    let t = T0.get().map(|t| t.elapsed().as_micros()).unwrap_or(0);
    if let Ok(mut e) = EVENTS.lock() {
        e.push((t, kind));
    }
}

unsafe extern "system" fn key_hook(code: i32, wparam: usize, lparam: isize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN, WM_SYSKEYDOWN};
    if code == 0 && (wparam as u32 == WM_KEYDOWN || wparam as u32 == WM_SYSKEYDOWN) {
        let k = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        match k.vkCode {
            0xAF => record("KEY volume-up"),
            0xAE => record("KEY volume-down"),
            0xAD => record("KEY volume-mute"),
            _ => {}
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn cmd_wheelkeys(api: &HidApi, args: &[String]) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let secs: u64 = args.iter().find_map(|a| a.parse().ok()).unwrap_or(30);
    T0.get_or_init(Instant::now);
    let mut hid_threads = Vec::new();
    for info in targets(api)
        .into_iter()
        .filter(|d| d.product_id() == HS80_DONGLE_PID && d.usage_page() == 0x000c && d.usage() == 0x0001)
    {
        let Ok(dev) = info.open_device(api) else { continue };
        hid_threads.push(thread::spawn(move || {
            let mut buf = [0u8; 16];
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(secs) {
                if let Ok(n) = dev.read_timeout(&mut buf, 100) {
                    if n >= 2 && buf[0] == 0x0e {
                        match buf[1] {
                            0x01 => record("WHEEL up"),
                            0x02 => record("WHEEL down"),
                            _ => {}
                        }
                    }
                }
            }
        }));
    }
    if hid_threads.is_empty() {
        return eprintln!("Consumer-control interfaces (dongle 000c/0001) not found or could not be opened.");
    }
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), GetModuleHandleW(std::ptr::null()), 0) };
    if hook.is_null() {
        return eprintln!("could not install the keyboard hook");
    }
    println!("Measuring for {secs} s. Turn the wheel a few times, then press your KEYBOARD's volume keys. Nothing is blocked.");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) {
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 5, QS_ALLINPUT);
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
    unsafe { UnhookWindowsHookEx(hook) };
    for t in hid_threads {
        let _ = t.join();
    }
    let mut ev = EVENTS.lock().unwrap().clone();
    ev.sort_by_key(|e| e.0);
    println!("--- timeline");
    for (t, k) in &ev {
        println!("{:>9.3} ms  {k}", *t as f64 / 1000.0);
    }
    println!("--- pairing (gap = key time minus nearest wheel time; positive means the wheel event came first)");
    let wheels: Vec<_> = ev.iter().filter(|e| e.1.starts_with("WHEEL")).collect();
    let mut gaps = 0;
    for (t, k) in ev.iter().filter(|e| e.1.starts_with("KEY")) {
        match wheels.iter().min_by_key(|w| (w.0 as i128 - *t as i128).abs()) {
            Some(w) => {
                let g = (*t as i128 - w.0 as i128) as f64 / 1000.0;
                println!("{k} at {:.3} ms -> nearest {} at {:.3} ms, gap {g:+.2} ms", *t as f64 / 1000.0, w.1, w.0 as f64 / 1000.0);
                gaps += 1;
            }
            None => println!("{k} at {:.3} ms -> no wheel event at all", *t as f64 / 1000.0),
        }
    }
    println!("wheel events: {}, volume keys: {gaps}", wheels.len());
}

// ---- wheel: press actions from wheel.cfg (the tray app does the same with its own settings) ----

static STOP: AtomicBool = AtomicBool::new(false);

fn cmd_wheel(api: &HidApi, args: &[String]) {
    unsafe extern "system" fn on_ctrl(_t: u32) -> i32 {
        STOP.store(true, Ordering::Relaxed);
        1
    }
    let opt = |name: &str| -> Option<&String> { args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)) };
    let secs: u64 = opt("--secs").and_then(|s| s.parse().ok()).unwrap_or(3600);
    let long = Duration::from_millis(opt("--long").and_then(|s| s.parse().ok()).unwrap_or(500));
    let dbl = Duration::from_millis(opt("--dbl").and_then(|s| s.parse().ok()).unwrap_or(300));
    let cfg_path = opt("--config").cloned().unwrap_or_else(|| "wheel.cfg".to_string());
    let actions = wheel::load_wheel_config(&cfg_path);
    spectrum::cue::set_voice_dir(spectrum::config::Settings::load().voice_dir);
    let mut detector = PressDetector::new(long, dbl, actions.double != wheel::Action::None);

    let events = match device::open_events(api) {
        Ok(e) => e,
        Err(e) => return eprintln!("{e}"),
    };
    let Some(cmd) = open_command_channel(api, args) else { return };

    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1) };
    // Only the headset goes in software mode by default: presses need just that, and the dongle keeps its
    // status light (user test 2026-12-18). Experiments: `--only dongle`, or `--both` (the old behaviour).
    let only = opt("--only").map(|s| s.to_lowercase());
    let use_dongle = has(args, "--both") || only.as_deref() == Some("dongle");
    let use_headset = only.as_deref() != Some("dongle");
    let mut targets_sw = Vec::new();
    if use_dongle {
        targets_sw.push(("dongle", DONGLE));
    }
    if use_headset {
        targets_sw.push(("headset", HEADSET));
    }
    for (what, target) in targets_sw {
        match device::set_mode(&cmd, target, true) {
            Ok(()) => println!("{what} software mode set"),
            Err(e) => eprintln!("{what} mode set failed: {e}"),
        }
    }
    println!(
        "wheel: short = {}, long = {}, double = {}. Turning the wheel works as normal. Ctrl+C or {secs} s to stop.",
        actions.short.describe(),
        actions.long.describe(),
        actions.double.describe()
    );

    let mut buf = [0u8; 64];
    let start = Instant::now();
    let mut last_check = Instant::now();
    while !STOP.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(secs) {
        let n = events.read_timeout(&mut buf, 20).unwrap_or(0);
        let mut press = None;
        match device::parse_event(&buf[..n]) {
            Some(device::Event::Wheel(down)) => press = detector.button(down),
            Some(device::Event::MicMuted(m)) => {
                println!("mic {}", if m { "muted (boom up)" } else { "live (boom down)" });
                if use_headset && !has(args, "--no-tones") {
                    spectrum::cue::play_mute_tone(m); // the headset is silent in software mode
                }
            }
            _ => {}
        }
        if let Some(p) = press.or_else(|| detector.tick()) {
            let a = match p {
                wheel::Press::Short => &actions.short,
                wheel::Press::Long => &actions.long,
                wheel::Press::Double => &actions.double,
            };
            let did = if *a == wheel::Action::SayBattery {
                let b = device::read_battery(&cmd).ok();
                spectrum::cue::play_battery_level(b.map(|b| (b.percent(), b.charging())));
                b.map_or("battery level not readable".into(), |b| format!("said battery {:.0} %", b.percent()))
            } else {
                run_action(a)
            };
            println!("{} press: {did}", p.name());
        }
        // The headset drops out of software mode by itself: check about once a second and set it again.
        if use_headset && last_check.elapsed() >= Duration::from_secs(1) {
            last_check = Instant::now();
            if let Ok(r) = transact(&cmd, &[0x02, HEADSET, 0x02, prop::MODE]) {
                if r[3] == 0 && r[4] != device::MODE_SOFTWARE {
                    println!("headset left software mode (value {}); setting it again", r[4]);
                    let _ = device::set_mode(&cmd, HEADSET, true);
                }
            }
        }
    }
    let _ = device::set_mode(&cmd, HEADSET, false);
    match device::set_mode(&cmd, DONGLE, false) {
        Ok(()) => println!("dongle and headset back to hardware mode. Stopped."),
        Err(e) => eprintln!("could not restore hardware mode: {e}"),
    }
}

fn main() {
    spectrum::harden_process();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // No command (or only the tray's own flags): the tray app.
    if args.iter().all(|a| matches!(a.as_str(), "--force" | "--show" | "--quit")) {
        spectrum::app::run(args.iter().any(|a| a == "--force"));
        return;
    }
    attach_console();
    if let Err(e) = cli() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

/// The exe has no console of its own (so the tray app never shows one): borrow the one it was started from,
/// unless stdout / stderr are already redirected to a pipe or file.
fn attach_console() {
    use std::os::windows::io::IntoRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
    };
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let h = GetStdHandle(which);
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                if let Ok(f) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
                    SetStdHandle(which, f.into_raw_handle());
                }
            }
        }
    }
}

fn cli() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    let rest: Vec<String> = args.collect();
    if first.as_deref() == Some("sendkeys") {
        // `spectrum sendkeys ctrl+shift+d [--scan] [--delay N]`: send one key combination, for testing hotkeys.
        let keys: Option<Vec<u16>> =
            rest.iter().find(|a| !a.starts_with("--")).map(|s| s.split('+').map(parse_vk).collect()).unwrap_or(None);
        let delay: u64 = rest.iter().position(|a| a == "--delay").and_then(|i| rest.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(0);
        match keys {
            Some(k) if !k.is_empty() => {
                if delay > 0 {
                    println!("Sending in {delay} s...");
                    thread::sleep(Duration::from_secs(delay));
                }
                send_keys(&k, has(&rest, "--scan"));
                println!("Sent.");
            }
            _ => eprintln!("usage: spectrum sendkeys ctrl+shift+d [--scan] [--delay N]"),
        }
        return Ok(());
    }
    if first.as_deref() == Some("headset") {
        cmd_headset(&rest);
        return Ok(());
    }
    if first.as_deref() == Some("micvol") {
        cmd_micvol(&rest);
        return Ok(());
    }
    if first.as_deref() == Some("tone") {
        // `spectrum tone mute|unmute`: play Spectrum's own mute cue on the headset (audio only, no HID).
        match rest.first().map(String::as_str) {
            Some(w @ ("mute" | "unmute")) => {
                spectrum::cue::play_mute_tone(w == "mute");
                // The cue plays on its own thread; give it time to finish before the process exits.
                std::thread::sleep(spectrum::cue::OVERHEAD);
                println!("played the {w} tones (see spectrum.log if nothing was heard)");
            }
            _ => eprintln!("usage: spectrum tone mute|unmute"),
        }
        return Ok(());
    }
    if first.as_deref() == Some("say") {
        // `spectrum say mic-off|mic-on|battery-low|battery-critical|charging|battery-full`: play a voice prompt on the headset.
        use spectrum::cue::{self, Voice};
        cue::set_voice_dir(spectrum::config::Settings::load().voice_dir);
        if rest.first().map(String::as_str) == Some("battery") {
            // `spectrum say battery <percent> [charging]`: the wheel's "Say battery level" at a given level.
            let Some(pct) = rest.get(1).and_then(|s| s.parse::<f32>().ok()) else {
                eprintln!("usage: spectrum say battery <percent> [charging]");
                return Ok(());
            };
            let charging = rest.get(2).map(String::as_str) == Some("charging");
            spectrum::audio::com_init();
            match cue::battery_level_samples(Some((pct, charging))) {
                Ok((s, rate)) => {
                    cue::play_battery_level(Some((pct, charging)));
                    std::thread::sleep(Duration::from_millis(s.len() as u64 * 1000 / rate as u64) + cue::OVERHEAD);
                    println!("said battery {pct:.0} %{}", if charging { ", charging" } else { "" });
                }
                Err(e) => eprintln!("could not make the battery prompt: {e}"),
            }
            return Ok(());
        }
        match rest.first().and_then(|s| Voice::from_name(s)) {
            Some(v) => {
                spectrum::audio::com_init();
                let source = v.file().map_or("the Windows voice".into(), |f| f.to_string());
                match cue::voice_samples(v) {
                    Ok((s, rate)) => {
                        cue::play_voice(v);
                        // Plays on its own thread: wait for it before the process exits.
                        std::thread::sleep(Duration::from_millis(s.len() as u64 * 1000 / rate as u64) + cue::OVERHEAD);
                        println!("said '{}' from {source}", v.phrase());
                    }
                    Err(e) => eprintln!("could not make '{}': {e}", v.phrase()),
                }
            }
            None => eprintln!("usage: spectrum say mic-off|mic-on|battery-low|battery-critical|charging|battery-full"),
        }
        return Ok(());
    }
    let api = HidApi::new()?;
    match first.as_deref() {
        None | Some("list") => cmd_list(&api),
        Some("describe") => cmd_describe(&api),
        Some("wheel") => cmd_wheel(&api, &rest),
        Some("wheelkeys") => cmd_wheelkeys(&api, &rest),
        Some("report") => cmd_report(&api, &rest),
        Some("battery") => cmd_battery(&api, &rest),
        Some("props") => cmd_props(&api, &rest),
        Some("autooff") => cmd_autooff(&api, &rest),
        Some("brightness") => cmd_brightness(&api, &rest),
        Some("color") => cmd_color(&api, &rest),
        Some("listen") => {
            let changes = has(&rest, "--changes");
            let secs = rest.iter().find_map(|a| a.parse().ok()).unwrap_or(20);
            cmd_listen(&api, secs, changes)
        }
        Some(other) => eprintln!(
            "unknown command '{other}' (use: list | describe | listen | battery | props | autooff | brightness | color | headset | report | micvol | tone | say | wheel | wheelkeys | sendkeys)"
        ),
    }
    Ok(())
}
