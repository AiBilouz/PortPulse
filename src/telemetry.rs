use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::format::{
    csv_escape, format_ipv4, format_ipv6, format_mac, json_escape, mib_port_to_u16,
    well_known_service,
};
use crate::ring::RingHistory;
use crate::theme;
use crate::win32::{
    CloseHandle, CreateToolhelp32Snapshot, GetExtendedTcpTable, GetExtendedUdpTable, GetIfTable,
    GetProcessMemoryInfo, GetProcessTimes, GetSystemTimes, GetTickCount64, GlobalMemoryStatusEx,
    OpenProcess, PostMessageW, Process32FirstW, Process32NextW, QueryFullProcessImageNameW,
    AF_INET, AF_INET6, ERROR_INSUFFICIENT_BUFFER, FILETIME, HWND, INVALID_HANDLE_VALUE,
    MEMORYSTATUSEX, MIB_IFROW, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, NO_ERROR, PROCESSENTRY32W, PROCESS_MEMORY_COUNTERS,
    PROCESS_QUERY_LIMITED_INFORMATION, TCP_TABLE_OWNER_PID_ALL, TH32CS_SNAPPROCESS,
    UDP_TABLE_OWNER_PID, WM_APP_TELEMETRY,
};

pub const HISTORY_LEN: usize = 90;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Protocol {
    Tcp4,
    Tcp6,
    Udp4,
    Udp6,
}

impl Protocol {
    pub const fn label(self) -> &'static str {
        match self {
            Protocol::Tcp4 => "TCP",
            Protocol::Tcp6 => "TCP6",
            Protocol::Udp4 => "UDP",
            Protocol::Udp6 => "UDP6",
        }
    }

    pub const fn is_tcp(self) -> bool {
        matches!(self, Protocol::Tcp4 | Protocol::Tcp6)
    }

    pub const fn is_udp(self) -> bool {
        matches!(self, Protocol::Udp4 | Protocol::Udp6)
    }

    #[allow(dead_code)]
    pub const fn accent(self) -> u32 {
        match self {
            Protocol::Tcp4 | Protocol::Tcp6 => theme::ACCENT_CYAN,
            Protocol::Udp4 | Protocol::Udp6 => theme::ACCENT_VIOLET,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SocketState {
    Listen,
    Established,
    TimeWait,
    CloseWait,
    SynSent,
    SynRcvd,
    FinWait,
    Closing,
    Closed,
    UdpBound,
}

impl SocketState {
    pub fn from_mib_tcp_state(s: u32) -> Self {
        match s {
            2 => SocketState::Listen,
            3 => SocketState::SynSent,
            4 => SocketState::SynRcvd,
            5 => SocketState::Established,
            6 | 7 => SocketState::FinWait,
            8 => SocketState::CloseWait,
            9 | 10 => SocketState::Closing,
            11 => SocketState::TimeWait,
            _ => SocketState::Closed,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            SocketState::Listen => "LISTEN",
            SocketState::Established => "ESTABLISHED",
            SocketState::TimeWait => "TIME_WAIT",
            SocketState::CloseWait => "CLOSE_WAIT",
            SocketState::SynSent => "SYN_SENT",
            SocketState::SynRcvd => "SYN_RCVD",
            SocketState::FinWait => "FIN_WAIT",
            SocketState::Closing => "CLOSING",
            SocketState::Closed => "CLOSED",
            SocketState::UdpBound => "UDP",
        }
    }

    #[allow(dead_code)]
    pub const fn accent(self) -> u32 {
        match self {
            SocketState::Listen => theme::ACCENT_EMERALD,
            SocketState::Established => theme::ACCENT_CYAN,
            SocketState::TimeWait | SocketState::FinWait | SocketState::SynSent | SocketState::SynRcvd => {
                theme::ACCENT_AMBER
            }
            SocketState::CloseWait | SocketState::Closing => theme::ACCENT_ROSE,
            SocketState::UdpBound => theme::ACCENT_VIOLET,
            SocketState::Closed => theme::ACCENT_SLATE,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SocketEntry {
    pub proto: Protocol,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: String,
    pub remote_port: u16,
    pub state: SocketState,
    pub pid: u32,
    pub process_name: String,
    pub exe_path: String,
    pub service: Option<&'static str>,
    pub is_external: bool,
}

impl SocketEntry {
    pub fn endpoint_string(&self) -> String {
        if self.remote_port > 0 {
            format!(
                "{} {}:{} -> {}:{} ({}, PID {})",
                self.proto.label(),
                self.local_addr,
                self.local_port,
                self.remote_addr,
                self.remote_port,
                self.process_name,
                self.pid
            )
        } else {
            format!(
                "{} {}:{} ({}, PID {})",
                self.proto.label(),
                self.local_addr,
                self.local_port,
                self.process_name,
                self.pid
            )
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProcessEntry {
    pub pid: u32,
    pub name: String,
    pub exe_path: String,
    pub cpu_pct: f32,
    pub memory_bytes: u64,
    pub threads: u32,
    pub socket_count: u32,
    pub listening_count: u32,
}

#[derive(Clone, Debug)]
pub struct InterfaceEntry {
    #[allow(dead_code)]
    pub index: u32,
    pub name: String,
    pub kind: &'static str,
    pub is_loopback: bool,
    pub is_up: bool,
    pub speed_bps: u64,
    pub mac: String,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub total_rx: u64,
    pub total_tx: u64,
    pub errors: u64,
}

#[derive(Clone, Debug)]
pub struct TelemetrySnapshot {
    pub tick: u64,
    pub uptime_secs: u64,
    pub cpu_pct: f32,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
    pub mem_pct: f32,
    pub rx_bps: f64,
    pub tx_bps: f64,
    pub sockets: Vec<SocketEntry>,
    pub processes: Vec<ProcessEntry>,
    pub interfaces: Vec<InterfaceEntry>,
    pub count_listening: usize,
    pub count_established: usize,
    pub count_time_wait: usize,
    pub count_udp: usize,
    pub count_external: usize,
    pub cpu_history: RingHistory<HISTORY_LEN>,
    #[allow(dead_code)]
    pub mem_history: RingHistory<HISTORY_LEN>,
    pub rx_history: RingHistory<HISTORY_LEN>,
    pub tx_history: RingHistory<HISTORY_LEN>,
}

impl TelemetrySnapshot {
    /// Masks user profile paths, hardware MAC addresses, and public remote IPs for privacy-safe sharing.
    pub fn redact_pii(&mut self) {
        let user_profile = std::env::var("USERPROFILE").unwrap_or_default();
        for p in &mut self.processes {
            p.exe_path = redact_user_path(&p.exe_path, &user_profile);
        }
        for (i, iface) in self.interfaces.iter_mut().enumerate() {
            if !iface.is_loopback && iface.mac != "—" && !iface.mac.is_empty() {
                iface.mac = format!("00:00:5E:00:53:{:02X}", (i + 1) & 0xFF);
            }
        }
        for (i, s) in self.sockets.iter_mut().enumerate() {
            s.exe_path = redact_user_path(&s.exe_path, &user_profile);
            if s.is_external && is_public_ipv4(&s.remote_addr) {
                s.remote_addr = format!("198.51.100.{}", ((i * 7 + 11) % 240) + 10);
            }
        }
    }

    pub fn export_report(&self, out_path: &str) -> std::io::Result<()> {
        let file = File::create(out_path)?;
        let mut w = BufWriter::new(file);
        let is_json = out_path.to_ascii_lowercase().ends_with(".json");

        if is_json {
            writeln!(w, "{{")?;
            writeln!(w, "  \"cpu_percent\": {:.1},", self.cpu_pct)?;
            writeln!(w, "  \"memory_used_bytes\": {},", self.mem_used_bytes)?;
            writeln!(w, "  \"memory_total_bytes\": {},", self.mem_total_bytes)?;
            writeln!(w, "  \"network_rx_bps\": {:.1},", self.rx_bps)?;
            writeln!(w, "  \"network_tx_bps\": {:.1},", self.tx_bps)?;
            writeln!(w, "  \"sockets\": [")?;
            for (i, s) in self.sockets.iter().enumerate() {
                let comma = if i + 1 < self.sockets.len() { "," } else { "" };
                writeln!(
                    w,
                    "    {{\"proto\": {}, \"local_addr\": {}, \"local_port\": {}, \"remote_addr\": {}, \"remote_port\": {}, \"state\": {}, \"pid\": {}, \"process\": {}, \"service\": {}}}{}",
                    json_escape(s.proto.label()),
                    json_escape(&s.local_addr),
                    s.local_port,
                    json_escape(&s.remote_addr),
                    s.remote_port,
                    json_escape(s.state.label()),
                    s.pid,
                    json_escape(&s.process_name),
                    json_escape(s.service.unwrap_or("")),
                    comma
                )?;
            }
            writeln!(w, "  ]")?;
            writeln!(w, "}}")?;
        } else {
            writeln!(
                w,
                "Protocol,LocalAddress,LocalPort,RemoteAddress,RemotePort,State,Service,PID,Process,ExecutablePath"
            )?;
            for s in &self.sockets {
                writeln!(
                    w,
                    "{},{},{},{},{},{},{},{},{},{}",
                    s.proto.label(),
                    csv_escape(&s.local_addr),
                    s.local_port,
                    csv_escape(&s.remote_addr),
                    s.remote_port,
                    s.state.label(),
                    csv_escape(s.service.unwrap_or("")),
                    s.pid,
                    csv_escape(&s.process_name),
                    csv_escape(&s.exe_path),
                )?;
            }
        }
        w.flush()
    }
}

/// Stateful collector computing accurate deltas between samples.
pub struct TelemetryCollector {
    tick: u64,
    last_sample: Option<Instant>,
    prev_sys_idle: u64,
    prev_sys_kernel: u64,
    prev_sys_user: u64,
    prev_proc_times: HashMap<u32, u64>,
    prev_if_counters: HashMap<u32, (u32, u32, u64, u64)>, // (last_raw_in, last_raw_out, acc_in, acc_out)
    cpu_history: RingHistory<HISTORY_LEN>,
    mem_history: RingHistory<HISTORY_LEN>,
    rx_history: RingHistory<HISTORY_LEN>,
    tx_history: RingHistory<HISTORY_LEN>,
}

impl TelemetryCollector {
    pub fn new() -> Self {
        let mut c = Self {
            tick: 0,
            last_sample: None,
            prev_sys_idle: 0,
            prev_sys_kernel: 0,
            prev_sys_user: 0,
            prev_proc_times: HashMap::with_capacity(256),
            prev_if_counters: HashMap::with_capacity(16),
            cpu_history: RingHistory::new(),
            mem_history: RingHistory::new(),
            rx_history: RingHistory::new(),
            tx_history: RingHistory::new(),
        };
        // Prime baseline counters so the very first UI tick already computes accurate deltas
        let (idle, kernel, user) = read_system_times();
        c.prev_sys_idle = idle;
        c.prev_sys_kernel = kernel;
        c.prev_sys_user = user;
        c
    }

    pub fn collect(&mut self) -> TelemetrySnapshot {
        self.tick += 1;
        let now = Instant::now();
        let dt_secs = self
            .last_sample
            .map(|t| now.duration_since(t).as_secs_f64().max(0.05))
            .unwrap_or(1.0);
        self.last_sample = Some(now);

        // 1. System CPU %
        let (idle, kernel, user) = read_system_times();
        let d_idle = idle.saturating_sub(self.prev_sys_idle);
        let d_kernel = kernel.saturating_sub(self.prev_sys_kernel);
        let d_user = user.saturating_sub(self.prev_sys_user);
        self.prev_sys_idle = idle;
        self.prev_sys_kernel = kernel;
        self.prev_sys_user = user;

        let sys_total = d_kernel.saturating_add(d_user);
        let cpu_pct = if sys_total > 0 {
            let busy = sys_total.saturating_sub(d_idle);
            ((busy as f64 / sys_total as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };

        // 2. Global Memory
        let (mem_used, mem_total, mem_pct) = read_memory_status();

        // 3. Processes & per-process CPU/Memory
        let (mut processes, pid_lookup) = collect_processes(sys_total, &mut self.prev_proc_times);

        // 4. Sockets (TCP4, TCP6, UDP4, UDP6)
        let mut sockets = Vec::with_capacity(256);
        collect_tcp4(&mut sockets, &pid_lookup);
        collect_tcp6(&mut sockets, &pid_lookup);
        collect_udp4(&mut sockets, &pid_lookup);
        collect_udp6(&mut sockets, &pid_lookup);

        // Count sockets per PID & summary counters
        let mut pid_sock_counts: HashMap<u32, (u32, u32)> = HashMap::with_capacity(64);
        let mut count_listening = 0usize;
        let mut count_established = 0usize;
        let mut count_time_wait = 0usize;
        let mut count_udp = 0usize;
        let mut count_external = 0usize;

        for s in &sockets {
            let entry = pid_sock_counts.entry(s.pid).or_insert((0, 0));
            entry.0 += 1;
            if s.state == SocketState::Listen {
                entry.1 += 1;
                count_listening += 1;
            } else if s.state == SocketState::Established {
                count_established += 1;
            } else if s.state == SocketState::TimeWait {
                count_time_wait += 1;
            } else if s.state == SocketState::UdpBound {
                count_udp += 1;
            }
            if s.is_external {
                count_external += 1;
            }
        }

        for p in &mut processes {
            if let Some(&(total_s, listen_s)) = pid_sock_counts.get(&p.pid) {
                p.socket_count = total_s;
                p.listening_count = listen_s;
            }
        }

        // Default process sort: descending by memory
        processes.sort_unstable_by(|a, b| {
            b.cpu_pct
                .partial_cmp(&a.cpu_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
        });

        // Default socket sort: LISTEN first, then ESTABLISHED, then by local port
        sockets.sort_unstable_by(|a, b| {
            state_rank(a.state)
                .cmp(&state_rank(b.state))
                .then_with(|| a.local_port.cmp(&b.local_port))
                .then_with(|| a.pid.cmp(&b.pid))
        });

        // 5. Network Interfaces & aggregate RX/TX rates
        let (interfaces, rx_bps, tx_bps) =
            collect_interfaces(dt_secs, &mut self.prev_if_counters);

        // 6. Update rolling history ring buffers
        self.cpu_history.push(cpu_pct);
        self.mem_history.push(mem_pct);
        self.rx_history.push(rx_bps as f32);
        self.tx_history.push(tx_bps as f32);

        let uptime_secs = unsafe { GetTickCount64() } / 1000;

        TelemetrySnapshot {
            tick: self.tick,
            uptime_secs,
            cpu_pct,
            mem_used_bytes: mem_used,
            mem_total_bytes: mem_total,
            mem_pct,
            rx_bps,
            tx_bps,
            sockets,
            processes,
            interfaces,
            count_listening,
            count_established,
            count_time_wait,
            count_udp,
            count_external,
            cpu_history: self.cpu_history.clone(),
            mem_history: self.mem_history.clone(),
            rx_history: self.rx_history.clone(),
            tx_history: self.tx_history.clone(),
        }
    }
}

fn state_rank(st: SocketState) -> u8 {
    match st {
        SocketState::Listen => 0,
        SocketState::Established => 1,
        SocketState::SynSent | SocketState::SynRcvd => 2,
        SocketState::CloseWait | SocketState::FinWait | SocketState::Closing => 3,
        SocketState::TimeWait => 4,
        SocketState::UdpBound => 5,
        SocketState::Closed => 6,
    }
}

fn read_system_times() -> (u64, u64, u64) {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
            return (idle.as_u64(), kernel.as_u64(), user.as_u64());
        }
    }
    (0, 0, 0)
}

fn read_memory_status() -> (u64, u64, f32) {
    let mut st = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    unsafe {
        if GlobalMemoryStatusEx(&mut st) != 0 && st.ullTotalPhys > 0 {
            let used = st.ullTotalPhys.saturating_sub(st.ullAvailPhys);
            let pct = ((used as f64 / st.ullTotalPhys as f64) * 100.0).clamp(0.0, 100.0) as f32;
            return (used, st.ullTotalPhys, pct);
        }
    }
    (0, 0, 0.0)
}

fn collect_processes(
    sys_total_delta: u64,
    prev_proc_times: &mut HashMap<u32, u64>,
) -> (Vec<ProcessEntry>, HashMap<u32, (String, String)>) {
    let mut list = Vec::with_capacity(200);
    let mut lookup: HashMap<u32, (String, String)> = HashMap::with_capacity(200);
    let mut next_times: HashMap<u32, u64> = HashMap::with_capacity(200);

    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return (list, lookup);
    }

    let mut pe: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut path_buf = [0u16; 512];

    unsafe {
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let pid = pe.th32ProcessID;
                let nlen = pe
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(pe.szExeFile.len());
                let name = if pid == 0 {
                    String::from("System Idle Process")
                } else if pid == 4 {
                    String::from("System")
                } else {
                    String::from_utf16_lossy(&pe.szExeFile[..nlen])
                };

                let mut mem_bytes = 0u64;
                let mut cpu_pct = 0.0f32;
                let mut exe_path = String::new();

                if pid > 4 {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !h.is_null() {
                        let mut pmc = PROCESS_MEMORY_COUNTERS {
                            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                            ..Default::default()
                        };
                        if GetProcessMemoryInfo(h, &mut pmc, pmc.cb) != 0 {
                            mem_bytes = pmc.WorkingSetSize as u64;
                        }

                        let mut ct = FILETIME::default();
                        let mut et = FILETIME::default();
                        let mut kt = FILETIME::default();
                        let mut ut = FILETIME::default();
                        if GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut) != 0 {
                            let total_t = kt.as_u64().saturating_add(ut.as_u64());
                            if let Some(&prev_t) = prev_proc_times.get(&pid) {
                                if sys_total_delta > 0 && total_t >= prev_t {
                                    let dt = total_t - prev_t;
                                    cpu_pct = ((dt as f64 / sys_total_delta as f64) * 100.0)
                                        .clamp(0.0, 100.0) as f32;
                                }
                            }
                            next_times.insert(pid, total_t);
                        }

                        let mut plen = path_buf.len() as u32;
                        if QueryFullProcessImageNameW(h, 0, path_buf.as_mut_ptr(), &mut plen) != 0
                            && plen > 0
                        {
                            exe_path = String::from_utf16_lossy(&path_buf[..plen as usize]);
                        }

                        CloseHandle(h);
                    }
                }

                lookup.insert(pid, (name.clone(), exe_path.clone()));
                if pid > 0 {
                    list.push(ProcessEntry {
                        pid,
                        name,
                        exe_path,
                        cpu_pct,
                        memory_bytes: mem_bytes,
                        threads: pe.cntThreads,
                        socket_count: 0,
                        listening_count: 0,
                    });
                }

                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }

    *prev_proc_times = next_times;
    (list, lookup)
}

fn is_external_ipv4(net_addr: u32) -> bool {
    let b = net_addr.to_ne_bytes();
    // 0.0.0.0 or 127.x.x.x are local/unspecified
    !(net_addr == 0 || b[0] == 127)
}

fn is_external_ipv6(bytes: &[u8; 16]) -> bool {
    let ip = std::net::Ipv6Addr::from(*bytes);
    !ip.is_unspecified() && !ip.is_loopback()
}

fn lookup_proc(map: &HashMap<u32, (String, String)>, pid: u32) -> (String, String) {
    if let Some((n, p)) = map.get(&pid) {
        (n.clone(), p.clone())
    } else if pid == 0 {
        (String::from("System Idle"), String::new())
    } else if pid == 4 {
        (String::from("System"), String::new())
    } else {
        (format!("PID {}", pid), String::new())
    }
}

fn collect_tcp4(out: &mut Vec<SocketEntry>, pid_map: &HashMap<u32, (String, String)>) {
    let mut size = 0u32;
    unsafe {
        GetExtendedTcpTable(null_mut(), &mut size, 0, AF_INET, TCP_TABLE_OWNER_PID_ALL, 0);
        if size < 4 {
            return;
        }
        let mut buf = vec![0u8; size as usize + 512];
        size = buf.len() as u32;
        if GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut _,
            &mut size,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        ) != NO_ERROR
        {
            return;
        }
        let count = std::ptr::read_unaligned(buf.as_ptr() as *const u32) as usize;
        let row_sz = std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
        let max_rows = (buf.len().saturating_sub(4)) / row_sz;
        for i in 0..count.min(max_rows) {
            let row = std::ptr::read_unaligned(
                buf.as_ptr().add(4 + i * row_sz) as *const MIB_TCPROW_OWNER_PID,
            );
            let state = SocketState::from_mib_tcp_state(row.dwState);
            let lport = mib_port_to_u16(row.dwLocalPort);
            let rport = if state == SocketState::Listen {
                0
            } else {
                mib_port_to_u16(row.dwRemotePort)
            };
            let (pname, ppath) = lookup_proc(pid_map, row.dwOwningPid);
            let service = well_known_service(lport).or_else(|| {
                if rport > 0 {
                    well_known_service(rport)
                } else {
                    None
                }
            });
            out.push(SocketEntry {
                proto: Protocol::Tcp4,
                local_addr: format_ipv4(row.dwLocalAddr),
                local_port: lport,
                remote_addr: if state == SocketState::Listen {
                    String::from("*")
                } else {
                    format_ipv4(row.dwRemoteAddr)
                },
                remote_port: rport,
                state,
                pid: row.dwOwningPid,
                process_name: pname,
                exe_path: ppath,
                service,
                is_external: state != SocketState::Listen && is_external_ipv4(row.dwRemoteAddr),
            });
        }
    }
}

fn collect_tcp6(out: &mut Vec<SocketEntry>, pid_map: &HashMap<u32, (String, String)>) {
    let mut size = 0u32;
    unsafe {
        GetExtendedTcpTable(null_mut(), &mut size, 0, AF_INET6, TCP_TABLE_OWNER_PID_ALL, 0);
        if size < 4 {
            return;
        }
        let mut buf = vec![0u8; size as usize + 512];
        size = buf.len() as u32;
        if GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut _,
            &mut size,
            0,
            AF_INET6,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        ) != NO_ERROR
        {
            return;
        }
        let count = std::ptr::read_unaligned(buf.as_ptr() as *const u32) as usize;
        let row_sz = std::mem::size_of::<MIB_TCP6ROW_OWNER_PID>();
        let max_rows = (buf.len().saturating_sub(4)) / row_sz;
        for i in 0..count.min(max_rows) {
            let row = std::ptr::read_unaligned(
                buf.as_ptr().add(4 + i * row_sz) as *const MIB_TCP6ROW_OWNER_PID,
            );
            let state = SocketState::from_mib_tcp_state(row.dwState);
            let lport = mib_port_to_u16(row.dwLocalPort);
            let rport = if state == SocketState::Listen {
                0
            } else {
                mib_port_to_u16(row.dwRemotePort)
            };
            let (pname, ppath) = lookup_proc(pid_map, row.dwOwningPid);
            let service = well_known_service(lport).or_else(|| {
                if rport > 0 {
                    well_known_service(rport)
                } else {
                    None
                }
            });
            out.push(SocketEntry {
                proto: Protocol::Tcp6,
                local_addr: format_ipv6(&row.ucLocalAddr),
                local_port: lport,
                remote_addr: if state == SocketState::Listen {
                    String::from("*")
                } else {
                    format_ipv6(&row.ucRemoteAddr)
                },
                remote_port: rport,
                state,
                pid: row.dwOwningPid,
                process_name: pname,
                exe_path: ppath,
                service,
                is_external: state != SocketState::Listen && is_external_ipv6(&row.ucRemoteAddr),
            });
        }
    }
}

fn collect_udp4(out: &mut Vec<SocketEntry>, pid_map: &HashMap<u32, (String, String)>) {
    let mut size = 0u32;
    unsafe {
        GetExtendedUdpTable(null_mut(), &mut size, 0, AF_INET, UDP_TABLE_OWNER_PID, 0);
        if size < 4 {
            return;
        }
        let mut buf = vec![0u8; size as usize + 256];
        size = buf.len() as u32;
        if GetExtendedUdpTable(
            buf.as_mut_ptr() as *mut _,
            &mut size,
            0,
            AF_INET,
            UDP_TABLE_OWNER_PID,
            0,
        ) != NO_ERROR
        {
            return;
        }
        let count = std::ptr::read_unaligned(buf.as_ptr() as *const u32) as usize;
        let row_sz = std::mem::size_of::<MIB_UDPROW_OWNER_PID>();
        let max_rows = (buf.len().saturating_sub(4)) / row_sz;
        for i in 0..count.min(max_rows) {
            let row = std::ptr::read_unaligned(
                buf.as_ptr().add(4 + i * row_sz) as *const MIB_UDPROW_OWNER_PID,
            );
            let lport = mib_port_to_u16(row.dwLocalPort);
            let (pname, ppath) = lookup_proc(pid_map, row.dwOwningPid);
            out.push(SocketEntry {
                proto: Protocol::Udp4,
                local_addr: format_ipv4(row.dwLocalAddr),
                local_port: lport,
                remote_addr: String::from("*"),
                remote_port: 0,
                state: SocketState::UdpBound,
                pid: row.dwOwningPid,
                process_name: pname,
                exe_path: ppath,
                service: well_known_service(lport),
                is_external: false,
            });
        }
    }
}

fn collect_udp6(out: &mut Vec<SocketEntry>, pid_map: &HashMap<u32, (String, String)>) {
    let mut size = 0u32;
    unsafe {
        GetExtendedUdpTable(null_mut(), &mut size, 0, AF_INET6, UDP_TABLE_OWNER_PID, 0);
        if size < 4 {
            return;
        }
        let mut buf = vec![0u8; size as usize + 256];
        size = buf.len() as u32;
        if GetExtendedUdpTable(
            buf.as_mut_ptr() as *mut _,
            &mut size,
            0,
            AF_INET6,
            UDP_TABLE_OWNER_PID,
            0,
        ) != NO_ERROR
        {
            return;
        }
        let count = std::ptr::read_unaligned(buf.as_ptr() as *const u32) as usize;
        let row_sz = std::mem::size_of::<MIB_UDP6ROW_OWNER_PID>();
        let max_rows = (buf.len().saturating_sub(4)) / row_sz;
        for i in 0..count.min(max_rows) {
            let row = std::ptr::read_unaligned(
                buf.as_ptr().add(4 + i * row_sz) as *const MIB_UDP6ROW_OWNER_PID,
            );
            let lport = mib_port_to_u16(row.dwLocalPort);
            let (pname, ppath) = lookup_proc(pid_map, row.dwOwningPid);
            out.push(SocketEntry {
                proto: Protocol::Udp6,
                local_addr: format_ipv6(&row.ucLocalAddr),
                local_port: lport,
                remote_addr: String::from("*"),
                remote_port: 0,
                state: SocketState::UdpBound,
                pid: row.dwOwningPid,
                process_name: pname,
                exe_path: ppath,
                service: well_known_service(lport),
                is_external: false,
            });
        }
    }
}

fn collect_interfaces(
    dt_secs: f64,
    prev_map: &mut HashMap<u32, (u32, u32, u64, u64)>,
) -> (Vec<InterfaceEntry>, f64, f64) {
    let mut list = Vec::new();
    let mut total_rx_bps = 0.0f64;
    let mut total_tx_bps = 0.0f64;

    let mut size = 0u32;
    unsafe {
        let rc = GetIfTable(null_mut(), &mut size, 1);
        if (rc != ERROR_INSUFFICIENT_BUFFER && rc != NO_ERROR) || size < 4 {
            return (list, 0.0, 0.0);
        }
        let mut buf = vec![0u8; size as usize + 1024];
        size = buf.len() as u32;
        if GetIfTable(buf.as_mut_ptr() as *mut _, &mut size, 1) != NO_ERROR {
            return (list, 0.0, 0.0);
        }
        let count = std::ptr::read_unaligned(buf.as_ptr() as *const u32) as usize;
        let row_sz = std::mem::size_of::<MIB_IFROW>();
        let max_rows = (buf.len().saturating_sub(4)) / row_sz;

        for i in 0..count.min(max_rows) {
            let row =
                std::ptr::read_unaligned(buf.as_ptr().add(4 + i * row_sz) as *const MIB_IFROW);
            let dlen = (row.dwDescrLen as usize).min(row.bDescr.len());
            let raw_desc = String::from_utf8_lossy(&row.bDescr[..dlen])
                .trim_end_matches('\0')
                .trim()
                .to_string();
            if raw_desc.is_empty() {
                continue;
            }
            // Skip noisy Windows filter miniports that have zero traffic and are not Ethernet/Wi-Fi/Loopback
            let is_loopback = row.dwType == 24;
            let is_up = row.dwOperStatus == 5 || row.dwOperStatus == 4;
            let raw_in = row.dwInOctets;
            let raw_out = row.dwOutOctets;

            if !is_up && raw_in == 0 && raw_out == 0 && !is_loopback {
                continue;
            }
            // Filter out WFP / QoS lightweight filter sub-layers that mirror the physical NIC
            let low = raw_desc.to_ascii_lowercase();
            if low.contains("wfp")
                || low.contains("qos packet scheduler")
                || low.contains("native wifi filter")
                || low.contains("lightweight filter")
                || low.contains("mac layer")
            {
                continue;
            }

            let kind = match row.dwType {
                6 => "Ethernet",
                71 => "Wi-Fi",
                24 => "Loopback",
                131 => "Tunnel",
                _ => "Virtual",
            };

            let (rx_bps, tx_bps, acc_in, acc_out) =
                if let Some(&(p_in, p_out, prev_acc_in, prev_acc_out)) = prev_map.get(&row.dwIndex) {
                    let din = raw_in.wrapping_sub(p_in) as u64;
                    let dout = raw_out.wrapping_sub(p_out) as u64;
                    let new_in = prev_acc_in.saturating_add(din);
                    let new_out = prev_acc_out.saturating_add(dout);
                    prev_map.insert(row.dwIndex, (raw_in, raw_out, new_in, new_out));
                    (din as f64 / dt_secs, dout as f64 / dt_secs, new_in, new_out)
                } else {
                    let init_in = raw_in as u64;
                    let init_out = raw_out as u64;
                    prev_map.insert(row.dwIndex, (raw_in, raw_out, init_in, init_out));
                    (0.0, 0.0, init_in, init_out)
                };

            if !is_loopback && is_up {
                total_rx_bps += rx_bps;
                total_tx_bps += tx_bps;
            }

            let mac_len = (row.dwPhysAddrLen as usize).min(row.bPhysAddr.len());
            let mac = format_mac(&row.bPhysAddr[..mac_len]);

            list.push(InterfaceEntry {
                index: row.dwIndex,
                name: raw_desc,
                kind,
                is_loopback,
                is_up,
                speed_bps: row.dwSpeed as u64,
                mac,
                rx_bps,
                tx_bps,
                total_rx: acc_in,
                total_tx: acc_out,
                errors: (row.dwInErrors as u64)
                    .saturating_add(row.dwOutErrors as u64)
                    .saturating_add(row.dwInDiscards as u64)
                    .saturating_add(row.dwOutDiscards as u64),
            });
        }
    }

    // Sort active physical adapters first, then by traffic
    list.sort_unstable_by(|a, b| {
        a.is_loopback
            .cmp(&b.is_loopback)
            .then_with(|| b.is_up.cmp(&a.is_up))
            .then_with(|| (b.total_rx + b.total_tx).cmp(&(a.total_rx + a.total_tx)))
    });

    (list, total_rx_bps, total_tx_bps)
}

/// Asynchronous background telemetry poller posting `WM_APP_TELEMETRY` to the UI window.
pub struct TelemetryHandle {
    pub latest: Arc<Mutex<Option<Arc<TelemetrySnapshot>>>>,
    pub interval_ms: Arc<AtomicU64>,
    pub paused: Arc<AtomicBool>,
    pub force_refresh: Arc<AtomicBool>,
    pub stop: Arc<AtomicBool>,
}

impl TelemetryHandle {
    pub fn spawn(hwnd: HWND, initial_interval_ms: u64, fast_warmup: bool) -> Self {
        let latest = Arc::new(Mutex::new(None));
        let interval_ms = Arc::new(AtomicU64::new(initial_interval_ms));
        let paused = Arc::new(AtomicBool::new(false));
        let force_refresh = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let l_bg = Arc::clone(&latest);
        let i_bg = Arc::clone(&interval_ms);
        let p_bg = Arc::clone(&paused);
        let f_bg = Arc::clone(&force_refresh);
        let s_bg = Arc::clone(&stop);
        let hwnd_raw = hwnd as usize;

        thread::spawn(move || {
            let mut collector = TelemetryCollector::new();
            // Warm up with a brief 140ms initial delta so CPU % and sparkline immediately have real live data
            thread::sleep(Duration::from_millis(140));

            let warmup_ticks = if fast_warmup { 6 } else { 1 };
            for _ in 0..warmup_ticks {
                if s_bg.load(Ordering::Relaxed) {
                    return;
                }
                let snap = Arc::new(collector.collect());
                if let Ok(mut guard) = l_bg.lock() {
                    *guard = Some(snap);
                }
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_APP_TELEMETRY, 0, 0);
                }
                if fast_warmup {
                    thread::sleep(Duration::from_millis(130));
                }
            }

            while !s_bg.load(Ordering::Relaxed) {
                let target_ms = i_bg.load(Ordering::Relaxed).clamp(250, 5000);
                let mut waited = 0u64;
                while waited < target_ms {
                    if s_bg.load(Ordering::Relaxed) || f_bg.swap(false, Ordering::AcqRel) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                    waited += 50;
                }
                if s_bg.load(Ordering::Relaxed) {
                    break;
                }
                if p_bg.load(Ordering::Relaxed) {
                    continue;
                }
                let snap = Arc::new(collector.collect());
                if let Ok(mut guard) = l_bg.lock() {
                    *guard = Some(snap);
                }
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_APP_TELEMETRY, 0, 0);
                }
            }
        });

        Self {
            latest,
            interval_ms,
            paused,
            force_refresh,
            stop,
        }
    }

    pub fn get_latest(&self) -> Option<Arc<TelemetrySnapshot>> {
        self.latest.lock().ok()?.clone()
    }
}

impl Drop for TelemetryHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn redact_user_path(path: &str, user_profile: &str) -> String {
    if !user_profile.is_empty() {
        let lp = path.to_ascii_lowercase();
        let lu = user_profile.to_ascii_lowercase();
        if let Some(pos) = lp.find(&lu) {
            return format!(
                "{}C:\\Users\\analyst{}",
                &path[..pos],
                &path[pos + user_profile.len()..]
            );
        }
    }
    path.to_string()
}

fn is_public_ipv4(ip: &str) -> bool {
    let Ok(v4) = ip.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let o = v4.octets();
    !(o[0] == 0
        || o[0] == 10
        || o[0] == 127
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 169 && o[1] == 254))
}
