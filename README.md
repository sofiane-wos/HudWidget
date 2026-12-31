# HUD Widget 3 (Rust)

One `HudWidget.exe`. Run it and it offers to set itself up (copy to
`%LOCALAPPDATA%\Programs\HudWidget`, Desktop and Start menu shortcuts). Right-click the tray
icon for settings, overlay, uninstall and exit. `--portable` skips setup, `--demo` shows fake data.

## Readings
| Reading | Source | Needs |
|---|---|---|
| CPU load, clock, RAM | Windows | nothing |
| GPU temperature, fan | Windows graphics kernel; NVML (NVIDIA), ADL (AMD) | vendor driver |
| GPU load, VRAM | performance counters; NVML | nothing |
| Hotspot, VRAM temperature | NvAPI (NVIDIA), ADL (AMD) | card must report it |
| CPU temperature | PawnIO | driver installed and Administrator |
| FPS of the game in front | Windows event tracing (ETW) | your permission and Administrator |
| Drive temperatures | Windows storage query | drive must report it |
| Fans, motherboard | LibreHardwareMonitor web server on port 8085 | optional, run it yourself |

Gaming ping is a TCP connect to a public cloud server plus an assumed 5-25 ms, not match ping.
The overlay is a normal topmost window (no game injection): use borderless or windowed
fullscreen. Glass (on/off for app and overlay) is a translucent tint, not a blur. Set overlay size and position
in Settings, or press Move to drag it. Resize either window by dragging its bottom-right corner
(unlock first). Choose the overlay rows in Settings > Show in overlay.

## Source layout
`src/model.rs` logic, `src/ui.rs` pages, `src/gfx.rs` renderer, `src/win/` Windows code.

## Build
On Windows with Rust: `rustup target add x86_64-pc-windows-gnu`, install MinGW-w64, then
`cargo build --release --target x86_64-pc-windows-gnu`. Tests: `cargo test`.

## Third-party
`assets/IntelMSR.bin`, `AMDFamily17.bin`: signed modules from PawnIO.Modules 0.1.6, LGPL-2.1
(see `assets/PawnIO-modules-LICENSE.txt`, source https://github.com/namazso/PawnIO.Modules).
NvAPI and ADL constants follow LibreHardwareMonitor (MPL-2.0).
