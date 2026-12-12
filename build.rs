//! Embeds the application icon (assets/dokohon.ico) into the exe as
//! resource id 1, so Explorer, the taskbar and the tray all show it.
//! The runtime loads it in `application_icon()` (src/main.rs).
//!
//! Uses rc.exe from the Windows SDK directly; no extra crates.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/dokohon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest_dir.join("assets").join("dokohon.ico");
    assert!(ico.is_file(), "icon file not found: {}", ico.display());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    // Generate the .rc in OUT_DIR so the icon path inside it can be
    // absolute (rc.exe resolves relative paths against its own working
    // directory, which is not guaranteed to be the project root).
    let rc_path = out_dir.join("dokohon.rc");
    let res_path = out_dir.join("dokohon.res");
    let ico_rc = ico.to_string_lossy().replace('\\', "\\\\");
    std::fs::write(&rc_path, format!("1 ICON \"{ico_rc}\"\n")).unwrap();

    let rc_exe = find_rc_exe().expect("rc.exe (Windows SDK) not found");
    let status = Command::new(&rc_exe)
        .arg(format!("/fo{}", res_path.display()))
        .arg(&rc_path)
        .status()
        .expect("failed to run rc.exe");
    assert!(status.success(), "rc.exe failed: {status}");
    println!("cargo:rustc-link-arg={}", res_path.display());
}

/// Finds the newest x64 rc.exe under the Windows 10 SDK bin folder.
fn find_rc_exe() -> Option<PathBuf> {
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(kits)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .map(|p| p.join("x64").join("rc.exe"))
        .filter(|p| p.is_file())
        .collect();
    candidates.sort();
    candidates.pop()
}
