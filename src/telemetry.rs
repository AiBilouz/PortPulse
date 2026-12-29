use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::activity::ActivityEvent;
use crate::format::{
    csv_escape, format_mac, json_escape, mib_port_to_u16, well_known_service,
};
use crate::ring::RingHistory;
use crate::theme;
use crate::win32::{
    CloseHandle, CreateToolhelp32Snapshot, FreeMibTable, GetExtendedTcpTable, GetExtendedUdpTable,
    GetIfTable2, GetProcessMemoryInfo, GetProcessTimes, GetSystemTimes, GetTickCount64,
    GlobalMemoryStatusEx, OpenProcess, PostMessageW, Process32FirstW, Process32NextW,
    QueryFullProcessImageNameW, AF_INET, AF_INET6, ERROR_INSUFFICIENT_BUFFER, FILETIME, HWND,
    INVALID_HANDLE_VALUE, MEMORYSTATUSEX, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
    MIB_UDP6ROW_OWNER_PID, MIB_UDPROW_OWNER_PID, NO_ERROR, PROCESSENTRY32W, PROCESS_MEMORY_COUNTERS,
    PROCESS_QUERY_LIMITED_INFORMATION, TCP_TABLE_OWNER_PID_ALL, TH32CS_SNAPPROCESS,
    UDP_TABLE_OWNER_PID, WM_APP_TELEMETRY,
};

pub const HISTORY_LEN: usize = 90;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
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

/// Identifies a socket across samples. The socket list is rebuilt and re-sorted every tick, so an
/// index into it does not.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SocketKey {
    proto: Protocol,
    local: (String, u16),
    remote: (String, u16),
    pid: u32,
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
    pub fn key(&self) -> SocketKey {
        SocketKey {
            proto: self.proto,
            local: (self.local_addr.clone(), self.local_port),
            remote: (self.remote_addr.clone(), self.remote_port),
            pid: self.pid,
        }
    }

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
    /// Creation time as a FILETIME, or 0 when Windows denies access.
    pub start_time: u64,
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
    pub rx_history: RingHistory<HISTORY_LEN>,
    pub tx_history: RingHistory<HISTORY_LEN>,
}

impl TelemetrySnapshot {
    /// Masks user names in paths, MAC addresses and public IP addresses (IPv4 and IPv6, both ends).
    pub fn redact_pii(&mut self) {
        for p in &mut self.processes {
            p.exe_path = redact_user_path(&p.exe_path);
        }
        for (i, iface) in self.interfaces.iter_mut().enumerate() {
            if !iface.is_loopback && iface.mac != "—" {
                iface.mac = format!("00:00:5E:00:53:{:02X}", (i + 1) & 0xFF);
            }
        }
        for s in &mut self.sockets {
            s.exe_path = redact_user_path(&s.exe_path);
            s.local_addr = redact_address(&s.local_addr);
            s.remote_addr = redact_address(&s.remote_addr);
        }
    }

    pub fn export_report(&self, out_path: &str) -> std::io::Result<()> {
        self.export_report_with_activity(out_path, &[], false)
    }

    pub fn export_report_with_activity(
        &self,
        out_path: &str,
        activity: &[ActivityEvent],
        activity_csv: bool,
    ) -> std::io::Result<()> {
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
            writeln!(w, "  \"counts\": {{\"listening\": {}, \"established\": {}, \"udp\": {}, \"external\": {}, \"processes\": {}}},",
                self.count_listening, self.count_established, self.count_udp, self.count_external, self.processes.len())?;
            writeln!(w, "  \"sockets\": [")?;
            for (i, s) in self.sockets.iter().enumerate() {
                let comma = if i + 1 < self.sockets.len() { "," } else { "" };
                writeln!(
                    w,
                    "    {{\"proto\": {}, \"local_addr\": {}, \"local_port\": {}, \"remote_addr\": {}, \"remote_port\": {}, \"state\": {}, \"pid\": {}, \"process\": {}, \"path\": {}, \"service\": {}, \"external\": {}}}{}",
                    json_escape(s.proto.label()),
                    json_escape(&s.local_addr),
                    s.local_port,
                    json_escape(&s.remote_addr),
                    s.remote_port,
                    json_escape(s.state.label()),
                    s.pid,
                    json_escape(&s.process_name),
                    json_escape(&s.exe_path),
                    json_escape(s.service.unwrap_or("")),
                    s.is_external,
                    comma
                )?;
            }
            writeln!(w, "  ],")?;
            writeln!(w, "  \"interfaces\": [")?;
            for (i, nic) in self.interfaces.iter().enumerate() {
                let comma = if i + 1 < self.interfaces.len() { "," } else { "" };
                writeln!(
                    w,
                    "    {{\"name\": {}, \"kind\": {}, \"up\": {}, \"speed_bps\": {}, \"mac\": {}, \"rx_bps\": {:.1}, \"tx_bps\": {:.1}, \"total_rx\": {}, \"total_tx\": {}, \"errors\": {}}}{}",
                    json_escape(&nic.name),
                    json_escape(nic.kind),
                    nic.is_up,
                    nic.speed_bps,
                    json_escape(&nic.mac),
                    nic.rx_bps,
                    nic.tx_bps,
                    nic.total_rx,
                    nic.total_tx,
                    nic.errors,
                    comma
                )?;
            }
            writeln!(w, "  ],")?;
            writeln!(w, "  \"activity\": [")?;
            for (i, ev) in activity.iter().enumerate() {
                let comma = if i + 1 < activity.len() { "," } else { "" };
                writeln!(
                    w,
                    "    {{\"time\": {}, \"event\": {}, \"proto\": {}, \"local_addr\": {}, \"local_port\": {}, \"remote_addr\": {}, \"remote_port\": {}, \"pid\": {}, \"process\": {}, \"service\": {}, \"external\": {}}}{}",
                    json_escape(&ev.timestamp),
                    json_escape(ev.kind.label()),
                    json_escape(ev.proto.label()),
                    json_escape(&ev.local_addr),
                    ev.local_port,
                    json_escape(&ev.remote_addr),
                    ev.remote_port,
                    ev.pid,
                    json_escape(&ev.process_name),
                    json_escape(ev.service.unwrap_or("")),
                    ev.is_external,
                    comma
                )?;
            }
            writeln!(w, "  ]")?;
            writeln!(w, "}}")?;
        } else if activity_csv {
            writeln!(
                w,
                "\u{FEFF}Timestamp,Event,Protocol,LocalAddress,LocalPort,RemoteAddress,RemotePort,Service,External,PID,Process,ExecutablePath"
            )?;
            for ev in activity {
                writeln!(
                    w,
                    "{},{},{},{},{},{},{},{},{},{},{},{}",
                    csv_escape(&ev.timestamp),
                    ev.kind.label(),
                    ev.proto.label(),
                    csv_escape(&ev.local_addr),
                    ev.local_port,
                    csv_escape(&ev.remote_addr),
                    ev.remote_port,
                    csv_escape(ev.service.unwrap_or("")),
                    ev.is_external,
                    ev.pid,
                    csv_escape(&ev.process_name),
                    csv_escape(&ev.exe_path),
                )?;
            }
        } else {
            // The BOM makes Excel read accented paths as UTF-8.
            writeln!(
                w,
                "\u{FEFF}Protocol,LocalAddress,LocalPort,RemoteAddress,RemotePort,State,Service,PID,Process,ExecutablePath"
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
    /// CPU time per process, keyed by PID and creation time because PIDs are reused.
    prev_proc_times: HashMap<(u32, u64), u64>,
    /// Bytes received and sent per interface index.
    prev_if_counters: HashMap<u32, (u64, u64)>,
    cpu_history: RingHistory<HISTORY_LEN>,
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
            rx_history: RingHistory::new(),
            tx_history: RingHistory::new(),
        };
        // Take a baseline so the first sample already has something to compare against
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
        let mut sockets = collect_sockets(&pid_lookup);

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

        // Busiest first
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
        let (interfaces, rx_bps, tx_bps) = collect_interfaces(dt_secs, &mut self.prev_if_counters);

        // 6. Update rolling history ring buffers
        self.cpu_history.push(cpu_pct);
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
    prev_proc_times: &mut HashMap<(u32, u64), u64>,
) -> (Vec<ProcessEntry>, HashMap<u32, (String, String)>) {
    let mut list = Vec::with_capacity(200);
    let mut lookup: HashMap<u32, (String, String)> = HashMap::with_capacity(200);
    let mut next_times = HashMap::with_capacity(200);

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
                let mut start_time = 0u64;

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
                            start_time = ct.as_u64();
                            if let Some(&prev_t) = prev_proc_times.get(&(pid, start_time)) {
                                if sys_total_delta > 0 && total_t >= prev_t {
                                    let dt = total_t - prev_t;
                                    cpu_pct = ((dt as f64 / sys_total_delta as f64) * 100.0)
                                        .clamp(0.0, 100.0) as f32;
                                }
                            }
                            next_times.insert((pid, start_time), total_t);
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
                        start_time,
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

/// True when the other end is a different machine (LAN or internet).
fn is_remote_host(local: IpAddr, remote: IpAddr) -> bool {
    // IPv4 connections on dual-stack sockets show up as ::ffff:a.b.c.d
    let (local, remote) = (local.to_canonical(), remote.to_canonical());
    !remote.is_unspecified() && !remote.is_loopback() && remote != local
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

/// Calls an IP Helper table function until the buffer is large enough, and returns its rows.
///
/// The table can grow between asking for its size and reading it, so one attempt is not enough.
fn read_table<Row: Copy>(fetch: impl Fn(*mut std::ffi::c_void, *mut u32) -> u32) -> Vec<Row> {
    const HEADER: usize = 4; // row count
    let row_size = std::mem::size_of::<Row>();
    let mut size = 0u32;
    fetch(null_mut(), &mut size);
    for _ in 0..5 {
        let mut buf = vec![0u8; size as usize + HEADER + 16 * row_size];
        size = buf.len() as u32;
        match fetch(buf.as_mut_ptr().cast(), &mut size) {
            NO_ERROR => {
                let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                return buf[HEADER..]
                    .chunks_exact(row_size)
                    .take(count)
                    // The rows are plain integers, so any bit pattern is valid.
                    .map(|row| unsafe { std::ptr::read_unaligned(row.as_ptr().cast()) })
                    .collect();
            }
            ERROR_INSUFFICIENT_BUFFER => continue,
            _ => break,
        }
    }
    Vec::new()
}

fn read_tcp_table<Row: Copy>(family: u32) -> Vec<Row> {
    read_table(|buf, size| unsafe {
        GetExtendedTcpTable(buf, size, 0, family, TCP_TABLE_OWNER_PID_ALL, 0)
    })
}

fn read_udp_table<Row: Copy>(family: u32) -> Vec<Row> {
    read_table(|buf, size| unsafe {
        GetExtendedUdpTable(buf, size, 0, family, UDP_TABLE_OWNER_PID, 0)
    })
}

type ProcessNames = HashMap<u32, (String, String)>;

fn tcp_entry(
    proto: Protocol,
    state: u32,
    (local, local_port): (IpAddr, u32),
    (remote, remote_port): (IpAddr, u32),
    pid: u32,
    names: &ProcessNames,
) -> SocketEntry {
    let state = SocketState::from_mib_tcp_state(state);
    let listening = state == SocketState::Listen;
    let local_port = mib_port_to_u16(local_port);
    let remote_port = if listening { 0 } else { mib_port_to_u16(remote_port) };
    let (process_name, exe_path) = lookup_proc(names, pid);
    SocketEntry {
        proto,
        local_addr: local.to_string(),
        local_port,
        remote_addr: if listening { String::from("*") } else { remote.to_string() },
        remote_port,
        state,
        pid,
        process_name,
        exe_path,
        service: well_known_service(local_port).or_else(|| well_known_service(remote_port)),
        is_external: !listening && is_remote_host(local, remote),
    }
}

fn udp_entry(proto: Protocol, local: IpAddr, port: u32, pid: u32, names: &ProcessNames) -> SocketEntry {
    let local_port = mib_port_to_u16(port);
    let (process_name, exe_path) = lookup_proc(names, pid);
    SocketEntry {
        proto,
        local_addr: local.to_string(),
        local_port,
        remote_addr: String::from("*"),
        remote_port: 0,
        state: SocketState::UdpBound,
        pid,
        process_name,
        exe_path,
        service: well_known_service(local_port),
        is_external: false,
    }
}

fn collect_sockets(names: &ProcessNames) -> Vec<SocketEntry> {
    let v4 = |net_order: u32| IpAddr::V4(Ipv4Addr::from(net_order.to_ne_bytes()));
    let v6 = |bytes: [u8; 16]| IpAddr::V6(Ipv6Addr::from(bytes));

    let mut out = Vec::with_capacity(256);
    out.extend(read_tcp_table::<MIB_TCPROW_OWNER_PID>(AF_INET).into_iter().map(|r| {
        tcp_entry(
            Protocol::Tcp4,
            r.dwState,
            (v4(r.dwLocalAddr), r.dwLocalPort),
            (v4(r.dwRemoteAddr), r.dwRemotePort),
            r.dwOwningPid,
            names,
        )
    }));
    out.extend(read_tcp_table::<MIB_TCP6ROW_OWNER_PID>(AF_INET6).into_iter().map(|r| {
        tcp_entry(
            Protocol::Tcp6,
            r.dwState,
            (v6(r.ucLocalAddr), r.dwLocalPort),
            (v6(r.ucRemoteAddr), r.dwRemotePort),
            r.dwOwningPid,
            names,
        )
    }));
    out.extend(
        read_udp_table::<MIB_UDPROW_OWNER_PID>(AF_INET)
            .into_iter()
            .map(|r| udp_entry(Protocol::Udp4, v4(r.dwLocalAddr), r.dwLocalPort, r.dwOwningPid, names)),
    );
    out.extend(
        read_udp_table::<MIB_UDP6ROW_OWNER_PID>(AF_INET6)
            .into_iter()
            .map(|r| udp_entry(Protocol::Udp6, v6(r.ucLocalAddr), r.dwLocalPort, r.dwOwningPid, names)),
    );
    out
}

fn utf16_field(field: &[u16]) -> String {
    let end = field.iter().position(|&c| c == 0).unwrap_or(field.len());
    String::from_utf16_lossy(&field[..end]).trim().to_string()
}

fn collect_interfaces(
    dt_secs: f64,
    prev_counters: &mut HashMap<u32, (u64, u64)>,
) -> (Vec<InterfaceEntry>, f64, f64) {
    // InterfaceAndOperStatusFlags bits
    const HARDWARE: u8 = 1;
    const FILTER: u8 = 2;
    const IF_TYPE_LOOPBACK: u32 = 24;
    const OPER_STATUS_UP: u32 = 1;

    let mut table = null_mut();
    if unsafe { GetIfTable2(&mut table) } != NO_ERROR || table.is_null() {
        return (Vec::new(), 0.0, 0.0);
    }

    let mut list = Vec::new();
    let mut counters = HashMap::with_capacity(prev_counters.len());
    let mut hardware = (0usize, 0.0f64, 0.0f64);
    let mut others = (0.0f64, 0.0f64);

    let rows = unsafe {
        let first = std::ptr::addr_of!((*table).Table).cast();
        std::slice::from_raw_parts::<crate::win32::MIB_IF_ROW2>(first, (*table).NumEntries as usize)
    };
    for row in rows {
        let flags = row.InterfaceAndOperStatusFlags;
        if flags & FILTER != 0 {
            // Filter drivers repeat the traffic of the adapter below them
            continue;
        }
        let is_hardware = flags & HARDWARE != 0;
        let is_loopback = row.Type == IF_TYPE_LOOPBACK;
        let is_up = row.OperStatus == OPER_STATUS_UP;
        let idle = row.InOctets == 0 && row.OutOctets == 0;
        if idle && !is_loopback && !(is_up && is_hardware) {
            continue;
        }

        let current = (row.InOctets, row.OutOctets);
        let (rx_bps, tx_bps) = match prev_counters.get(&row.InterfaceIndex) {
            Some(&(rx, tx)) => (
                current.0.saturating_sub(rx) as f64 / dt_secs,
                current.1.saturating_sub(tx) as f64 / dt_secs,
            ),
            None => (0.0, 0.0),
        };
        counters.insert(row.InterfaceIndex, current);

        if is_up && is_hardware {
            hardware = (hardware.0 + 1, hardware.1 + rx_bps, hardware.2 + tx_bps);
        } else if is_up && !is_loopback {
            others = (others.0 + rx_bps, others.1 + tx_bps);
        }

        let alias = utf16_field(&row.Alias);
        let description = utf16_field(&row.Description);
        let mac_len = (row.PhysicalAddressLength as usize).min(row.PhysicalAddress.len());
        list.push(InterfaceEntry {
            name: match (alias.is_empty(), description.is_empty()) {
                (false, false) if alias != description => format!("{} ({})", alias, description),
                (true, _) => description,
                _ => alias,
            },
            kind: match row.Type {
                6 => "Ethernet",
                71 => "Wi-Fi",
                IF_TYPE_LOOPBACK => "Loopback",
                131 => "Tunnel",
                _ => "Virtual",
            },
            is_loopback,
            is_up,
            // Unknown speeds are reported as all ones
            speed_bps: Some(row.ReceiveLinkSpeed).filter(|&bps| bps != u64::MAX).unwrap_or(0),
            mac: format_mac(&row.PhysicalAddress[..mac_len]),
            rx_bps,
            tx_bps,
            total_rx: row.InOctets,
            total_tx: row.OutOctets,
            errors: row.InErrors + row.OutErrors + row.InDiscards + row.OutDiscards,
        });
    }
    unsafe {
        FreeMibTable(table.cast());
    }
    *prev_counters = counters;

    list.sort_by_key(|i| (i.is_loopback, !i.is_up, std::cmp::Reverse(i.total_rx + i.total_tx)));

    // VPN and virtual-switch traffic also crosses a physical adapter; count it once.
    let (rx, tx) = if hardware.0 > 0 { (hardware.1, hardware.2) } else { others };
    (list, rx, tx)
}

/// Samples on a background thread and posts `WM_APP_TELEMETRY` to the window after each sample.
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
                let mut forced = false;
                while waited < target_ms {
                    forced = f_bg.swap(false, Ordering::AcqRel);
                    if forced || s_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                    waited += 50;
                }
                if s_bg.load(Ordering::Relaxed) {
                    break;
                }
                if p_bg.load(Ordering::Relaxed) && !forced {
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

/// Replaces the user name in any `...\Users\<name>\...` path, whoever the user is.
fn redact_user_path(path: &str) -> String {
    const MARKER: &str = r"\users\";
    let Some(start) = path.to_ascii_lowercase().find(MARKER).map(|i| i + MARKER.len()) else {
        return path.to_string();
    };
    let end = path[start..].find('\\').map_or(path.len(), |i| start + i);
    if ["public", "default"].iter().any(|n| path[start..end].eq_ignore_ascii_case(n)) {
        return path.to_string();
    }
    format!("{}user{}", &path[..start], &path[end..])
}

/// Swaps a public address for one from the ranges reserved for documentation (RFC 5737, RFC 3849).
/// The same address always maps to the same replacement, so connections can still be told apart.
fn redact_address(addr: &str) -> String {
    let Ok(ip) = addr.parse::<IpAddr>() else {
        return addr.to_string();
    };
    if !is_public_ip(ip) {
        return addr.to_string();
    }
    let hash = addr.bytes().fold(0x811C_9DC5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193));
    match ip.to_canonical() {
        IpAddr::V4(_) => format!("198.51.100.{}", hash % 254 + 1),
        IpAddr::V6(_) => format!("2001:db8::{:x}", hash % 0xFFFF + 1),
    }
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.octets()[0] == 0)
        }
        // Global unicast is 2000::/3; everything else is local, multicast or reserved
        IpAddr::V6(v6) => v6.segments()[0] & 0xE000 == 0x2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn remote_hosts_exclude_this_machine() {
        assert!(is_remote_host(ip("192.168.1.5"), ip("192.168.1.9")));
        assert!(is_remote_host(ip("::ffff:10.0.0.4"), ip("::ffff:8.8.8.8")));
        assert!(!is_remote_host(ip("::ffff:127.0.0.1"), ip("::ffff:127.0.0.1")));
        assert!(!is_remote_host(ip("10.0.0.4"), ip("10.0.0.4")));
        assert!(!is_remote_host(ip("0.0.0.0"), ip("0.0.0.0")));
    }

    #[test]
    fn redaction_covers_both_ip_families() {
        assert!(redact_address("8.8.8.8").starts_with("198.51.100."));
        assert!(redact_address("2a00:1450:4007::200e").starts_with("2001:db8::"));
        assert!(redact_address("::ffff:8.8.8.8").starts_with("198.51.100."));
        assert_eq!(redact_address("8.8.8.8"), redact_address("8.8.8.8"));
        for local in ["*", "0.0.0.0", "127.0.0.1", "10.0.0.4", "::", "::1", "fe80::1"] {
            assert_eq!(redact_address(local), local);
        }
    }

    #[test]
    fn redaction_masks_any_user_name() {
        assert_eq!(redact_user_path(r"C:\Users\Nadia\app\x.exe"), r"C:\Users\user\app\x.exe");
        assert_eq!(redact_user_path(r"D:\USERS\Élodie"), r"D:\USERS\user");
        assert_eq!(redact_user_path(r"C:\Users\Public\x.exe"), r"C:\Users\Public\x.exe");
        assert_eq!(redact_user_path(r"C:\Windows\x.exe"), r"C:\Windows\x.exe");
    }
}
