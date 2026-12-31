//! First run: copy to the user's Programs folder and make shortcuts. No admin needed.
use super::sys::*;
use std::{ffi::c_void, path::PathBuf, ptr};
use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const WINDOW_CLASS: &str = "HudWidgetRs";

fn env_dir(name: &str) -> PathBuf { PathBuf::from(std::env::var_os(name).unwrap_or_default()) }
pub fn data_dir() -> PathBuf { env_dir("LOCALAPPDATA").join("HudWidget") }
fn install_dir() -> PathBuf { env_dir("LOCALAPPDATA").join("Programs").join("HudWidget") }
fn target() -> PathBuf { install_dir().join("HudWidget.exe") }

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let mut p: *mut u16 = ptr::null_mut();
        let ok = SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut p) >= 0;
        let result = if ok {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            Some(PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, len))))
        } else { None };
        CoTaskMemFree(p as *const c_void);
        result
    }
}

fn shortcuts() -> Vec<PathBuf> {
    [&FOLDERID_Desktop, &FOLDERID_Programs].iter()
        .filter_map(|id| known_folder(id)).map(|d| d.join("HUD Widget.lnk")).collect()
}

/// Calls method `index` of a COM object's vtable.
unsafe fn method<T: Copy>(object: *mut c_void, index: usize) -> T {
    let table = *(object as *const *const *const c_void);
    std::mem::transmute_copy::<*const c_void, T>(&*table.add(index))
}

unsafe fn make_shortcut(link: &std::path::Path, exe: &std::path::Path) -> bool {
    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
    const IID_SHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
    const IID_PERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);
    type SetStr = unsafe extern "system" fn(*mut c_void, *const u16) -> i32;
    type Query = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
    type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;

    let mut shell: *mut c_void = ptr::null_mut();
    if CoCreateInstance(&CLSID_SHELL_LINK, ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_SHELL_LINK_W, &mut shell) < 0 { return false; }
    let path = |p: &std::path::Path| wide(&p.to_string_lossy());
    method::<SetStr>(shell, 20)(shell, path(exe).as_ptr()); // SetPath
    if let Some(dir) = exe.parent() { method::<SetStr>(shell, 9)(shell, path(dir).as_ptr()); } // SetWorkingDirectory
    let mut file: *mut c_void = ptr::null_mut();
    let mut ok = false;
    if method::<Query>(shell, 0)(shell, &IID_PERSIST_FILE, &mut file) >= 0 {
        ok = method::<Save>(file, 6)(file, path(link).as_ptr(), 1) >= 0;
        method::<Release>(file, 2)(file);
    }
    method::<Release>(shell, 2)(shell);
    ok
}

/// Asks a running copy to exit so its file can be replaced.
fn close_running() {
    unsafe {
        for _ in 0..50 {
            let w = FindWindowW(wide(WINDOW_CLASS).as_ptr(), ptr::null());
            if w.is_null() { break; }
            PostMessageW(w, WM_APP + 9, 0, 0);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

/// Returns true when the current process should keep running as the app.
pub fn ensure_installed() -> bool {
    let Ok(me) = std::env::current_exe() else { return true };
    let dest = target();
    if me.to_string_lossy().eq_ignore_ascii_case(&dest.to_string_lossy()) { return true; }
    if !ask("Set up HUD Widget on this PC?\n\nIt is copied to your user folder and gets a shortcut on the Desktop and in the Start menu. No administrator rights needed.") {
        return false;
    }
    close_running();
    let copied = std::fs::create_dir_all(install_dir()).and_then(|_| std::fs::copy(&me, &dest));
    if let Err(e) = copied {
        tell(&format!("Setup failed: {e}\n\nExit HUD Widget from the tray icon and try again."));
        return false;
    }
    // Drop the "downloaded from the internet" mark from the installed copy.
    let _ = std::fs::remove_file(format!("{}:Zone.Identifier", dest.display()));
    let made = unsafe { shortcuts().iter().map(|l| make_shortcut(l, &dest)).filter(|&ok| ok).count() };
    if made == 0 { tell(&format!("Installed, but no shortcut could be made. The app is here:\n{}", dest.display())); }
    if !shell("open", &dest.to_string_lossy(), "") { tell("Installed, but it could not be started. Use the Desktop shortcut."); }
    false
}

pub fn uninstall() {
    set_autostart(false);
    for link in shortcuts() { let _ = std::fs::remove_file(link); }
    let _ = std::fs::remove_dir_all(data_dir());
    tell("Shortcuts and settings were removed. Delete the HudWidget folder that opens now to finish.");
    shell("open", &env_dir("LOCALAPPDATA").join("Programs").to_string_lossy(), "");
}
