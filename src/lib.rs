//! Spectrum: control for the Corsair HS80 RGB Wireless headset (clean-room; see docs/).

pub mod app;
pub mod audio;
pub mod config;
pub mod device;
pub mod wheel;
pub mod cue;
pub mod update;
pub mod worker;

/// Process-wide hardening, called first thing by both executables: DLLs loaded later (audio, speech, Media
/// Foundation, HID) are searched only in the exe's folder and System32, never the current directory or PATH,
/// so a planted DLL in either cannot be loaded into Spectrum.
pub fn harden_process() {
    use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, SetDefaultDllDirectories};
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    }
}
