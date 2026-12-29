//! Live socket & port lifecycle feed: diffs consecutive telemetry snapshots to surface
//! newly opened listeners, outbound connections, and closed endpoints in real time.

use std::collections::{HashMap, VecDeque};

use crate::telemetry::{Protocol, SocketEntry, SocketKey, SocketState, TelemetrySnapshot};
use crate::theme;
use crate::win32::{GetLocalTime, SYSTEMTIME};

pub const MAX_ACTIVITY_EVENTS: usize = 500;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    ListenOpen,
    ListenClosed,
    Connected,
    Closed,
}

impl ActivityKind {
    pub const fn label(self) -> &'static str {
        match self {
            ActivityKind::ListenOpen => "LISTEN OPEN",
            ActivityKind::ListenClosed => "LISTEN CLOSED",
            ActivityKind::Connected => "CONNECTED",
            ActivityKind::Closed => "CLOSED",
        }
    }

    pub const fn accent(self) -> u32 {
        match self {
            ActivityKind::ListenOpen => theme::ACCENT_EMERALD,
            ActivityKind::ListenClosed => theme::ACCENT_AMBER,
            ActivityKind::Connected => theme::ACCENT_CYAN,
            ActivityKind::Closed => theme::ACCENT_ROSE,
        }
    }

    pub const fn is_open(self) -> bool {
        matches!(self, ActivityKind::ListenOpen | ActivityKind::Connected)
    }

    pub const fn is_closed(self) -> bool {
        matches!(self, ActivityKind::ListenClosed | ActivityKind::Closed)
    }

    pub const fn is_listening(self) -> bool {
        matches!(self, ActivityKind::ListenOpen | ActivityKind::ListenClosed)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ActivityFilter {
    All,
    Listening,
    External,
    Opened,
    Closed,
}

impl ActivityFilter {
    pub const ALL: [ActivityFilter; 5] = [
        ActivityFilter::All,
        ActivityFilter::Listening,
        ActivityFilter::External,
        ActivityFilter::Opened,
        ActivityFilter::Closed,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            ActivityFilter::All => "All",
            ActivityFilter::Listening => "Listening",
            ActivityFilter::External => "External",
            ActivityFilter::Opened => "Opened",
            ActivityFilter::Closed => "Closed",
        }
    }

    pub fn matches(self, ev: &ActivityEvent) -> bool {
        match self {
            ActivityFilter::All => true,
            ActivityFilter::Listening => ev.kind.is_listening(),
            ActivityFilter::External => ev.is_external,
            ActivityFilter::Opened => ev.kind.is_open(),
            ActivityFilter::Closed => ev.kind.is_closed(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ActivityEvent {
    pub id: u64,
    pub timestamp: String,
    pub kind: ActivityKind,
    pub proto: Protocol,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: String,
    pub remote_port: u16,
    pub pid: u32,
    pub process_name: String,
    pub exe_path: String,
    pub service: Option<&'static str>,
    pub is_external: bool,
}

impl ActivityEvent {
    pub fn summary_line(&self) -> String {
        if self.remote_port > 0 {
            format!(
                "[{}] {} {} {}:{} -> {}:{} ({}, PID {})",
                self.timestamp,
                self.kind.label(),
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
                "[{}] {} {} {}:{} ({}, PID {})",
                self.timestamp,
                self.kind.label(),
                self.proto.label(),
                self.local_addr,
                self.local_port,
                self.process_name,
                self.pid
            )
        }
    }
}

/// Rolling socket-transition tracker.
///
/// Tracks `LISTEN` sockets and active TCP connections (`ESTABLISHED` / `SYN_SENT` / `SYN_RCVD`)
/// while ignoring ephemeral `TIME_WAIT` churn so the feed stays readable and actionable.
pub struct ActivityLog {
    seeded: bool,
    next_id: u64,
    prev_listening: HashMap<SocketKey, SocketEntry>,
    prev_active: HashMap<SocketKey, SocketEntry>,
    events: VecDeque<ActivityEvent>,
    total_recorded: u64,
}

impl ActivityLog {
    pub fn new() -> Self {
        Self {
            seeded: false,
            next_id: 1,
            prev_listening: HashMap::with_capacity(64),
            prev_active: HashMap::with_capacity(128),
            events: VecDeque::with_capacity(128),
            total_recorded: 0,
        }
    }

    pub fn events(&self) -> &VecDeque<ActivityEvent> {
        &self.events
    }

    pub fn total_recorded(&self) -> u64 {
        self.total_recorded
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn ingest(&mut self, snap: &TelemetrySnapshot) {
        let ts = current_local_hms();
        self.ingest_with_timestamp(&snap.sockets, &ts);
    }

    pub fn ingest_with_timestamp(&mut self, sockets: &[SocketEntry], timestamp: &str) {
        let mut curr_listening: HashMap<SocketKey, SocketEntry> = HashMap::with_capacity(64);
        let mut curr_active: HashMap<SocketKey, SocketEntry> = HashMap::with_capacity(128);

        for s in sockets {
            if s.state == SocketState::Listen {
                curr_listening.insert(s.key(), s.clone());
            } else if matches!(
                s.state,
                SocketState::Established | SocketState::SynSent | SocketState::SynRcvd
            ) {
                curr_active.insert(s.key(), s.clone());
            }
        }

        if !self.seeded {
            self.seeded = true;
            self.prev_listening = curr_listening;
            self.prev_active = curr_active;
            return;
        }

        let mut added: Vec<(ActivityKind, &SocketEntry)> = Vec::new();
        for (k, s) in &curr_listening {
            if !self.prev_listening.contains_key(k) {
                added.push((ActivityKind::ListenOpen, s));
            }
        }
        for (k, s) in &self.prev_listening {
            if !curr_listening.contains_key(k) {
                added.push((ActivityKind::ListenClosed, s));
            }
        }
        for (k, s) in &curr_active {
            if !self.prev_active.contains_key(k) {
                added.push((ActivityKind::Connected, s));
            }
        }
        for (k, s) in &self.prev_active {
            if !curr_active.contains_key(k) {
                added.push((ActivityKind::Closed, s));
            }
        }

        // Deterministic ordering within a single tick: listening transitions first, then by port
        added.sort_by(|a, b| {
            kind_order(a.0)
                .cmp(&kind_order(b.0))
                .then_with(|| a.1.local_port.cmp(&b.1.local_port))
                .then_with(|| a.1.remote_port.cmp(&b.1.remote_port))
                .then_with(|| a.1.pid.cmp(&b.1.pid))
        });

        for (kind, s) in added {
            let ev = ActivityEvent {
                id: self.next_id,
                timestamp: timestamp.to_string(),
                kind,
                proto: s.proto,
                local_addr: s.local_addr.clone(),
                local_port: s.local_port,
                remote_addr: s.remote_addr.clone(),
                remote_port: s.remote_port,
                pid: s.pid,
                process_name: s.process_name.clone(),
                exe_path: s.exe_path.clone(),
                service: s.service,
                is_external: s.is_external,
            };
            self.next_id += 1;
            self.total_recorded += 1;
            self.events.push_front(ev);
            if self.events.len() > MAX_ACTIVITY_EVENTS {
                self.events.pop_back();
            }
        }

        self.prev_listening = curr_listening;
        self.prev_active = curr_active;
    }
}

fn kind_order(k: ActivityKind) -> u8 {
    match k {
        ActivityKind::ListenOpen => 0,
        ActivityKind::ListenClosed => 1,
        ActivityKind::Connected => 2,
        ActivityKind::Closed => 3,
    }
}

fn current_local_hms() -> String {
    let mut st = SYSTEMTIME::default();
    unsafe {
        GetLocalTime(&mut st);
    }
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_sock(
        port: u16,
        remote: &str,
        rport: u16,
        state: SocketState,
        pid: u32,
        proc_name: &str,
        is_external: bool,
    ) -> SocketEntry {
        SocketEntry {
            proto: Protocol::Tcp4,
            local_addr: "127.0.0.1".into(),
            local_port: port,
            remote_addr: remote.into(),
            remote_port: rport,
            state,
            pid,
            process_name: proc_name.into(),
            exe_path: String::new(),
            service: None,
            is_external,
        }
    }

    #[test]
    fn diffs_listen_and_established_transitions_and_ignores_time_wait() {
        let mut log = ActivityLog::new();

        // Tick 1 seeds baseline without flooding the log
        let s1 = vec![
            mock_sock(8080, "*", 0, SocketState::Listen, 100, "server.exe", false),
            mock_sock(50001, "198.51.100.10", 443, SocketState::Established, 200, "browser.exe", true),
        ];
        log.ingest_with_timestamp(&s1, "10:00:00");
        assert!(log.events().is_empty());

        // Tick 2: port 8080 closes, port 3000 opens, 443 connection closes, 8443 opens, TIME_WAIT ignored
        let s2 = vec![
            mock_sock(3000, "*", 0, SocketState::Listen, 300, "vite.exe", false),
            mock_sock(50002, "198.51.100.20", 8443, SocketState::Established, 400, "curl.exe", true),
            mock_sock(50001, "198.51.100.10", 443, SocketState::TimeWait, 200, "browser.exe", true),
        ];
        log.ingest_with_timestamp(&s2, "10:00:01");

        assert_eq!(log.events().len(), 4);
        assert_eq!(log.total_recorded(), 4);
        let kinds: Vec<ActivityKind> = log.events().iter().map(|e| e.kind).collect();
        assert!(kinds.contains(&ActivityKind::ListenOpen));
        assert!(kinds.contains(&ActivityKind::ListenClosed));
        assert!(kinds.contains(&ActivityKind::Connected));
        assert!(kinds.contains(&ActivityKind::Closed));
    }
}
