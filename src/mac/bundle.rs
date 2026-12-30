//! `vrompt app`: puts the built program into Vrompt.app, next to itself. As an app macOS remembers what it may do, and it has no
//! place in the Dock.
use crate::settings::here;
use std::path::Path;
use std::process::Command;

fn plist() -> String {
    let text = |k: &str, v: &str| format!("<key>{k}</key><string>{v}</string>\n");
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n");
    for (k, v) in [
        ("CFBundleIdentifier", super::tray::ID), ("CFBundleName", "Vrompt"), ("CFBundleExecutable", "vrompt"), ("CFBundleIconFile", "vrompt"),
        ("CFBundlePackageType", "APPL"), ("CFBundleShortVersionString", env!("CARGO_PKG_VERSION")), ("CFBundleVersion", env!("CARGO_PKG_VERSION")), ("LSMinimumSystemVersion", "14.0"),
        ("NSMicrophoneUsageDescription", "Your voice goes into the recording and is turned into text on this Mac."),
        ("NSScreenCaptureUsageDescription", "The screen is recorded while you explain something."),
        ("NSAudioCaptureUsageDescription", "What the Mac plays goes into the recording; the menu turns that off."),
    ] { s += &text(k, v) }
    s + "<key>LSUIElement</key><true/>\n<key>NSHighResolutionCapable</key><true/>\n</dict></plist>\n"
}

pub fn run() -> Result<(), String> {
    let app = here().join("Vrompt.app");
    make(&here(), &app)?;
    println!("{}\nMove it wherever you like and open it.", app.display());
    Ok(())
}

fn make(from: &Path, app: &Path) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    if app.exists() { std::fs::remove_dir_all(app).map_err(e)? } // the one made before
    let (bin, res) = (app.join("Contents/MacOS"), app.join("Contents/Resources"));
    std::fs::create_dir_all(&bin).and_then(|_| std::fs::create_dir_all(&res)).map_err(e)?;
    std::fs::copy(std::env::current_exe().map_err(e)?, bin.join("vrompt")).map_err(e)?;
    // Copy any engine dylibs placed next to the binary (otherwise Vrompt uses ~/Library/Application Support/vrompt/engine).
    let engine_src = from.join("engine");
    if engine_src.is_dir() {
        let engine_dst = bin.join("engine");
        std::fs::create_dir_all(&engine_dst).map_err(e)?;
        for f in std::fs::read_dir(&engine_src).map_err(e)?.flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|x| x == "dylib")) {
            std::fs::copy(&f, engine_dst.join(f.file_name().unwrap())).map_err(e)?;
        }
    }
    std::fs::write(res.join("vrompt.icns"), include_bytes!("../../art/vrompt.icns")).map_err(e)?;
    std::fs::write(res.join("LICENSE"), include_str!("../../LICENSE")).map_err(e)?;
    std::fs::write(app.join("Contents/Info.plist"), plist()).map_err(e)?;
    let s = Command::new("codesign").args(["--force", "--deep", "--sign", "-"]).arg(app).status().map_err(e)?;
    if s.success() { Ok(()) } else { Err("codesign failed".into()) }
}
