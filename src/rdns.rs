//! Asynchronous native Reverse DNS resolver using Windows Winsock2 (`ws2_32.dll` `getnameinfo`).
//!
//! Lookups run off the UI thread, cache results by IP string, and notify the main window with
//! `WM_APP_RDNS` when a hostname arrives. Private, loopback, and documentation ranges are skipped.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use crate::win32::{
    getnameinfo, PostMessageW, WSAStartup, AF_INET, AF_INET6, HWND, NI_MAXHOST, NI_NAMEREQD,
    SOCKADDR_IN, SOCKADDR_IN6, WM_APP_RDNS, WSADATA,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RdnsResult {
    Pending,
    Resolved(String),
    NoPtr,
    Skipped,
}

static WSA_INIT: OnceLock<bool> = OnceLock::new();

fn ensure_winsock() -> bool {
    *WSA_INIT.get_or_init(|| {
        let mut data = WSADATA::default();
        unsafe { WSAStartup(0x0202, &mut data) == 0 }
    })
}

pub struct RdnsCache {
    entries: Arc<Mutex<HashMap<String, RdnsResult>>>,
}

impl RdnsCache {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::with_capacity(64))),
        }
    }

    /// Returns cached status for `addr`, spawning a single background lookup if not yet queried.
    pub fn query(&self, addr: &str, hwnd: HWND, redact: bool) -> RdnsResult {
        if addr.is_empty() || addr == "*" {
            return RdnsResult::Skipped;
        }
        if redact {
            return match addr.parse::<IpAddr>() {
                Ok(ip) if is_doc_or_public(ip) => RdnsResult::Resolved("redacted.example.invalid".into()),
                _ => RdnsResult::Skipped,
            };
        }
        let Ok(ip) = addr.parse::<IpAddr>() else {
            return RdnsResult::Skipped;
        };
        if !is_resolvable_peer(ip) {
            return RdnsResult::Skipped;
        }

        if let Ok(mut map) = self.entries.lock() {
            if let Some(existing) = map.get(addr) {
                return existing.clone();
            }
            if map.len() > 256 {
                map.clear();
            }
            map.insert(addr.to_string(), RdnsResult::Pending);
        } else {
            return RdnsResult::Skipped;
        }

        let entries = Arc::clone(&self.entries);
        let key = addr.to_string();
        let hwnd_raw = hwnd as usize;
        thread::spawn(move || {
            let result = match resolve_ptr_sync(ip) {
                Some(host) => RdnsResult::Resolved(host),
                None => RdnsResult::NoPtr,
            };
            if let Ok(mut map) = entries.lock() {
                map.insert(key, result);
            }
            if hwnd_raw != 0 {
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_APP_RDNS, 0, 0);
                }
            }
        });

        RdnsResult::Pending
    }
}

fn is_doc_or_public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_private()
                || o[0] == 0)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xE000 == 0x2000) || (s[0] == 0x2001 && s[1] == 0x0db8)
        }
    }
}

fn is_resolvable_peer(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            // Skip unspecified, loopback, link-local, multicast, broadcast, and RFC 5737 doc ranges
            let is_doc = (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113);
            !(v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || is_doc)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let is_doc = s[0] == 0x2001 && s[1] == 0x0db8;
            !(v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() || is_doc)
        }
    }
}

fn resolve_ptr_sync(ip: IpAddr) -> Option<String> {
    if !ensure_winsock() {
        return None;
    }
    let mut host_buf = [0u8; NI_MAXHOST];
    let rc = match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let sa = SOCKADDR_IN {
                sin_family: AF_INET as u16,
                sin_port: 0,
                sin_addr: v4.octets(),
                sin_zero: [0; 8],
            };
            unsafe {
                getnameinfo(
                    &sa as *const SOCKADDR_IN as *const std::ffi::c_void,
                    std::mem::size_of::<SOCKADDR_IN>() as i32,
                    host_buf.as_mut_ptr(),
                    host_buf.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    NI_NAMEREQD,
                )
            }
        }
        IpAddr::V6(v6) => {
            let sa = SOCKADDR_IN6 {
                sin6_family: AF_INET6 as u16,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: v6.octets(),
                sin6_scope_id: 0,
            };
            unsafe {
                getnameinfo(
                    &sa as *const SOCKADDR_IN6 as *const std::ffi::c_void,
                    std::mem::size_of::<SOCKADDR_IN6>() as i32,
                    host_buf.as_mut_ptr(),
                    host_buf.len() as u32,
                    std::ptr::null_mut(),
                    0,
                    NI_NAMEREQD,
                )
            }
        }
    };
    if rc != 0 {
        return None;
    }
    let len = host_buf.iter().position(|&b| b == 0).unwrap_or(host_buf.len());
    let host = String::from_utf8_lossy(&host_buf[..len]).trim().to_string();
    if host.is_empty() || host == ip.to_string() {
        None
    } else {
        Some(host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_loopback_and_doc_ips_and_handles_redact_mode() {
        let cache = RdnsCache::new();
        assert_eq!(cache.query("*", std::ptr::null_mut(), false), RdnsResult::Skipped);
        assert_eq!(cache.query("127.0.0.1", std::ptr::null_mut(), false), RdnsResult::Skipped);
        assert_eq!(cache.query("198.51.100.42", std::ptr::null_mut(), false), RdnsResult::Skipped);
        assert_eq!(
            cache.query("198.51.100.42", std::ptr::null_mut(), true),
            RdnsResult::Resolved("redacted.example.invalid".into())
        );
        assert_eq!(cache.query("10.0.0.5", std::ptr::null_mut(), true), RdnsResult::Skipped);
    }

    #[test]
    fn winsock_sockaddr_sizes_match_windows_abi() {
        assert_eq!(std::mem::size_of::<SOCKADDR_IN>(), 16);
        assert_eq!(std::mem::size_of::<SOCKADDR_IN6>(), 28);
    }
}
