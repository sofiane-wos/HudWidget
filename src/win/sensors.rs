//! Hardware readings without .NET. Create `Sensors` only after Hardware consent.
//!   GPU:  Windows graphics kernel (any vendor) + NVML/NvAPI (NVIDIA) + ADL (AMD)
//!   CPU:  Windows counters; temperature needs PawnIO and Administrator
//!   Disks: Windows storage temperature query
//!   Fans/board: read from LibreHardwareMonitor's local web server if it is running
//! NvAPI and ADL constants follow LibreHardwareMonitor (MPL-2.0).
use super::sys::*;
use crate::model::Hardware;
use std::io::{Read, Write};
use std::time::{Duration, Instant};
use std::{ffi::c_void, mem, ptr};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::ProcessStatus::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

const GB: f64 = 1024.0 * 1024.0 * 1024.0;

pub fn driver_installed() -> bool {
    use windows_sys::Win32::System::Registry::*;
    let key = wide(r"SYSTEM\CurrentControlSet\Services\PawnIO");
    unsafe {
        let mut h: HKEY = ptr::null_mut();
        let ok = RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, KEY_READ, &mut h) == 0;
        if ok { RegCloseKey(h); }
        ok
    }
}

pub fn memory() -> (Option<f64>, Option<f64>, Option<f64>) {
    unsafe {
        let mut m: MEMORYSTATUSEX = mem::zeroed();
        m.dwLength = mem::size_of::<MEMORYSTATUSEX>() as u32;
        let ok = GlobalMemoryStatusEx(&mut m) != 0;
        let mut p: PERFORMANCE_INFORMATION = mem::zeroed();
        let size = mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        let cache = (K32GetPerformanceInfo(&mut p, size) != 0).then(|| p.SystemCache as f64 * p.PageSize as f64 / GB);
        (ok.then(|| (m.ullTotalPhys - m.ullAvailPhys) as f64 / GB), ok.then(|| m.ullTotalPhys as f64 / GB), cache)
    }
}

/// Empties the standby list (file cache). Needs Administrator.
pub fn purge_cache() -> Result<(), String> {
    if !enable_privilege("SeProfileSingleProcessPrivilege") { return Err("Windows did not grant the permission.".into()); }
    type NtSet = unsafe extern "system" fn(i32, *const c_void, u32) -> i32;
    unsafe {
        let ntdll = load("ntdll.dll").ok_or("ntdll missing")?;
        let set: NtSet = proc(ntdll, b"NtSetSystemInformation\0").ok_or("Not supported on this Windows")?;
        let command: i32 = 4; // MemoryPurgeStandbyList
        let status = set(80, &command as *const i32 as *const c_void, 4);
        if status == 0 { Ok(()) } else { Err(format!("Windows refused (0x{status:08X}).")) }
    }
}

// ---- performance counters ----

struct Pdh { query: isize, perf: isize, freq: isize, engines: isize, vram: isize }

impl Pdh {
    fn new() -> Option<Self> {
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(ptr::null(), 0, &mut query) != 0 { return None; }
            let add = |path: &str| {
                let mut c = 0isize;
                PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, &mut c);
                c
            };
            let p = Pdh {
                query,
                perf: add(r"\Processor Information(_Total)\% Processor Performance"),
                freq: add(r"\Processor Information(_Total)\Processor Frequency"),
                engines: add(r"\GPU Engine(*engtype_3D)\Utilization Percentage"),
                vram: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
            };
            PdhCollectQueryData(query);
            Some(p)
        }
    }

    fn value(counter: isize) -> Option<f64> {
        unsafe {
            let mut v: PDH_FMT_COUNTERVALUE = mem::zeroed();
            (PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE | 0x8000 /* NOCAP100 */, ptr::null_mut(), &mut v) == 0 && v.CStatus <= 1)
                .then(|| v.Anonymous.doubleValue)
        }
    }

    /// Sum of all instances whose name contains `filter`.
    fn sum(counter: isize, filter: &str) -> Option<f64> {
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, ptr::null_mut());
            if size == 0 { return None; }
            let mut buf = vec![0u64; size as usize / 8 + 1];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 { return None; }
            let mut total = None;
            for i in 0..count as usize {
                let item = &*items.add(i);
                let len = (0..).take_while(|&k| *item.szName.add(k) != 0).count();
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(item.szName, len)).to_lowercase();
                if name.contains(filter) && item.FmtValue.CStatus <= 1 {
                    total = Some(total.unwrap_or(0.0) + item.FmtValue.Anonymous.doubleValue);
                }
            }
            total
        }
    }
}

impl Drop for Pdh {
    fn drop(&mut self) { unsafe { PdhCloseQuery(self.query); } }
}

// ---- GPU: Windows graphics kernel ----

#[repr(C)] #[derive(Clone, Copy)] struct Luid { low: u32, high: i32 }
#[repr(C)] #[derive(Clone, Copy)] struct AdapterEntry { handle: u32, luid: Luid, sources: u32, precise: i32 }
#[repr(C)] struct EnumAdapters { count: u32, adapters: *mut AdapterEntry }
#[repr(C)] struct QueryInfo { handle: u32, kind: u32, data: *mut c_void, size: u32 }
#[repr(C)] #[derive(Default)]
struct PerfData { physical: u32, memory_hz: u64, max_memory_hz: u64, max_memory_oc: u64, bandwidth: u64, pcie: u64,
                  fan_rpm: u32, power: u32, temperature: u32, override_state: u8 }

struct Kmt {
    enumerate: unsafe extern "system" fn(*mut EnumAdapters) -> i32,
    query: unsafe extern "system" fn(*mut QueryInfo) -> i32,
    close: unsafe extern "system" fn(*const u32) -> i32,
}

struct Gpu { name: String, luid: Luid, vram_total: f64, handle: u32 }

impl Kmt {
    fn new() -> Option<Self> {
        let gdi = load("gdi32.dll")?;
        unsafe {
            Some(Kmt {
                enumerate: proc(gdi, b"D3DKMTEnumAdapters2\0")?,
                query: proc(gdi, b"D3DKMTQueryAdapterInfo\0")?,
                close: proc(gdi, b"D3DKMTCloseAdapter\0")?,
            })
        }
    }

    unsafe fn info<T>(&self, handle: u32, kind: u32, out: &mut T) -> bool {
        let mut q = QueryInfo { handle, kind, data: out as *mut T as *mut c_void, size: mem::size_of::<T>() as u32 };
        (self.query)(&mut q) == 0
    }

    /// The adapter with the most dedicated video memory.
    fn best(&self) -> Option<Gpu> {
        unsafe {
            let mut list = [AdapterEntry { handle: 0, luid: Luid { low: 0, high: 0 }, sources: 0, precise: 0 }; 16];
            let mut e = EnumAdapters { count: 16, adapters: list.as_mut_ptr() };
            if (self.enumerate)(&mut e) != 0 { return None; }
            let mut best: Option<Gpu> = None;
            for a in &list[..(e.count as usize).min(16)] {
                let mut memory = [0u64; 3];       // dedicated video, dedicated system, shared
                let mut names = [0u16; 260 * 4];  // adapter, bios, dac, chip
                self.info(a.handle, 3, &mut memory);
                self.info(a.handle, 8, &mut names);
                let name = from_wide(&names[..260]);
                let total = memory[0] as f64 / GB;
                if name.is_empty() || name.contains("Basic Render") || best.as_ref().is_some_and(|b| b.vram_total >= total) {
                    (self.close)(&a.handle);
                    continue;
                }
                if let Some(old) = best.replace(Gpu { name, luid: a.luid, vram_total: total, handle: a.handle }) {
                    (self.close)(&old.handle);
                }
            }
            best
        }
    }
}

// ---- GPU: NVIDIA ----

#[repr(C)] struct Utilization { gpu: u32, memory: u32 }
#[repr(C)] struct NvMemory { total: u64, free: u64, used: u64 }
#[repr(C)] struct ThermalSensors { version: u32, mask: u32, reserved: [i32; 8], temps: [i32; 32] }
type Dev = *mut c_void;
type ReadU32 = unsafe extern "C" fn(Dev, *mut u32) -> i32;

struct Nvml {
    device: Dev,
    temperature: unsafe extern "C" fn(Dev, u32, *mut u32) -> i32,
    utilization: unsafe extern "C" fn(Dev, *mut Utilization) -> i32,
    memory: unsafe extern "C" fn(Dev, *mut NvMemory) -> i32,
    power: ReadU32,
    fan: ReadU32,
    shutdown: unsafe extern "C" fn() -> i32,
}

impl Nvml {
    fn new(wanted: &str) -> Option<Self> {
        let dll = load("nvml.dll")?;
        unsafe {
            let init: unsafe extern "C" fn() -> i32 = proc(dll, b"nvmlInit_v2\0")?;
            let by_index: unsafe extern "C" fn(u32, *mut Dev) -> i32 = proc(dll, b"nvmlDeviceGetHandleByIndex_v2\0")?;
            if init() != 0 { return None; }
            let mut device: Dev = ptr::null_mut();
            let name_of: unsafe extern "C" fn(Dev, *mut u8, u32) -> i32 = proc(dll, b"nvmlDeviceGetName\0")?;
            // Several cards: pick the one Windows calls by the same name.
            for i in 0..8 {
                let mut candidate: Dev = ptr::null_mut();
                if by_index(i, &mut candidate) != 0 { break; }
                if device.is_null() { device = candidate; }
                let mut text = [0u8; 96];
                if name_of(candidate, text.as_mut_ptr(), 96) == 0 {
                    let end = text.iter().position(|&c| c == 0).unwrap_or(0);
                    if String::from_utf8_lossy(&text[..end]).eq_ignore_ascii_case(wanted) { device = candidate; break; }
                }
            }
            if device.is_null() { return None; }
            Some(Nvml {
                device,
                temperature: proc(dll, b"nvmlDeviceGetTemperature\0")?,
                utilization: proc(dll, b"nvmlDeviceGetUtilizationRates\0")?,
                memory: proc(dll, b"nvmlDeviceGetMemoryInfo\0")?,
                power: proc(dll, b"nvmlDeviceGetPowerUsage\0")?,
                fan: proc(dll, b"nvmlDeviceGetFanSpeed\0")?,
                shutdown: proc(dll, b"nvmlShutdown\0")?,
            })
        }
    }

    fn read(&self, h: &mut Hardware) {
        unsafe {
            let d = self.device;
            let mut v = 0;
            if (self.temperature)(d, 0, &mut v) == 0 { h.gpu_temp = Some(v as f64); }
            let mut u = Utilization { gpu: 0, memory: 0 };
            if (self.utilization)(d, &mut u) == 0 { h.gpu_load = Some(u.gpu as f64); }
            let mut m = NvMemory { total: 0, free: 0, used: 0 };
            if (self.memory)(d, &mut m) == 0 { h.vram_used_gb = Some(m.used as f64 / GB); h.vram_total_gb = Some(m.total as f64 / GB); }
            if (self.power)(d, &mut v) == 0 { h.gpu_watts = Some(v as f64 / 1000.0); }
            if (self.fan)(d, &mut v) == 0 { h.fan_pct = Some(v as f64); }
        }
    }
}

impl Drop for Nvml {
    fn drop(&mut self) { unsafe { (self.shutdown)(); } }
}

/// Hotspot and memory temperature come from an undocumented NvAPI call.
struct NvApi { gpu: Dev, sensors: unsafe extern "C" fn(Dev, *mut ThermalSensors) -> i32, mask: u32 }

impl NvApi {
    fn new() -> Option<Self> {
        let dll = load("nvapi64.dll")?;
        unsafe {
            let query: unsafe extern "C" fn(u32) -> *const c_void = proc(dll, b"nvapi_QueryInterface\0")?;
            let get = |id: u32| { let p = query(id); (!p.is_null()).then_some(p) };
            let init: unsafe extern "C" fn() -> i32 = mem::transmute(get(0x0150E828)?);
            let enumerate: unsafe extern "C" fn(*mut Dev, *mut u32) -> i32 = mem::transmute(get(0xE5AC921F)?);
            let sensors: unsafe extern "C" fn(Dev, *mut ThermalSensors) -> i32 = mem::transmute(get(0x65FE3AAD)?);
            let mut gpus: [Dev; 64] = [ptr::null_mut(); 64];
            let mut count = 0;
            if init() != 0 || enumerate(gpus.as_mut_ptr(), &mut count) != 0 || count == 0 { return None; }
            let mut api = NvApi { gpu: gpus[0], sensors, mask: 0 };
            for bit in 0..32 {
                if api.call(1 << bit).is_none() { break; }
                api.mask |= 1 << bit;
            }
            (api.mask != 0).then_some(api)
        }
    }

    fn call(&self, mask: u32) -> Option<[i32; 32]> {
        let size = mem::size_of::<ThermalSensors>() as u32;
        let mut s = ThermalSensors { version: size | (2 << 16), mask, reserved: [0; 8], temps: [0; 32] };
        (unsafe { (self.sensors)(self.gpu, &mut s) } == 0).then_some(s.temps)
    }

    fn read(&self, name: &str, h: &mut Hardware) {
        let Some(t) = self.call(self.mask) else { return };
        let at = |i: usize| { let v = t[i] as f64 / 256.0; (v > 0.0 && v < 150.0).then_some(v) };
        if name.contains("GeForce RTX 50") {
            h.gpu_vram_temp = at(2); // NVIDIA removed the hotspot sensor on this series
        } else {
            h.gpu_hot = at(1);
            h.gpu_vram_temp = at(if name.contains("GeForce RTX 40") { 7 } else { 9 });
        }
    }
}

// ---- GPU: AMD ----

#[repr(C)] #[derive(Clone, Copy)] struct AdlSensor { supported: i32, value: i32 }
#[repr(C)] struct AdlLog { size: i32, sensors: [AdlSensor; 256] }

unsafe extern "system" fn adl_alloc(size: i32) -> *mut c_void {
    windows_sys::Win32::System::Com::CoTaskMemAlloc(size.max(0) as usize)
}

struct Adl {
    context: *mut c_void,
    log: unsafe extern "C" fn(*mut c_void, i32, *mut AdlLog) -> i32,
    destroy: unsafe extern "C" fn(*mut c_void) -> i32,
    index: i32,
}

impl Adl {
    fn new() -> Option<Self> {
        let dll = load("atiadlxx.dll")?;
        type Alloc = unsafe extern "system" fn(i32) -> *mut c_void;
        unsafe {
            let create: unsafe extern "C" fn(Alloc, i32, *mut *mut c_void) -> i32 = proc(dll, b"ADL2_Main_Control_Create\0")?;
            let count_of: unsafe extern "C" fn(*mut c_void, *mut i32) -> i32 = proc(dll, b"ADL2_Adapter_NumberOfAdapters_Get\0")?;
            let mut adl = Adl {
                context: ptr::null_mut(),
                log: proc(dll, b"ADL2_New_QueryPMLogData_Get\0")?,
                destroy: proc(dll, b"ADL2_Main_Control_Destroy\0")?,
                index: -1,
            };
            if create(adl_alloc, 1, &mut adl.context) != 0 { return None; }
            let mut count = 0;
            count_of(adl.context, &mut count);
            // Prefer the adapter that has a hotspot sensor (the discrete card).
            adl.index = (0..count.min(64)).find(|&i| adl.query(i).is_some_and(|l| l.sensors[27].supported != 0))
                .or_else(|| (0..count.min(64)).find(|&i| adl.query(i).is_some_and(|l| l.sensors[8].supported != 0)))?;
            Some(adl)
        }
    }

    fn query(&self, index: i32) -> Option<Box<AdlLog>> {
        let mut log = Box::new(AdlLog { size: mem::size_of::<AdlLog>() as i32, sensors: [AdlSensor { supported: 0, value: 0 }; 256] });
        (unsafe { (self.log)(self.context, index, &mut *log) } == 0).then_some(log)
    }

    fn read(&self, h: &mut Hardware) {
        let Some(log) = self.query(self.index) else { return };
        let get = |i: usize| (log.sensors[i].supported != 0).then_some(log.sensors[i].value as f64);
        h.gpu_temp = get(8).or(h.gpu_temp);
        h.gpu_vram_temp = get(9).filter(|&v| v > 0.0);
        h.gpu_hot = get(27).filter(|&v| v > 0.0);
        h.gpu_load = get(19).or(h.gpu_load);
        h.fan_rpm = get(14).or(h.fan_rpm);
        h.fan_pct = get(15).or(h.fan_pct);
        h.gpu_watts = get(23).or(get(30)).filter(|&v| v > 0.0);
    }
}

impl Drop for Adl {
    fn drop(&mut self) { unsafe { (self.destroy)(self.context); } }
}

// ---- CPU temperature through the PawnIO driver ----

struct PawnIo { handle: HANDLE, amd: bool, family: u32, offset: f64 }

fn cpu_id() -> (String, u32, String) {
    use std::arch::x86_64::__cpuid;
    unsafe {
        let v = __cpuid(0);
        let vendor = [v.ebx, v.edx, v.ecx].iter().flat_map(|r| r.to_le_bytes()).map(char::from).collect();
        let f = __cpuid(1).eax;
        let base = (f >> 8) & 0xF;
        let family = if base == 0xF { base + ((f >> 20) & 0xFF) } else { base };
        let mut name = Vec::new();
        if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
            for leaf in 0x8000_0002u32..=0x8000_0004 {
                let r = __cpuid(leaf);
                for x in [r.eax, r.ebx, r.ecx, r.edx] { name.extend_from_slice(&x.to_le_bytes()); }
            }
        }
        let name = String::from_utf8_lossy(&name).trim_matches(['\0', ' ']).to_string();
        (vendor, family, name)
    }
}

impl PawnIo {
    fn new(vendor: &str, family: u32, name: &str) -> Option<Self> {
        let amd = vendor == "AuthenticAMD";
        let module: &[u8] = match vendor {
            "GenuineIntel" if family == 6 => include_bytes!("../../assets/IntelMSR.bin"),
            "AuthenticAMD" if family >= 0x17 => include_bytes!("../../assets/AMDFamily17.bin"),
            _ => return None,
        };
        unsafe {
            let h = CreateFileW(wide(r"\\?\GLOBALROOT\Device\PawnIO").as_ptr(), GENERIC_READ | GENERIC_WRITE,
                                FILE_SHARE_READ | FILE_SHARE_WRITE, ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, ptr::null_mut());
            if h == INVALID_HANDLE_VALUE { return None; }
            let mut n = 0;
            if DeviceIoControl(h, (41394 << 16) | (0x821 << 2), module.as_ptr() as *const c_void, module.len() as u32,
                               ptr::null_mut(), 0, &mut n, ptr::null_mut()) == 0 {
                CloseHandle(h);
                return None;
            }
            let offset = if ["1600X", "1700X", "1800X"].iter().any(|m| name.contains(m)) { -20.0 }
                         else if name.contains("2700X") { -10.0 }
                         else if name.contains("Threadripper 19") || name.contains("Threadripper 29") { -27.0 }
                         else { 0.0 };
            Some(PawnIo { handle: h, amd, family, offset })
        }
    }

    fn execute(&self, function: &str, argument: i64) -> Option<i64> {
        let mut input = [0u8; 40];
        input[..function.len()].copy_from_slice(function.as_bytes());
        input[32..].copy_from_slice(&argument.to_le_bytes());
        let (mut out, mut n) = (0i64, 0u32);
        let ok = unsafe {
            DeviceIoControl(self.handle, (41394 << 16) | (0x841 << 2), input.as_ptr() as *const c_void, 40,
                            &mut out as *mut i64 as *mut c_void, 8, &mut n, ptr::null_mut())
        };
        (ok != 0 && n == 8).then_some(out)
    }

    fn temperature(&self) -> Option<f64> {
        unsafe {
            let mutex = CreateMutexW(ptr::null(), 0, wide(r"Global\Access_PCI").as_ptr());
            if mutex.is_null() { return self.read_temperature(); }
            let held = matches!(WaitForSingleObject(mutex, 20), WAIT_OBJECT_0 | WAIT_ABANDONED);
            let t = if held { self.read_temperature() } else { None };
            if held { ReleaseMutex(mutex); }
            CloseHandle(mutex);
            t
        }
    }

    fn read_temperature(&self) -> Option<f64> {
        let t = if self.amd {
            let v = self.execute("ioctl_read_smn", 0x0005_9800)? as u32;
            let raw = (v >> 21) as f64 * 0.125;
            raw - if v & 0x8_0000 != 0 { 49.0 } else { 0.0 } + if self.family == 0x17 { self.offset } else { 0.0 }
        } else {
            let target = self.execute("ioctl_read_msr", 0x1A2)? as u64;
            let status = self.execute("ioctl_read_msr", 0x1B1)? as u64;
            if status & (1 << 31) == 0 { return None; }
            ((target >> 16) & 0xFF) as f64 - ((status >> 16) & 0x7F) as f64
        };
        (t > 0.0 && t < 130.0).then_some(t)
    }
}

impl Drop for PawnIo {
    fn drop(&mut self) { unsafe { CloseHandle(self.handle); } }
}

// ---- drives and the optional LibreHardwareMonitor web server ----

unsafe fn storage_query(h: HANDLE, property: u32, out: &mut [u8]) -> bool {
    let query = [property, 0u32, 0u32];
    let mut n = 0;
    DeviceIoControl(h, 0x002D_1400, query.as_ptr() as *const c_void, 12, out.as_mut_ptr() as *mut c_void,
                    out.len() as u32, &mut n, ptr::null_mut()) != 0 && n > 24
}

fn drives() -> Vec<String> {
    let mut list = Vec::new();
    for i in 0..16 {
        unsafe {
            let h = CreateFileW(wide(&format!(r"\\.\PhysicalDrive{i}")).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                ptr::null(), OPEN_EXISTING, 0, ptr::null_mut());
            if h == INVALID_HANDLE_VALUE { continue; }
            let mut temp = [0u8; 256];
            if storage_query(h, 52, &mut temp) && u16::from_le_bytes([temp[12], temp[13]]) > 0 {
                let celsius = i16::from_le_bytes([temp[26], temp[27]]);
                let mut id = [0u8; 1024];
                let mut name = format!("Drive {i}");
                if storage_query(h, 0, &mut id) {
                    let at = u32::from_le_bytes([id[16], id[17], id[18], id[19]]) as usize;
                    if at > 0 && at < id.len() {
                        let end = id[at..].iter().position(|&c| c == 0).unwrap_or(0);
                        if end > 0 { name = String::from_utf8_lossy(&id[at..at + end]).trim().to_string(); }
                    }
                }
                if celsius > 0 { list.push(format!("{name}: {celsius} °C")); }
            }
            CloseHandle(h);
        }
    }
    list
}

fn collect(node: &serde_json::Value, out: &mut Vec<String>) {
    let text = node["Text"].as_str().unwrap_or("");
    if matches!(node["Type"].as_str(), Some("Fan" | "Temperature")) && out.len() < 40 {
        out.push(format!("{text}: {}", node["Value"].as_str().unwrap_or("N/A")));
    }
    for child in node["Children"].as_array().into_iter().flatten() {
        collect(child, out);
    }
}

/// Reads http://127.0.0.1:8085/data.json (LibreHardwareMonitor > Options > Remote Web Server).
fn web_server() -> Vec<String> {
    let mut out = Vec::new();
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], 8085));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&address, Duration::from_millis(100)) else { return out };
    let _ = s.set_read_timeout(Some(Duration::from_millis(700)));
    if s.write_all(b"GET /data.json HTTP/1.0\r\nHost: localhost\r\n\r\n").is_err() { return out; }
    let mut body = Vec::new();
    let _ = s.take(2_000_000).read_to_end(&mut body);
    if let Some(start) = body.iter().position(|&b| b == b'{') {
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body[start..]) { collect(&json, &mut out); }
    }
    out
}

// ---- everything together ----

pub struct Sensors {
    pdh: Option<Pdh>,
    kmt: Option<Kmt>,
    gpu: Option<Gpu>,
    nvml: Option<Nvml>,
    nvapi: Option<NvApi>,
    adl: Option<Adl>,
    pawn: Option<PawnIo>,
    cpu_name: String,
    last_times: (u64, u64),
    extra: Vec<String>,
    extra_at: Option<Instant>,
    gpu_failures: u32,
}

fn cpu_times() -> (u64, u64) {
    unsafe {
        let mut t: [FILETIME; 3] = mem::zeroed();
        let p = t.as_mut_ptr();
        GetSystemTimes(p, p.add(1), p.add(2));
        let n = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        (n(t[0]), n(t[1]) + n(t[2])) // idle, total (kernel includes idle)
    }
}

impl Sensors {
    pub fn new() -> Self {
        let (vendor, family, cpu_name) = cpu_id();
        let kmt = Kmt::new();
        let gpu = kmt.as_ref().and_then(Kmt::best);
        let lower = gpu.as_ref().map(|g| g.name.to_lowercase()).unwrap_or_default();
        let nvidia = lower.contains("nvidia");
        Sensors {
            pdh: Pdh::new(),
            nvml: if nvidia { gpu.as_ref().and_then(|g| Nvml::new(&g.name)) } else { None },
            nvapi: if nvidia { NvApi::new() } else { None },
            adl: if lower.contains("amd") || lower.contains("radeon") { Adl::new() } else { None },
            pawn: PawnIo::new(&vendor, family, &cpu_name),
            kmt, gpu, cpu_name,
            last_times: cpu_times(),
            extra: Vec::new(),
            extra_at: None,
            gpu_failures: 0,
        }
    }

    pub fn read(&mut self, drawer: bool) -> Hardware {
        if let (Some(k), Some(g)) = (&self.kmt, &self.gpu) {
            let mut names = [0u16; 260 * 4];
            let alive = unsafe { k.info(g.handle, 8, &mut names) };
            self.gpu_failures = if alive { 0 } else { self.gpu_failures + 1 };
        }
        if self.gpu_failures >= 3 { *self = Sensors::new(); }
        let mut h = Hardware { cpu_name: self.cpu_name.clone(), ..Default::default() };
        (h.ram_used_gb, h.ram_total_gb, h.cache_gb) = memory();

        let (idle, total) = cpu_times();
        let (di, dt) = (idle.saturating_sub(self.last_times.0), total.saturating_sub(self.last_times.1));
        if dt > 0 {
            h.cpu_load = Some((100.0 * (1.0 - di as f64 / dt as f64)).clamp(0.0, 100.0));
            self.last_times = (idle, total);
        }
        if let Some(p) = &self.pdh {
            unsafe { PdhCollectQueryData(p.query); }
            h.cpu_mhz = Pdh::value(p.freq).zip(Pdh::value(p.perf)).map(|(f, pc)| f * pc / 100.0);
        }
        h.cpu_temp = self.pawn.as_ref().and_then(PawnIo::temperature);
        if h.cpu_temp.is_none() {
            h.note = if !driver_installed() { "CPU temperature: install the PawnIO driver in Settings." }
                     else if !is_elevated() { "CPU temperature: restart as administrator (Settings)." }
                     else { "CPU temperature is not supported on this processor." }.into();
        }

        if let (Some(kmt), Some(gpu)) = (&self.kmt, &self.gpu) {
            h.gpu_name = gpu.name.clone();
            h.vram_total_gb = (gpu.vram_total > 0.0).then_some(gpu.vram_total);
            let mut p = PerfData::default();
            if unsafe { kmt.info(gpu.handle, 62, &mut p) } {
                if p.temperature > 0 { h.gpu_temp = Some(p.temperature as f64 / 10.0); }
                if p.fan_rpm > 0 { h.fan_rpm = Some(p.fan_rpm as f64); }
            }
            if let Some(pdh) = &self.pdh {
                let id = format!("luid_0x{:08x}_0x{:08x}", gpu.luid.high as u32, gpu.luid.low);
                h.gpu_load = Pdh::sum(pdh.engines, &id).map(|v| v.min(100.0));
                h.vram_used_gb = Pdh::sum(pdh.vram, &id).map(|v| v / GB);
            }
        } else {
            h.gpu_name = "No GPU found".into();
        }
        if let Some(n) = &self.nvml { n.read(&mut h); }
        if let Some(n) = &self.nvapi { n.read(&h.gpu_name.clone(), &mut h); }
        if let Some(a) = &self.adl { a.read(&mut h); }

        // Drives are queried rarely so sleeping disks are not woken all the time.
        let every = Duration::from_secs(if drawer { 10 } else { 60 });
        if self.extra_at.is_none_or(|t| t.elapsed() >= every) {
            self.extra = drives();
            self.extra.extend(web_server());
            self.extra_at = Some(Instant::now());
        }
        h.extra = self.extra.clone();
        h
    }
}

impl Drop for Sensors {
    fn drop(&mut self) {
        if let (Some(k), Some(g)) = (&self.kmt, &self.gpu) { unsafe { (k.close)(&g.handle); } }
    }
}
