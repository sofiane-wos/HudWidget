//! Frame counter in the style of PresentMon: it listens to the "frame presented" events Windows
//! already emits (ETW). Nothing is injected into any game. Starting a trace needs Administrator
//! (or membership of "Performance Log Users"). Runs only while FPS is shown in the overlay.
use super::sys::wide;
use crate::model::FrameClock;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::{mem, ptr, thread::JoinHandle, time::{Duration, Instant}};
use windows_sys::core::GUID;
use windows_sys::Win32::System::Diagnostics::Etw::*;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetForegroundWindow, GetWindowThreadProcessId};

const SESSION: &str = "HudWidgetFps";
const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9); // Direct3D 10-12
const D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
const KERNEL: GUID = GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D); // Vulkan, OpenGL

/// Per process: (frames seen by the graphics API, frames seen by the kernel).
type Table = Mutex<HashMap<u32, (FrameClock, FrameClock)>>;

#[repr(C)]
struct Properties {
    base: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn properties() -> Properties {
    let mut p: Properties = unsafe { mem::zeroed() };
    p.base.Wnode.BufferSize = mem::size_of::<Properties>() as u32;
    p.base.Wnode.Flags = 0x0002_0000; // WNODE_FLAG_TRACED_GUID
    p.base.Wnode.ClientContext = 1; // high resolution timer
    p.base.LogFileMode = 0x100; // real time
    p.base.BufferSize = 64; // KB
    p.base.MinimumBuffers = 4;
    p.base.MaximumBuffers = 32;
    p.base.FlushTimer = 1;
    p.base.LoggerNameOffset = mem::offset_of!(Properties, name) as u32;
    p
}

/// Stops the session, including one left behind by a crash.
pub fn stop_session() {
    let mut p = properties();
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, wide(SESSION).as_ptr(), &mut p.base, EVENT_TRACE_CONTROL_STOP); }
}

unsafe fn enable(session: CONTROLTRACE_HANDLE, provider: &GUID, keywords: u64, event: u16) -> bool {
    // Only the single "present" event is delivered, which keeps the cost very low.
    let mut ids: EVENT_FILTER_EVENT_ID = mem::zeroed();
    ids.FilterIn = 1;
    ids.Count = 1;
    ids.Events = [event];
    let mut filter = EVENT_FILTER_DESCRIPTOR {
        Ptr: &ids as *const _ as u64,
        Size: mem::size_of::<EVENT_FILTER_EVENT_ID>() as u32,
        Type: EVENT_FILTER_TYPE_EVENT_ID,
    };
    let mut parameters: ENABLE_TRACE_PARAMETERS = mem::zeroed();
    parameters.Version = ENABLE_TRACE_PARAMETERS_VERSION_2;
    parameters.EnableFilterDesc = &mut filter;
    parameters.FilterDescCount = 1;
    EnableTraceEx2(session, provider, EVENT_CONTROL_CODE_ENABLE_PROVIDER, 5, keywords, 0, 0, &parameters) == 0
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    let r = &*record;
    let header = &r.EventHeader;
    let (guid, id) = (header.ProviderId.data1, header.EventDescriptor.Id);
    let kernel = match (guid, id) {
        (0xCA11C036, 42) | (0x783ACA0A, 1) => false,
        (0x802EC45A, 184) => true,
        _ => return,
    };
    // DXGI presents flagged DXGI_PRESENT_TEST draw nothing. Data: swap chain pointer, then flags.
    if guid == 0xCA11C036 {
        let pointer = if header.Flags & 0x20 != 0 { 4 } else { 8 }; // 0x20 = 32-bit process
        if r.UserDataLength as usize >= pointer + 4 && !r.UserData.is_null() {
            let flags = ptr::read_unaligned((r.UserData as *const u8).add(pointer) as *const u32);
            if flags & 1 != 0 { return; }
        }
    }
    let table = &*(r.UserContext as *const Table);
    if let Ok(mut t) = table.lock() {
        if t.len() > 256 { t.clear(); }
        let entry = t.entry(header.ProcessId).or_default();
        let clock = if kernel { &mut entry.1 } else { &mut entry.0 };
        clock.add(header.TimeStamp); // 100 ns units
    }
}

pub struct Tracer {
    table: Arc<Table>,
    consumer: PROCESSTRACE_HANDLE,
    thread: Option<JoinHandle<()>>,
    /// Last good reading: (process, fps, when).
    last: Option<(u32, f64, Instant)>,
}

/// Store apps sit inside a frame window owned by another process; find the real one.
unsafe extern "system" fn find_child(hwnd: HWND, data: LPARAM) -> BOOL {
    let ids = &mut *(data as *mut (u32, u32)); // (frame owner, child owner)
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != ids.0 { ids.1 = pid; return 0; }
    1
}

impl Tracer {
    pub fn new() -> Result<Tracer, &'static str> {
        stop_session();
        let name = wide(SESSION);
        let mut p = properties();
        let mut session = CONTROLTRACE_HANDLE { Value: 0 };
        unsafe {
            match StartTraceW(&mut session, name.as_ptr(), &mut p.base) {
                0 => {}
                5 => return Err("needs admin"),
                _ => return Err("unavailable"),
            }
            let a = enable(session, &DXGI, 0x8000_0000_0000_0002, 42);
            let b = enable(session, &D3D9, 0x8000_0000_0000_0002, 1);
            let c = enable(session, &KERNEL, 0x0800_0001, 184);
            if !(a || b || c) { stop_session(); return Err("unavailable"); }

            let table: Arc<Table> = Arc::default();
            let mut logger = wide(SESSION);
            let mut log: EVENT_TRACE_LOGFILEW = mem::zeroed();
            log.LoggerName = logger.as_mut_ptr();
            log.Anonymous1.ProcessTraceMode = 0x100 | 0x1000_0000; // real time, event records
            log.Anonymous2.EventRecordCallback = Some(on_event);
            log.Context = Arc::as_ptr(&table) as *mut _;
            let consumer = OpenTraceW(&mut log);
            if consumer.Value == u64::MAX { stop_session(); return Err("unavailable"); }

            let keep = table.clone(); // the callback's context must outlive the thread
            let handle = consumer.Value;
            let thread = std::thread::spawn(move || {
                let handle = PROCESSTRACE_HANDLE { Value: handle };
                ProcessTrace(&handle, 1, ptr::null(), ptr::null()); // returns when the session stops
                drop(keep);
            });
            Ok(Tracer { table, consumer, thread: Some(thread), last: None })
        }
    }

    /// The session was stopped by something else.
    pub fn is_dead(&self) -> bool { self.thread.as_ref().is_none_or(|t| t.is_finished()) }

    /// Frames per second of the program in front.
    pub fn sample(&mut self) -> Option<f64> {
        let (front, child) = unsafe {
            let window = GetForegroundWindow();
            let mut ids = (0u32, 0u32);
            GetWindowThreadProcessId(window, &mut ids.0);
            EnumChildWindows(window, Some(find_child), &mut ids as *mut _ as LPARAM);
            ids
        };
        let mut found = None;
        if let Ok(mut t) = self.table.lock() {
            for (id, (api, kernel)) in t.iter_mut() {
                let (a, k) = (api.take(), kernel.take());
                if (*id == front || *id == child) && *id != std::process::id() {
                    if let Some(fps) = a.or(k) { found = Some((*id, fps)); }
                }
            }
        }
        if let Some((id, fps)) = found { self.last = Some((id, fps, Instant::now())); }
        // Events arrive in batches: keep the number for a moment instead of flickering.
        self.last.filter(|l| (l.0 == front || l.0 == child) && l.2.elapsed() < Duration::from_secs(3)).map(|l| l.1)
    }
}

impl Drop for Tracer {
    fn drop(&mut self) {
        stop_session();
        unsafe { CloseTrace(self.consumer); }
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}
