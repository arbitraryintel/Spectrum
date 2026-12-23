//! Spectrum installer and uninstaller (one exe, per-user, no administrator rights).
//!
//! `tools\package.ps1` appends the app files to a copy of this exe:
//!
//!   [entry]... [u64 length of all entries, little endian] "SPECSETP"
//!   entry = u16 name length, name (UTF-8, relative path), u32 data length, data
//!
//! Install: copies the files to `%LOCALAPPDATA%\Programs\Spectrum`, writes `Uninstall.exe` (this exe without the
//! files), a Start Menu shortcut and the "Apps & features" entry (HKCU). Settings in `%APPDATA%\Spectrum` are
//! never touched. Running it again over an existing install updates it.
//!
//!   Spectrum-Setup.exe [/S]           install or update (/S: no questions, nothing started afterwards)
//!   Uninstall.exe --uninst [/S]       remove Spectrum (what "Apps & features" runs)
//!   ... --finish-uninstall <folder>   internal: the copy of the uninstaller that runs from %TEMP%, because an
//!                                     exe cannot delete itself
#![windows_subsystem = "windows"]

use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW, RegGetValueW, RegSetKeyValueW, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::OpenMutexW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO, MessageBoxW,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAGIC: &[u8; 8] = b"SPECSETP";
const APP_EXE: &str = "spectrum.exe";
const UNINSTALLER: &str = "Uninstall.exe";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Spectrum";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Spectrum";
const HOME_PAGE: &str = "https://github.com/arbitraryintel/Spectrum";
/// Same name as the tray app's single-instance mutex (app.rs): present while Spectrum is running.
const RUNNING_MUTEX: &str = "Local\\Spectrum.HS80.Tray";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// The files inside one setup are a few MB; a bigger trailer means a damaged or hostile file.
const MAX_PAYLOAD: u64 = 256 * 1024 * 1024;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn message(text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Spectrum Setup").as_ptr(), flags) }
}

fn env_dir(var: &str) -> Result<PathBuf, String> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).ok_or_else(|| format!("Windows did not provide %{var}%."))
}

fn install_dir() -> Result<PathBuf, String> {
    Ok(env_dir("LOCALAPPDATA")?.join("Programs").join("Spectrum"))
}

fn shortcut_path() -> Result<PathBuf, String> {
    Ok(env_dir("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs").join("Spectrum.lnk"))
}

// ---------------------------------------------------------------------------------------------- payload

struct Payload {
    /// (relative path, data)
    files: Vec<(String, Vec<u8>)>,
    /// This exe without the appended files: becomes `Uninstall.exe`.
    stub: Vec<u8>,
}

/// A file name from the payload is only accepted as a plain relative path inside the install folder.
fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.split(['\\', '/']).all(|c| !c.is_empty() && c != "." && c != ".." && !c.contains(':') && !c.chars().any(char::is_control))
}

fn parse_entries(mut b: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let bad = || "The setup file is damaged. Download Spectrum-Setup again.".to_string();
    let mut files = Vec::new();
    while !b.is_empty() {
        let n = u16::from_le_bytes(b.get(..2).ok_or_else(bad)?.try_into().unwrap()) as usize;
        let name = std::str::from_utf8(b.get(2..2 + n).ok_or_else(bad)?).map_err(|_| bad())?.to_string();
        let rest = &b[2 + n..];
        let len = u32::from_le_bytes(rest.get(..4).ok_or_else(bad)?.try_into().unwrap()) as usize;
        let data = rest.get(4..4 + len).ok_or_else(bad)?;
        if !safe_name(&name) {
            return Err(bad());
        }
        files.push((name, data.to_vec()));
        b = &rest[4 + len..];
    }
    Ok(files)
}

fn read_payload() -> Result<Payload, String> {
    let me = std::env::current_exe().map_err(|e| format!("Cannot find the installer file: {e}"))?;
    let mut f = std::fs::File::open(&me).map_err(|e| format!("Cannot read the installer file: {e}"))?;
    let total = f.metadata().map_err(|e| e.to_string())?.len();
    let none = || "This setup file has no program files in it. Download Spectrum-Setup again.".to_string();
    if total < 16 {
        return Err(none());
    }
    let mut trailer = [0u8; 16];
    f.seek(SeekFrom::Start(total - 16)).and_then(|_| f.read_exact(&mut trailer)).map_err(|e| e.to_string())?;
    if &trailer[8..] != MAGIC {
        return Err(none());
    }
    let len = u64::from_le_bytes(trailer[..8].try_into().unwrap());
    if len > MAX_PAYLOAD || len > total - 16 {
        return Err("The setup file is damaged. Download Spectrum-Setup again.".into());
    }
    let start = total - 16 - len;
    let mut body = vec![0u8; len as usize];
    f.seek(SeekFrom::Start(start)).and_then(|_| f.read_exact(&mut body)).map_err(|e| e.to_string())?;
    let mut stub = vec![0u8; start as usize];
    f.seek(SeekFrom::Start(0)).and_then(|_| f.read_exact(&mut stub)).map_err(|e| e.to_string())?;
    let files = parse_entries(&body)?;
    if !files.iter().any(|(n, _)| n.eq_ignore_ascii_case(APP_EXE)) {
        return Err(none());
    }
    Ok(Payload { files, stub })
}

// ---------------------------------------------------------------------------------------------- registry

fn reg_str(key: &str, name: &str, value: &str) {
    let data = wide(value);
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
}

fn reg_dword(key: &str, name: &str, value: u32) {
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), REG_DWORD, (&value as *const u32).cast(), 4) };
}

fn reg_get_str(key: &str, name: &str) -> Option<String> {
    let (k, n) = (wide(key), wide(name));
    let mut size = 0u32;
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != 0 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let mut size2 = (buf.len() * 2) as u32;
        if RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size2) != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

// ---------------------------------------------------------------------------------------------- helpers

fn is_running() -> bool {
    unsafe {
        let h = OpenMutexW(0x0010_0000 /* SYNCHRONIZE */, 0, wide(RUNNING_MUTEX).as_ptr());
        if h.is_null() {
            return false;
        }
        windows_sys::Win32::Foundation::CloseHandle(h);
        true
    }
}

/// Ask a running Spectrum (the exe in `dir`) to quit, and wait up to ~10 s for it to go.
fn quit_running(dir: &Path) {
    if !is_running() {
        return;
    }
    let exe = dir.join(APP_EXE);
    if exe.is_file() {
        let _ = Command::new(exe).arg("--quit").creation_flags(CREATE_NO_WINDOW).status();
    }
    for _ in 0..40 {
        if !is_running() {
            std::thread::sleep(Duration::from_millis(300));
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn make_shortcut(link: &Path, target: &Path) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let sl: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        sl.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.to_string())?;
        if let Some(d) = target.parent() {
            let _ = sl.SetWorkingDirectory(&HSTRING::from(d.as_os_str()));
        }
        let _ = sl.SetDescription(&HSTRING::from("Spectrum: Corsair HS80 control"));
        let _ = sl.SetIconLocation(&HSTRING::from(target.as_os_str()), 0);
        let pf: IPersistFile = sl.cast().map_err(|e| e.to_string())?;
        if let Some(d) = link.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        pf.Save(&HSTRING::from(link.as_os_str()), true).map_err(|e| e.to_string())
    }
}

fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    // Write beside, then swap in, so a failure never leaves half a file where the old one was.
    let tmp = path.with_extension("tmp-setup");
    std::fs::write(&tmp, data)?;
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

// ---------------------------------------------------------------------------------------------- install

fn install(silent: bool) -> Result<(), String> {
    let payload = read_payload()?;
    let dir = install_dir()?;
    let updating = dir.join(APP_EXE).is_file();
    if !silent {
        let verb = if updating { "Update Spectrum to" } else { "Install Spectrum" };
        let text = format!("{verb} {VERSION}?\n\nFolder: {}\n\nNo administrator rights are needed. Your settings are kept.", dir.display());
        if message(&text, MB_YESNO | MB_ICONQUESTION) != IDYES {
            return Ok(());
        }
    }
    let was_running = is_running();
    quit_running(&dir);

    let mut size = 0usize;
    for (name, data) in &payload.files {
        let path = dir.join(name.replace('/', "\\"));
        write_file(&path, data).map_err(|e| format!("Could not write a file. Is Spectrum still running?\n\n{}: {e}", path.display()))?;
        size += data.len();
    }
    let uninstaller = dir.join(UNINSTALLER);
    write_file(&uninstaller, &payload.stub).map_err(|e| format!("Could not write the uninstaller.\n\n{e}"))?;
    size += payload.stub.len();
    // 0.5.0 builds shipped the tray app as its own exe; it is one exe now.
    let _ = std::fs::remove_file(dir.join("spectrum-tray.exe"));
    let exe = dir.join(APP_EXE);

    let link_note = match shortcut_path().and_then(|l| make_shortcut(&l, &exe)) {
        Ok(()) => String::new(),
        Err(e) => format!("\n\n(The Start Menu shortcut could not be made: {e})"),
    };
    reg_str(UNINSTALL_KEY, "DisplayName", "Spectrum (Corsair HS80 control)");
    reg_str(UNINSTALL_KEY, "DisplayVersion", VERSION);
    reg_str(UNINSTALL_KEY, "Publisher", "Spectrum");
    reg_str(UNINSTALL_KEY, "InstallLocation", &dir.display().to_string());
    reg_str(UNINSTALL_KEY, "DisplayIcon", &format!("\"{}\"", exe.display()));
    reg_str(UNINSTALL_KEY, "UninstallString", &format!("\"{}\" --uninst", uninstaller.display()));
    reg_str(UNINSTALL_KEY, "QuietUninstallString", &format!("\"{}\" --uninst /S", uninstaller.display()));
    reg_str(UNINSTALL_KEY, "URLInfoAbout", HOME_PAGE);
    reg_dword(UNINSTALL_KEY, "NoModify", 1);
    reg_dword(UNINSTALL_KEY, "NoRepair", 1);
    reg_dword(UNINSTALL_KEY, "EstimatedSize", (size / 1024) as u32);
    // "Start with Windows" was on: point it at the installed exe (the old path may be a build folder or the
    // removed spectrum-tray.exe).
    if reg_get_str(RUN_KEY, RUN_VALUE).is_some() {
        reg_str(RUN_KEY, RUN_VALUE, &format!("\"{}\"", exe.display()));
    }

    let start = if silent {
        was_running
    } else {
        let text = format!("Spectrum {VERSION} is {}.{link_note}\n\nStart it now?", if updating { "updated" } else { "installed" });
        message(&text, MB_YESNO | MB_ICONINFORMATION) == IDYES
    };
    if start {
        let _ = Command::new(&exe).current_dir(&dir).spawn();
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------- uninstall

/// First step, run from the installed `Uninstall.exe`: copy this exe to %TEMP% and hand over to the copy.
fn begin_uninstall(silent: bool) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = me.parent().ok_or("Cannot find the uninstaller.")?.to_path_buf();
    let tmp = std::env::temp_dir().join(format!("spectrum-uninstall-{}.exe", std::process::id()));
    std::fs::copy(&me, &tmp).map_err(|_| "Could not prepare the uninstaller in the temp folder.".to_string())?;
    let mut cmd = Command::new(&tmp);
    cmd.arg("--finish-uninstall").arg(&dir);
    if silent {
        cmd.arg("/S");
    }
    cmd.spawn().map_err(|_| "Could not start the uninstaller.".to_string())?;
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

/// Second step, run from the temp copy: remove everything the installer put on the computer.
fn finish_uninstall(dir: &Path, silent: bool) -> Result<(), String> {
    // Only ever delete the usual folder, whatever the command line says.
    let usual = install_dir()?;
    if !same_path(dir, &usual) || !dir.join(UNINSTALLER).is_file() {
        return Err("Spectrum is not installed in its usual folder; nothing was removed.".into());
    }
    if !silent && message("Remove Spectrum from this computer?", MB_YESNO | MB_ICONQUESTION) != IDYES {
        return Ok(());
    }
    quit_running(dir);
    if let Ok(l) = shortcut_path() {
        let _ = std::fs::remove_file(l);
    }
    unsafe {
        RegDeleteKeyW(HKEY_CURRENT_USER, wide(UNINSTALL_KEY).as_ptr());
        RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_VALUE).as_ptr());
    }
    let mut removed = false;
    for _ in 0..10 {
        if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
            removed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // This copy is running from %TEMP%: let a shell delete it once this process has ended.
    if let Ok(me) = std::env::current_exe() {
        let _ = Command::new("cmd.exe")
            .args(["/d", "/c", "ping -n 3 127.0.0.1 >nul & del /f /q"])
            .arg(&me)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    let kept = "Your settings in %APPDATA%\\Spectrum are kept. Delete that folder if you do not want them.";
    if !silent {
        if removed {
            message(&format!("Spectrum was removed.\n\n{kept}"), MB_OK | MB_ICONINFORMATION);
        } else {
            message(
                &format!("Spectrum was removed except some files in {} that are still in use. Delete the folder after a restart.\n\n{kept}", dir.display()),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }
    Ok(())
}

fn main() {
    spectrum::harden_process();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let silent = args.iter().any(|a| a.eq_ignore_ascii_case("/S"));
    let result = match args.first().map(String::as_str) {
        Some("--uninst") => begin_uninstall(silent),
        Some("--finish-uninstall") => match args.get(1) {
            Some(d) => finish_uninstall(Path::new(d), silent),
            None => Err("Cannot find the uninstaller.".into()),
        },
        _ => install(silent),
    };
    if let Err(e) = result {
        if !silent {
            message(&e, MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, data: &[u8]) -> Vec<u8> {
        let mut v = (name.len() as u16).to_le_bytes().to_vec();
        v.extend(name.as_bytes());
        v.extend((data.len() as u32).to_le_bytes());
        v.extend(data);
        v
    }

    #[test]
    fn entries_round_trip() {
        let mut b = entry("spectrum.exe", b"MZ123");
        b.extend(entry("sub\\LICENSE", b""));
        let f = parse_entries(&b).unwrap();
        assert_eq!(f, vec![("spectrum.exe".to_string(), b"MZ123".to_vec()), ("sub\\LICENSE".to_string(), vec![])]);
        assert!(parse_entries(&[]).unwrap().is_empty());
    }

    #[test]
    fn damaged_payloads_are_errors_not_panics() {
        let good = entry("spectrum.exe", b"abcdef");
        for cut in 1..good.len() {
            assert!(parse_entries(&good[..cut]).is_err(), "cut at {cut}");
        }
        assert!(parse_entries(&[0xff, 0xff, 1]).is_err());
    }

    #[test]
    fn names_cannot_escape_the_install_folder() {
        for bad in ["", "..\\x", "a\\..\\b", "C:\\x", "/abs", "a//b", "a:b", ".", "a\\", "x\u{1}y"] {
            assert!(!safe_name(bad), "{bad:?}");
            assert!(parse_entries(&entry(bad, b"x")).is_err(), "{bad:?}");
        }
        for good in ["spectrum.exe", "LICENSE", "voice\\battery-1.mp3", "voice/x.mp3"] {
            assert!(safe_name(good), "{good:?}");
        }
    }

    #[test]
    fn uninstall_only_touches_the_usual_folder() {
        assert!(same_path(Path::new(r"C:\Users\A\AppData\Local\Programs\Spectrum\"), Path::new(r"c:\users\a\appdata\local\programs\spectrum")));
        assert!(!same_path(Path::new(r"C:\Users\A"), Path::new(r"C:\Users\A\AppData\Local\Programs\Spectrum")));
    }
}
