// Embed the application manifest in the tray app (common controls v6 for modern-looking controls,
// system DPI awareness). MSVC linker only.
fn main() {
    let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("spectrum-tray.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=spectrum-tray=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bin=spectrum-tray=/MANIFESTINPUT:{}", manifest.display());
    }
}
