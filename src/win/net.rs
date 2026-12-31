//! Unprivileged network measurements. Callers check consent first.
use super::sys::*;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};
use std::{ffi::c_void, ptr};
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN, SOCKET_ADDRESS};

pub struct Adapter {
    pub index: u32,
    pub name: String,
    pub kind: &'static str,
    pub link_mbps: f64,
    pub gateway: Option<Ipv4Addr>,
    pub dns: Option<Ipv4Addr>,
}

unsafe fn ipv4(a: &SOCKET_ADDRESS) -> Option<Ipv4Addr> {
    if a.lpSockaddr.is_null() || (*a.lpSockaddr).sa_family != AF_INET { return None; }
    let s = &*(a.lpSockaddr as *const SOCKADDR_IN);
    Some(Ipv4Addr::from(s.sin_addr.S_un.S_addr.to_ne_bytes()))
}

/// The first "up" adapter with an IPv4 gateway, preferring Ethernet and Wi-Fi.
pub fn adapter() -> Option<Adapter> {
    unsafe {
        let mut size = 32 * 1024u32;
        let mut buf: Vec<u64> = vec![0; size as usize / 8 + 1];
        for _ in 0..3 {
            let r = GetAdaptersAddresses(AF_INET as u32, GAA_FLAG_INCLUDE_GATEWAYS, ptr::null(),
                                         buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size);
            if r == 0 { break; }
            if r != 111 { return None; } // not ERROR_BUFFER_OVERFLOW
            buf = vec![0; size as usize / 8 + 1];
        }
        let mut node = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        let mut best: Option<(bool, Adapter)> = None;
        while !node.is_null() {
            let a = &*node;
            node = a.Next;
            if a.OperStatus != IfOperStatusUp || a.FirstGatewayAddress.is_null() { continue; }
            let Some(gateway) = ipv4(&(*a.FirstGatewayAddress).Address) else { continue };
            let physical = a.IfType == 6 || a.IfType == 71;
            if best.as_ref().is_some_and(|b| b.0 || !physical) { continue; }
            let len = (0..).take_while(|&i| *a.FriendlyName.add(i) != 0).count();
            let dns = if a.FirstDnsServerAddress.is_null() { None } else { ipv4(&(*a.FirstDnsServerAddress).Address) };
            best = Some((physical, Adapter {
                index: a.Anonymous1.Anonymous.IfIndex,
                name: String::from_utf16_lossy(std::slice::from_raw_parts(a.FriendlyName, len)),
                kind: match a.IfType { 6 => "Ethernet", 71 => "Wi-Fi", _ => "Other" },
                link_mbps: if a.TransmitLinkSpeed == u64::MAX { 0.0 } else { a.TransmitLinkSpeed as f64 / 1e6 },
                gateway: Some(gateway),
                dns,
            }));
        }
        best.map(|b| b.1)
    }
}

/// (received, sent) bytes for an interface.
pub fn traffic(index: u32) -> Option<(u64, u64)> {
    unsafe {
        let mut row: MIB_IF_ROW2 = std::mem::zeroed();
        row.InterfaceIndex = index;
        (GetIfEntry2(&mut row) == 0).then_some((row.InOctets, row.OutOctets))
    }
}

/// ICMP round trip in ms, or None if lost or blocked.
pub fn ping(address: Ipv4Addr) -> Option<f64> {
    unsafe {
        let h = IcmpCreateFile();
        if h as isize == -1 { return None; }
        let payload = [0u8; 32];
        let mut reply = [0u64; 64];
        let n = IcmpSendEcho(h, u32::from_ne_bytes(address.octets()), payload.as_ptr() as *const c_void, 32, ptr::null(),
                             reply.as_mut_ptr() as *mut c_void, std::mem::size_of_val(&reply) as u32, 1500);
        IcmpCloseHandle(h);
        let r = &*(reply.as_ptr() as *const ICMP_ECHO_REPLY);
        (n > 0 && r.Status == 0).then_some(r.RoundTripTime as f64)
    }
}

/// TCP connect time in ms, name lookup excluded.
pub fn tcp(host: &str, port: u16) -> Option<f64> {
    let addresses: Vec<SocketAddr> = (host, port).to_socket_addrs().ok()?.collect();
    let address = addresses.iter().find(|a| a.is_ipv4()).or(addresses.first())?;
    let start = Instant::now();
    TcpStream::connect_timeout(address, Duration::from_secs(3)).ok()?;
    Some(start.elapsed().as_secs_f64() * 1000.0)
}

/// Times one query sent straight to the resolver, bypassing the Windows cache.
pub fn dns(server: Ipv4Addr) -> Option<f64> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(1500))).ok()?;
    socket.connect((IpAddr::V4(server), 53)).ok()?;
    let id = (std::time::UNIX_EPOCH.elapsed().ok()?.subsec_nanos() as u16).to_be_bytes();
    let mut q = vec![id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    q.extend_from_slice(b"\x07example\x03com\x00\x00\x01\x00\x01");
    let start = Instant::now();
    socket.send(&q).ok()?;
    let mut answer = [0u8; 512];
    let n = socket.recv(&mut answer).ok()?;
    (n >= 12 && answer[..2] == id && answer[2] & 0x80 != 0).then(|| start.elapsed().as_secs_f64() * 1000.0)
}

/// Third-party lookup over HTTPS. Only with the public IP consent.
pub fn public_ip() -> Option<String> {
    unsafe {
        let session = WinHttpOpen(wide("HudWidget").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, ptr::null(), ptr::null(), 0);
        if session.is_null() { return None; }
        WinHttpSetTimeouts(session, 4000, 4000, 4000, 4000);
        let connect = WinHttpConnect(session, wide("ipinfo.io").as_ptr(), 443, 0);
        let request = if connect.is_null() { ptr::null_mut() } else {
            WinHttpOpenRequest(connect, wide("GET").as_ptr(), wide("/json").as_ptr(), ptr::null(), ptr::null(), ptr::null(), WINHTTP_FLAG_SECURE)
        };
        let mut body = Vec::new();
        if !request.is_null() && WinHttpSendRequest(request, ptr::null(), 0, ptr::null(), 0, 0, 0) != 0
            && WinHttpReceiveResponse(request, ptr::null_mut()) != 0 {
            let mut chunk = [0u8; 1024];
            let mut read = 0;
            while body.len() < 16 * 1024 && WinHttpReadData(request, chunk.as_mut_ptr() as *mut c_void, 1024, &mut read) != 0 && read > 0 {
                body.extend_from_slice(&chunk[..read as usize]);
            }
        }
        for h in [request, connect, session] { if !h.is_null() { WinHttpCloseHandle(h); } }
        let json: serde_json::Value = serde_json::from_slice(&body).ok()?;
        Some(format!("{} · {}", json.get("ip")?.as_str()?, json.get("org").and_then(|o| o.as_str()).unwrap_or("ISP unknown")))
    }
}
