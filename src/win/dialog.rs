//! Pop-ups drawn like the rest of the app, in place of the Windows message boxes.
use super::{app, install, sys::*};
use crate::gfx::Fonts;
use crate::model::Settings;
use crate::ui::{self, Action, Frame};
use std::cell::{Cell, RefCell};
use std::{mem, ptr};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "HudDialogRs";

thread_local! {
    static FRAME: RefCell<Option<Frame>> = const { RefCell::new(None) };
    static ANSWER: Cell<Option<bool>> = const { Cell::new(None) };
    static OPEN: Cell<bool> = const { Cell::new(false) };
}

pub fn is_open() -> bool { OPEN.get() }

/// Shows the pop-up and waits for the answer. None means it could not be drawn.
pub fn show(text: &str, question: bool) -> Option<bool> {
    if is_open() { return Some(false); }
    let mut fonts = Fonts::load(&fonts_dir())?;
    let settings: Settings = std::fs::read(install::data_dir().join("settings.json")).ok()
        .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let settings = settings.normalize();
    unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let name = wide(CLASS);
        let mut wc: WNDCLASSW = mem::zeroed();
        wc.lpfnWndProc = Some(proc_);
        wc.hInstance = instance;
        wc.lpszClassName = name.as_ptr();
        wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
        wc.hIcon = LoadIconW(instance, 1 as *const u16);
        RegisterClassW(&wc); // fails harmlessly the second time

        // Open on the screen the mouse is on.
        let mut cursor = POINT { x: 0, y: 0 };
        GetCursorPos(&mut cursor);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST), &mut info);
        let area = info.rcWork;

        let hwnd = CreateWindowExW(WS_EX_LAYERED | WS_EX_TOPMOST, name.as_ptr(), wide("HUD Widget").as_ptr(), WS_POPUP,
                                   area.left, area.top, 10, 10, ptr::null_mut(), ptr::null_mut(), instance, ptr::null());
        if hwnd.is_null() { return None; }
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let frame = ui::dialog(&mut fonts, scale, text, question, &settings);
        let (w, h) = (frame.canvas.w as i32, frame.canvas.h as i32);
        SetWindowPos(hwnd, HWND_TOPMOST, area.left + (area.right - area.left - w) / 2,
                     area.top + (area.bottom - area.top - h) / 2, 0, 0, SWP_NOSIZE);
        app::present(hwnd, &frame);
        FRAME.set(Some(frame));
        ANSWER.set(None);
        OPEN.set(true);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);

        let mut msg: MSG = mem::zeroed();
        while ANSWER.get().is_none() {
            if GetMessageW(&mut msg, ptr::null_mut(), 0, 0) <= 0 {
                PostQuitMessage(msg.wParam as i32); // let the main loop quit too
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        OPEN.set(false);
        FRAME.set(None);
        DestroyWindow(hwnd);
        Some(ANSWER.get().unwrap_or(false))
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let hit = || FRAME.with_borrow(|f| f.as_ref().and_then(|f| f.hit((lp & 0xFFFF) as i16 as f32, ((lp >> 16) & 0xFFFF) as i16 as f32)));
    match msg {
        WM_LBUTTONDOWN => {
            if hit().is_none() {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
            }
        }
        WM_LBUTTONUP => { if let Some(Action::Answer(a)) = hit() { ANSWER.set(Some(a)); } }
        WM_KEYDOWN if wp as u16 == VK_RETURN => ANSWER.set(Some(true)),
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => ANSWER.set(Some(false)),
        WM_CLOSE => ANSWER.set(Some(false)),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
