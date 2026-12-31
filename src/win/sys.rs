//! Small Win32 helpers.
use super::dialog;
use std::{ffi::c_void, ptr};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() }

pub fn from_wide(s: &[u16]) -> String {
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..end])
}

pub fn fonts_dir() -> String {
    format!("{}\\Fonts", std::env::var("WINDIR").unwrap_or("C:\\Windows".into()))
}

/// The plain Windows box is only used if the app's own pop-up cannot be drawn.
fn message(text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(ptr::null_mut(), wide(text).as_ptr(), wide("HUD Widget").as_ptr(), flags | MB_SETFOREGROUND | MB_TOPMOST) }
}

pub fn ask(text: &str) -> bool {
    dialog::show(text, true).unwrap_or_else(|| message(text, MB_YESNO | MB_ICONQUESTION) == IDYES)
}

pub fn tell(text: &str) {
    if dialog::show(text, false).is_none() { message(text, MB_OK | MB_ICONINFORMATION); }
}

/// Loads a system DLL from System32 only, so a planted file elsewhere is never used.
pub fn load(dll: &str) -> Option<HMODULE> {
    let h = unsafe { LoadLibraryExW(wide(dll).as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    (!h.is_null()).then_some(h)
}

/// # Safety
/// `T` must be the function pointer type matching the export.
pub unsafe fn proc<T: Copy>(module: HMODULE, name: &[u8]) -> Option<T> {
    let f = GetProcAddress(module, name.as_ptr())?;
    Some(std::mem::transmute_copy::<_, T>(&f))
}

pub fn shell(verb: &str, file: &str, args: &str) -> bool {
    unsafe {
        ShellExecuteW(ptr::null_mut(), wide(verb).as_ptr(), wide(file).as_ptr(), wide(args).as_ptr(), ptr::null(), SW_SHOWNORMAL) as isize > 32
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 { return false; }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0;
        let ok = GetTokenInformation(token, TokenElevation, &mut e as *mut _ as *mut c_void, 4, &mut len);
        CloseHandle(token);
        ok != 0 && e.TokenIsElevated != 0
    }
}

pub fn enable_privilege(name: &str) -> bool {
    unsafe {
        let mut token: HANDLE = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 { return false; }
        let mut p: TOKEN_PRIVILEGES = std::mem::zeroed();
        p.PrivilegeCount = 1;
        p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let ok = LookupPrivilegeValueW(ptr::null(), wide(name).as_ptr(), &mut p.Privileges[0].Luid) != 0
            && AdjustTokenPrivileges(token, 0, &p, 0, ptr::null_mut(), ptr::null_mut()) != 0
            && GetLastError() == 0;
        CloseHandle(token);
        ok
    }
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_enabled() -> bool {
    unsafe {
        let mut len = 0;
        RegGetValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide("HudWidget").as_ptr(), RRF_RT_REG_SZ,
                     ptr::null_mut(), ptr::null_mut(), &mut len) == 0
    }
}

pub fn set_autostart(on: bool) {
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let value = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide("HudWidget").as_ptr(), REG_SZ,
                            value.as_ptr() as *const c_void, (value.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide("HudWidget").as_ptr());
        }
    }
}
