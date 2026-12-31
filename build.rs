use std::{env, process::Command};

// Embeds the icon and manifest into the .exe.
fn main() {
    println!("cargo:rerun-if-changed=assets");
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        return;
    }
    let out = env::var("OUT_DIR").unwrap() + "/res.o";
    let windres = env::var("WINDRES").unwrap_or_else(|_| "x86_64-w64-mingw32-windres".into());
    let ok = Command::new(windres)
        .args(["--include-dir", "assets", "assets/app.rc", "-O", "coff", "-o", &out])
        .status()
        .expect("windres not found")
        .success();
    assert!(ok, "windres failed");
    println!("cargo:rustc-link-arg-bins={out}");
}
