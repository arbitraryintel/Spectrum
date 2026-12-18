//! Spectrum tray app: `spectrum-tray [--force]`. `--force` writes even while iCUE runs (not recommended).
#![windows_subsystem = "windows"]

fn main() {
    spectrum::harden_process();
    let force = std::env::args().any(|a| a == "--force");
    spectrum::app::run(force);
}
